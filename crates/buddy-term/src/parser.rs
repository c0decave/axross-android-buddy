//! The DEC/VT500 parser (Paul Williams' state machine), with UTF-8 decoded
//! as it comes. It only splits the byte stream into actions; the
//! [`Perform`] side does them.
//!
//! Limits: at most [`MAX_PARAMS`] parameter values (more are ignored),
//! each at most 65535; an OSC string of at most [`MAX_OSC`] bytes (the
//! rest dropped); DCS, SOS, PM and APC strings are swallowed whole.

/// The most parameter values (sub-parameters included) a sequence keeps.
pub const MAX_PARAMS: usize = 32;
/// The most bytes of an OSC string kept.
pub const MAX_OSC: usize = 4096;
/// The most intermediate bytes; a sequence with more is ignored.
const MAX_INTER: usize = 2;

/// What the parser found.
pub(crate) trait Perform {
    /// A character to print.
    fn print(&mut self, c: char);
    /// A run of printable ASCII (0x20..=0x7e).
    fn print_ascii(&mut self, s: &[u8]) {
        for &b in s {
            self.print(b as char);
        }
    }
    /// A C0 control.
    fn execute(&mut self, b: u8);
    /// `CSI <private> params <inter> <fin>` (`private` 0 for none).
    fn csi(&mut self, p: &Params, private: u8, inter: &[u8], fin: u8);
    /// `ESC <inter> <fin>`.
    fn esc(&mut self, inter: &[u8], fin: u8);
    /// An OSC string, without its terminator.
    fn osc(&mut self, data: &[u8]);
    /// Work no action charges (a string's bytes, an ignored sequence, a
    /// cancelled one): one unit per 8 bytes taken one by one (review H5, L-4).
    fn charge(&mut self, _n: u64) {}
}

/// A CSI sequence's parameters: groups (`;`-separated), each one value or
/// several (`:` sub-parameters).
#[derive(Clone, Debug, Default)]
pub(crate) struct Params {
    vals: Vec<u16>,
    /// Where each group ends in `vals`.
    ends: Vec<u8>,
}

impl Params {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Group `i`'s values (empty when there is no such group).
    pub fn group(&self, i: usize) -> &[u16] {
        if i >= self.ends.len() {
            return &[];
        }
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.vals[start..self.ends[i] as usize]
    }

    /// Group `i`'s first value; 0 when absent.
    pub fn get(&self, i: usize) -> u16 {
        self.group(i).first().copied().unwrap_or(0)
    }

    /// Group `i`'s first value, `default` when absent or 0.
    pub fn or(&self, i: usize, default: u16) -> u16 {
        match self.get(i) {
            0 => default,
            v => v,
        }
    }

    fn clear(&mut self) {
        self.vals.clear();
        self.ends.clear();
    }

    fn push_val(&mut self, v: u32) {
        if self.vals.len() < MAX_PARAMS {
            self.vals.push(v.min(65535) as u16);
        }
    }

    fn end_group(&mut self) {
        let end = self.vals.len() as u8;
        let last = self.ends.last().copied().unwrap_or(0);
        if end > last {
            self.ends.push(end);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    EscInt,
    CsiEntry,
    CsiParam,
    CsiInt,
    CsiIgnore,
    Osc,
    OscEsc,
    /// DCS, SOS, PM, APC: swallowed until ST.
    Str,
    StrEsc,
}

#[derive(Default)]
pub(crate) struct Parser {
    state: State,
    params: Params,
    /// The value being read, and whether the sequence had any parameter
    /// byte.
    cur: u32,
    any: bool,
    private: u8,
    inter: Vec<u8>,
    inter_over: bool,
    osc: Vec<u8>,
    /// UTF-8: the continuation bytes still needed, the code point so far,
    /// the sequence's length.
    need: u8,
    cp: u32,
    len: u8,
    /// Bytes taken one by one since the last charge.
    quiet: u32,
}

impl Parser {
    /// All of `bytes` (the parser's own tests; Term feeds through
    /// [`Parser::advance_until`], which charges as it goes).
    #[cfg(test)]
    pub fn advance<P: Perform>(&mut self, p: &mut P, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == State::Ground && self.need == 0 {
                let start = i;
                while i < bytes.len() && (0x20..0x7f).contains(&bytes[i]) {
                    i += 1;
                }
                if i > start {
                    p.print_ascii(&bytes[start..i]);
                    continue;
                }
            }
            self.byte(p, bytes[i]);
            i += 1;
        }
    }

    /// As [`Parser::advance`], stopping as soon as `stop` holds (looked
    /// at after every byte that ended an action, and within a run of
    /// text every 4 KiB): the bytes taken. The state is kept for the rest.
    pub fn advance_until<P: Perform>(
        &mut self,
        p: &mut P,
        bytes: &[u8],
        stop: &dyn Fn(&P) -> bool,
    ) -> usize {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == State::Ground && self.need == 0 {
                let start = i;
                while i < bytes.len() && i - start < 4096 && (0x20..0x7f).contains(&bytes[i]) {
                    i += 1;
                }
                if i > start {
                    p.print_ascii(&bytes[start..i]);
                    if stop(p) {
                        return i;
                    }
                    continue;
                }
            }
            self.byte(p, bytes[i]);
            i += 1;
            // (every byte taken one by one costs a little: those of a
            // string or an ignored sequence have no action to charge them)
            self.quiet += 1;
            if self.quiet >= 8 {
                self.quiet = 0;
                p.charge(1);
            }
            if stop(p) {
                return i;
            }
        }
        i
    }

    fn clear_seq(&mut self) {
        self.params.clear();
        self.cur = 0;
        self.any = false;
        self.private = 0;
        self.inter.clear();
        self.inter_over = false;
    }

    fn collect(&mut self, b: u8) {
        if self.inter.len() < MAX_INTER {
            self.inter.push(b);
        } else {
            self.inter_over = true;
        }
    }

    fn param(&mut self, b: u8) {
        self.any = true;
        match b {
            b'0'..=b'9' => {
                self.cur = (self.cur * 10 + (b - b'0') as u32).min(65535);
            }
            b':' => {
                self.params.push_val(self.cur);
                self.cur = 0;
            }
            _ => {
                // ';'
                self.params.push_val(self.cur);
                self.params.end_group();
                self.cur = 0;
            }
        }
    }

    fn dispatch_csi<P: Perform>(&mut self, p: &mut P, fin: u8) {
        if self.any {
            self.params.push_val(self.cur);
            self.params.end_group();
        }
        if !self.inter_over {
            p.csi(&self.params, self.private, &self.inter, fin);
        }
        self.state = State::Ground;
    }

    /// The controls every state but the strings handles alike; true when
    /// `b` was one of them.
    fn anywhere<P: Perform>(&mut self, p: &mut P, b: u8) -> bool {
        match b {
            0x18 | 0x1a => {
                self.state = State::Ground;
                true
            }
            0x1b => {
                self.clear_seq();
                self.state = State::Escape;
                true
            }
            0x00..=0x1f => {
                p.execute(b);
                true
            }
            0x7f => true,
            _ => false,
        }
    }

    fn byte<P: Perform>(&mut self, p: &mut P, b: u8) {
        match self.state {
            State::Ground => self.ground(p, b),
            State::Escape => {
                if b >= 0x80 {
                    self.state = State::Ground;
                    return self.ground(p, b);
                }
                if self.anywhere(p, b) {
                    return;
                }
                match b {
                    0x20..=0x2f => {
                        self.collect(b);
                        self.state = State::EscInt;
                    }
                    b'[' => {
                        self.clear_seq();
                        self.state = State::CsiEntry;
                    }
                    b']' => {
                        self.osc.clear();
                        self.state = State::Osc;
                    }
                    b'P' | b'X' | b'^' | b'_' => self.state = State::Str,
                    _ => {
                        p.esc(&self.inter, b);
                        self.state = State::Ground;
                    }
                }
            }
            State::EscInt => {
                if b >= 0x80 {
                    self.state = State::Ground;
                    return self.ground(p, b);
                }
                if self.anywhere(p, b) {
                    return;
                }
                match b {
                    0x20..=0x2f => self.collect(b),
                    _ => {
                        if !self.inter_over {
                            p.esc(&self.inter, b);
                        }
                        self.state = State::Ground;
                    }
                }
            }
            State::CsiEntry | State::CsiParam | State::CsiInt | State::CsiIgnore => {
                if b >= 0x80 {
                    self.state = State::Ground;
                    return self.ground(p, b);
                }
                if self.anywhere(p, b) {
                    return;
                }
                self.csi_byte(p, b);
            }
            State::Osc => match b {
                0x07 => {
                    p.osc(&self.osc);
                    self.state = State::Ground;
                }
                0x1b => self.state = State::OscEsc,
                0x18 | 0x1a => self.state = State::Ground,
                0x00..=0x1f => {}
                _ => {
                    if self.osc.len() < MAX_OSC {
                        self.osc.push(b);
                    }
                }
            },
            State::OscEsc => {
                // (any ESC ends the string; `ESC \` is ST)
                p.osc(&self.osc);
                self.clear_seq();
                self.state = State::Escape;
                if b != b'\\' {
                    self.byte(p, b);
                } else {
                    self.state = State::Ground;
                }
            }
            State::Str => match b {
                0x1b => self.state = State::StrEsc,
                0x07 | 0x18 | 0x1a => self.state = State::Ground,
                _ => {}
            },
            State::StrEsc => {
                self.clear_seq();
                self.state = State::Escape;
                if b == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.byte(p, b);
                }
            }
        }
    }

    fn csi_byte<P: Perform>(&mut self, p: &mut P, b: u8) {
        match self.state {
            State::CsiEntry => match b {
                0x20..=0x2f => {
                    self.collect(b);
                    self.state = State::CsiInt;
                }
                b'0'..=b'9' | b':' | b';' => {
                    self.param(b);
                    self.state = State::CsiParam;
                }
                0x3c..=0x3f => {
                    self.private = b;
                    self.state = State::CsiParam;
                }
                _ => self.dispatch_csi(p, b),
            },
            State::CsiParam => match b {
                b'0'..=b'9' | b':' | b';' => self.param(b),
                0x3c..=0x3f => self.state = State::CsiIgnore,
                0x20..=0x2f => {
                    self.collect(b);
                    self.state = State::CsiInt;
                }
                _ => self.dispatch_csi(p, b),
            },
            State::CsiInt => match b {
                0x20..=0x2f => self.collect(b),
                0x30..=0x3f => self.state = State::CsiIgnore,
                _ => self.dispatch_csi(p, b),
            },
            _ => {
                // CsiIgnore
                if (0x40..=0x7e).contains(&b) {
                    self.state = State::Ground;
                }
            }
        }
    }

    fn ground<P: Perform>(&mut self, p: &mut P, b: u8) {
        if self.need > 0 {
            if b & 0xc0 == 0x80 {
                self.cp = (self.cp << 6) | (b & 0x3f) as u32;
                self.need -= 1;
                if self.need == 0 {
                    let min = match self.len {
                        2 => 0x80,
                        3 => 0x800,
                        _ => 0x10000,
                    };
                    let c = if self.cp < min {
                        char::REPLACEMENT_CHARACTER
                    } else {
                        char::from_u32(self.cp).unwrap_or(char::REPLACEMENT_CHARACTER)
                    };
                    p.print(c);
                }
                return;
            }
            // (cut short: the sequence is one bad character, `b` itself
            // is read fresh)
            self.need = 0;
            p.print(char::REPLACEMENT_CHARACTER);
        }
        match b {
            0x1b => {
                self.clear_seq();
                self.state = State::Escape;
            }
            0x20..=0x7e => p.print(b as char),
            0x7f | 0x18 | 0x1a => {}
            0x00..=0x1f => p.execute(b),
            0xc2..=0xdf => self.lead(b & 0x1f, 2),
            0xe0..=0xef => self.lead(b & 0x0f, 3),
            0xf0..=0xf4 => self.lead(b & 0x07, 4),
            _ => p.print(char::REPLACEMENT_CHARACTER),
        }
    }

    fn lead(&mut self, bits: u8, len: u8) {
        self.cp = bits as u32;
        self.len = len;
        self.need = len - 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl Perform for Log {
        fn print(&mut self, c: char) {
            self.0.push(format!("p{c}"));
        }
        fn execute(&mut self, b: u8) {
            self.0.push(format!("x{b:02x}"));
        }
        fn csi(&mut self, p: &Params, private: u8, inter: &[u8], fin: u8) {
            let groups: Vec<String> = (0..p.len())
                .map(|i| {
                    p.group(i)
                        .iter()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(":")
                })
                .collect();
            self.0.push(format!(
                "c{}{}{}{}",
                if private == 0 {
                    String::new()
                } else {
                    (private as char).to_string()
                },
                groups.join(";"),
                String::from_utf8_lossy(inter),
                fin as char
            ));
        }
        fn esc(&mut self, inter: &[u8], fin: u8) {
            self.0.push(format!(
                "e{}{}",
                String::from_utf8_lossy(inter),
                fin as char
            ));
        }
        fn osc(&mut self, data: &[u8]) {
            self.0.push(format!("o{}", String::from_utf8_lossy(data)));
        }
    }

    fn parse(chunks: &[&[u8]]) -> Vec<String> {
        let mut p = Parser::default();
        let mut l = Log::default();
        for c in chunks {
            p.advance(&mut l, c);
        }
        l.0
    }

    #[test]
    fn csi_params_and_sub_params() {
        assert_eq!(parse(&[b"\x1b[1;2H"]), ["c1;2H"]);
        assert_eq!(parse(&[b"\x1b[;5H"]), ["c0;5H"]);
        assert_eq!(parse(&[b"\x1b[H"]), ["cH"]);
        assert_eq!(parse(&[b"\x1b[38:2::1:2:3m"]), ["c38:2:0:1:2:3m"]);
        assert_eq!(parse(&[b"\x1b[?1049h"]), ["c?1049h"]);
        assert_eq!(parse(&[b"\x1b[2 q"]), ["c2 q"]);
        assert_eq!(parse(&[b"\x1b[99999999H"]), ["c65535H"]);
        // split anywhere
        assert_eq!(parse(&[b"\x1b", b"[3", b"8;5;1", b"m"]), ["c38;5;1m"]);
    }

    #[test]
    fn too_many_params_are_ignored() {
        let mut s = b"\x1b[".to_vec();
        for i in 0..50 {
            s.extend_from_slice(format!("{i};").as_bytes());
        }
        s.push(b'm');
        let out = parse(&[&s]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].matches(';').count(), MAX_PARAMS - 1);
    }

    #[test]
    fn controls_inside_a_csi_run() {
        assert_eq!(parse(&[b"\x1b[1\n;2H"]), ["x0a", "c1;2H"]);
        // CAN cancels
        assert_eq!(parse(&[b"\x1b[1\x18A"]), ["pA"]);
    }

    #[test]
    fn osc_with_bel_and_st() {
        assert_eq!(parse(&[b"\x1b]0;hi\x07x"]), ["o0;hi", "px"]);
        assert_eq!(parse(&[b"\x1b]2;a\x1b\\x"]), ["o2;a", "px"]);
        let mut long = b"\x1b]0;".to_vec();
        long.extend(std::iter::repeat_n(b'a', 10_000));
        long.push(7);
        let out = parse(&[&long]);
        assert_eq!(out[0].len(), 1 + MAX_OSC);
    }

    #[test]
    fn dcs_and_apc_are_swallowed() {
        assert_eq!(parse(&[b"\x1bPq#0;1\x1b\\x"]), ["px"]);
        assert_eq!(parse(&[b"\x1b_hidden\x1b\\y"]), ["py"]);
    }

    #[test]
    fn utf8_across_chunks_and_invalid() {
        assert_eq!(parse(&["日".as_bytes()]), ["p日"]);
        let b = "é".as_bytes();
        assert_eq!(parse(&[&b[..1], &b[1..]]), ["pé"]);
        assert_eq!(parse(&[b"\xff"]), ["p\u{fffd}"]);
        assert_eq!(parse(&[b"\xc3A"]), ["p\u{fffd}", "pA"]);
        // overlong and surrogate
        assert_eq!(parse(&[b"\xe0\x80\x80"]), ["p\u{fffd}"]);
        assert_eq!(parse(&[b"\xed\xa0\x80"]), ["p\u{fffd}"]);
    }

    #[test]
    fn esc_sequences() {
        assert_eq!(parse(&[b"\x1b(0\x1b7\x1b#8"]), ["e(0", "e7", "e#8"]);
    }
}
