//! Risk classes and the gate every AT command passes, whatever its source
//! (the catalog, a profile, a vendor preset, the terminal's input).
//!
//! The classes and the classifier are the research tool's (pixel-at-tool
//! `src/risk.cpp`), ported as they are. Two things are this program's own:
//!
//! - **not offered**: commands that write a device identity (IMEI, IMEI-SHA
//!   or MEID, a serial number, a MAC address), raw NV writes that can do the
//!   same, and switching the modem into its factory mode. These never run,
//!   in any mode: changing a phone's identity is illegal in many countries
//!   and lets stolen phones evade blacklists. Reading them is fine.
//! - **the gate** ([`gate`]): read-only runs; sensitive runs with its output
//!   masked until revealed; active, dangerous and unknown commands need gate
//!   A (the phone's serial typed, its identity checked again) unless the
//!   session's Research Mode is on; destructive ones always need gate A.

use std::fmt;

/// The classes of the research tool's catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Risk {
    ReadOnly,
    Sensitive,
    Active,
    Dangerous,
    Destructive,
    Unknown,
}

impl Risk {
    pub const ALL: [Risk; 6] = [
        Risk::ReadOnly,
        Risk::Sensitive,
        Risk::Active,
        Risk::Dangerous,
        Risk::Destructive,
        Risk::Unknown,
    ];

    /// The catalog's name of the class.
    pub fn name(self) -> &'static str {
        match self {
            Risk::ReadOnly => "read-only",
            Risk::Sensitive => "sensitive",
            Risk::Active => "active",
            Risk::Dangerous => "dangerous",
            Risk::Destructive => "destructive",
            Risk::Unknown => "unknown",
        }
    }

    /// A catalog's word for a class (as the research tool reads it).
    pub fn parse(s: &str) -> Risk {
        match s.trim().to_ascii_lowercase().as_str() {
            "read-only" | "read" => Risk::ReadOnly,
            "sensitive" | "privacy" => Risk::Sensitive,
            "active" | "write" => Risk::Active,
            "dangerous" => Risk::Dangerous,
            "destructive" => Risk::Destructive,
            _ => Risk::Unknown,
        }
    }

    /// How strict the gate for the class is (for a line of several
    /// commands: the strictest one decides).
    pub fn strictness(self) -> u8 {
        match self {
            Risk::ReadOnly => 0,
            Risk::Sensitive => 1,
            Risk::Active => 2,
            Risk::Unknown => 3,
            Risk::Dangerous => 4,
            Risk::Destructive => 5,
        }
    }

    /// Whether running it is written to the journal.
    pub fn journaled(self) -> bool {
        !matches!(self, Risk::ReadOnly | Risk::Sensitive)
    }
}

impl fmt::Display for Risk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

fn contains_any(s: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| s.contains(n))
}

/// The research tool's classifier (`classify_command`), as it is.
pub fn classify_command(command: &str, source_category: &str) -> Risk {
    let cmd = command.to_ascii_uppercase();
    let category = source_category.to_ascii_uppercase();
    if contains_any(
        &cmd,
        &[
            "ERASEESIM",
            "NVRESET",
            "FLUSHNV",
            "NVFLUSH",
            "FACTORYRESET",
            "FACTORY_RESET",
            "SNWRITE",
        ],
    ) {
        return Risk::Destructive;
    }
    if contains_any(&category, &["RF-TEST", "KALIBRIER", "CALIBRATION"])
        || contains_any(
            &cmd,
            &[
                "+MTM",
                "+GOOGSETFTM",
                "+GOOGSETNV",
                "+GOOGSETGPIO",
                "+GOOGSETDCXO",
                "+GOOGCPRESET",
                "+SIMPOWER",
                "+UNSELSIMPOWER",
                "+IQDUMP",
                "+NIQDUMP",
                "RFCAL",
                "CALWRITE",
                "REGWRITE",
                "TXTEST",
                "RXTEST",
            ],
        )
    {
        return Risk::Dangerous;
    }
    if contains_any(
        &cmd,
        &[
            "+CMGS",
            "+CMGW",
            "+CMSS",
            "+CMGD",
            "+CPBW",
            "+COPS=",
            "+CFUN=",
            "+CGATT=",
            "+CGACT=",
            "+CHUP",
            "+ATD",
            "+GOOGGEMSLOG",
            "+GOOGDEBUGRPRT",
            "+GOOGBACKUPNV",
            "+GOOGRUN",
            "+GOOGUTSUITEEXEC",
        ],
    ) {
        return Risk::Active;
    }
    if contains_any(
        &cmd,
        &[
            "+CGSN",
            "+GSN",
            "+CIMI",
            "+CSUPI",
            "+ICCID",
            "+EID",
            "+CNUM",
            "IMEISHA",
            "+CMGL",
            "+CMGR",
            "+CPBR",
            "+CPBF",
            "+CLCC",
            "+CSIM",
            "+CRSM",
            "+CGLA",
            "+CCHO",
            "+CCHC",
            "+GOOGGETNV",
            "+GOOGGETPROPERTY",
            "+GOOGGETREGISTRYINFO",
            "FILEREAD",
            "CRASHINFO",
            "+GOOGLTECELL",
            "+GOOGNRCELL",
            "+GOOGCHPPCELLINFO",
            "+GOOGNWINFO",
            "+NCELL",
            "+SCELL",
            "+CREG",
            "+CGREG",
            "+CEREG",
            "+COPS",
        ],
    ) {
        return Risk::Sensitive;
    }
    if cmd == "AT"
        || contains_any(
            &cmd,
            &[
                "+CGMI",
                "+CGMM",
                "+CGMR",
                "+CSQ",
                "+CESQ",
                "+RSRP",
                "+RSRQ",
                "+GOOGGETSWVERSION",
                "+GOOGGETBUILDDATE",
                "+GOOGSECUREBOOTSTATUS",
                "+GOOGGETHWINFO",
                "+GOOGGETRXMEAS",
                "+GOOGGETTXPWR",
                "+GOOGGETANTSTAT",
                "+GOOGTHERMISTOR",
                "+GOOGCPFEATURES",
                "+GOOGGETCPFEATURE",
                "+GOOGCONFPACK",
                "+GOOGDEVICESTATE",
            ],
        )
    {
        return Risk::ReadOnly;
    }
    Risk::Unknown
}

/// The research tool's `combine_risk`: the catalog's class and the
/// classifier's, the higher one unless one of them is unknown.
pub fn combine(catalog: Risk, command: Risk) -> Risk {
    match (catalog, command) {
        (Risk::Unknown, c) => c,
        (c, Risk::Unknown) => c,
        (a, b) => {
            // (the research tool compares the enum's numbers)
            if (b as u8) > (a as u8) { b } else { a }
        }
    }
}

/// The commands of one line: `AT+CSQ;+CGSN` is `AT+CSQ` and `AT+CGSN`
/// (`;` inside quotes does not split). Each is given with "AT" in front.
pub fn commands(line: &str) -> Vec<String> {
    let line = line.trim();
    let body = match line.get(..2) {
        Some(p) if p.eq_ignore_ascii_case("AT") => &line[2..],
        _ => line,
    };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in body.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            ';' if !quoted => {
                if !cur.trim().is_empty() {
                    out.push(format!("AT{}", cur.trim()));
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() || out.is_empty() {
        out.push(format!("AT{}", cur.trim()));
    }
    out
}

/// The name of one command: `AT+CGSN=1` is `AT+CGSN`, `ATE0` is `ATE`.
pub fn name_of(command: &str) -> String {
    let u = command.trim().to_ascii_uppercase();
    let rest = u.strip_prefix("AT").unwrap_or(&u);
    let mut name = String::from("AT");
    let mut chars = rest.chars().peekable();
    match chars.peek() {
        Some(c) if "+^$!%#*@&".contains(*c) => {
            name.push(*c);
            chars.next();
            for c in chars {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                } else {
                    break;
                }
            }
        }
        Some(c) if c.is_ascii_alphabetic() => name.push(*c),
        _ => {}
    }
    name
}

/// The form of one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// `AT+X`
    Exec,
    /// `AT+X?`
    Read,
    /// `AT+X=?`
    Test,
    /// `AT+X=...`
    Set,
}

pub fn form_of(command: &str) -> Form {
    let u = command.trim().to_ascii_uppercase();
    let name = name_of(&u);
    let rest = u[name.len().min(u.len())..].trim();
    if rest == "=?" {
        Form::Test
    } else if rest == "?" {
        Form::Read
    } else if rest.starts_with('=') {
        Form::Set
    } else {
        Form::Exec
    }
}

/// The line as the modem reads it: blanks outside quotes dropped (V.250
/// ignores them), so `AT + GOOG SETNV` cannot hide a name.
pub fn canonical(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut quoted = false;
    for c in line.trim().chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && c.is_whitespace() {
            continue;
        }
        out.push(c);
    }
    out
}

/// The prefixes of extended (and vendor) commands.
const EXTENDED: &str = "+^$!%#*@";

/// Every single command of a line, each with "AT" in front: split at `;`
/// ([`commands`]), a run of basic commands split into each (`ATE0V1` is
/// `ATE0` and `ATV1`), and an extended command after basic ones or after
/// another extended one without `;` (`ATE0+CMEE=2`, `AT+CSQ+CGSN`) split
/// off - V.250 allows the first, lenient parsers the second; a check that
/// looked at the first name only could be passed by either. Blanks outside
/// quotes are dropped first ([`canonical`]).
pub fn parts(line: &str) -> Vec<String> {
    commands(&canonical(line))
        .iter()
        .flat_map(|c| split_run(c))
        .collect()
}

fn split_run(command: &str) -> Vec<String> {
    let body: Vec<char> = command.get(2..).unwrap_or("").chars().collect();
    let n = body.len();
    let text = |a: usize, b: usize| format!("AT{}", body[a..b].iter().collect::<String>());
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let c = body[i];
        let start = i;
        if EXTENDED.contains(c) {
            // to the next unquoted prefix that starts a name
            let mut quoted = false;
            i += 1;
            while i < n {
                let d = body[i];
                if d == '"' {
                    quoted = !quoted;
                } else if !quoted
                    && (EXTENDED.contains(d) || d == '&')
                    && body.get(i + 1).is_some_and(|x| x.is_ascii_alphabetic())
                {
                    break;
                }
                i += 1;
            }
        } else if c.eq_ignore_ascii_case(&'D') || !(c.is_ascii_alphabetic() || c == '&') {
            // a dial string, or a syntax not known: the rest as one
            i = n;
        } else {
            i += 1;
            if c == '&' && i < n {
                i += 1;
            }
            let s = c.eq_ignore_ascii_case(&'S');
            while i < n && body[i].is_ascii_digit() {
                i += 1;
            }
            if i < n && body[i] == '?' {
                i += 1;
            } else if i < n && body[i] == '=' {
                i += 1;
                if i < n && body[i] == '?' {
                    i += 1;
                } else if s {
                    while i < n && body[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
        }
        out.push(text(start, i));
    }
    if out.is_empty() {
        out.push("AT".into());
    }
    out
}

/// Why a command is never run (identity writers and the like), or None.
/// Looked at for every command of a line ([`parts`]), in every mode; the
/// program asks on the GUI thread, on the worker, and [`crate::frame`]
/// once more right before a byte is written.
///
/// The hard limits: no IMEI, MEID, serial number or MAC write; no raw NV
/// write - `AT+GOOGSETNV` in every form, wherever it stands in the line;
/// no factory-mode switch (`AT+GOOGSETFTM`'s set and exec forms).
///
/// A line is looked at in three forms, and refused when any is (review
/// 0.2.0 security M1): as it is, with every C0 control character and DEL
/// removed (V.250 has the modem ignore them), and with backspace (S5,
/// 0x08) and DEL applied as "delete the character before" - so
/// `AT+GOOGSETN\x01V` and `AT+GOOGSETNX\x08V` are the raw NV write they
/// are to the modem; and as the modem reads the bytes (V.250 5.1: seven
/// bits of each, so `AT+GOOGSETN\u{88}V` is the raw NV write too). Changing the editing characters (`ATS3=`, `ATS4=`,
/// `ATS5=`) is not offered either. [`crate::frame::check_command`]
/// refuses control characters in a command line besides.
pub fn not_offered(line: &str) -> Option<&'static str> {
    let control = |c: char| (c as u32) < 0x20 || c == '\x7f';
    let stripped: String = line.chars().filter(|&c| !control(c)).collect();
    let mut edited = String::with_capacity(line.len());
    for c in line.chars() {
        if c == '\x08' || c == '\x7f' {
            edited.pop();
        } else if !control(c) {
            edited.push(c);
        }
    }
    // (confirmation review M1) the line as a V.250 modem reads its bytes:
    // the low seven bits of each (U+0088 is 'B' and backspace), C0
    // ignored, backspace and DEL applied
    let mut seven = String::with_capacity(line.len());
    for b in line.bytes() {
        let c = b & 0x7f;
        if c == 0x08 || c == 0x7f {
            seven.pop();
        } else if c >= 0x20 {
            seven.push(c as char);
        }
    }
    [line, stripped.as_str(), edited.as_str(), seven.as_str()]
        .into_iter()
        .find_map(not_offered_form)
}

fn not_offered_form(line: &str) -> Option<&'static str> {
    let canon = canonical(line);
    if canon.to_ascii_uppercase().contains("GOOGSETNV") {
        return Some(RAW_NV);
    }
    parts(&canon).iter().find_map(|c| not_offered_one(c))
}

const EDITING: &str = "it changes the modem's line-editing characters (S3, S4 or S5): a later line could then hide a command from buddy's checks, so buddy does not offer it";

/// `ATS3=`, `ATS4=`, `ATS5=` (leading zeros too): the line end, the
/// response separator and backspace.
fn sets_editing(command: &str) -> bool {
    let u = command.to_ascii_uppercase();
    let Some(rest) = u.strip_prefix("ATS") else {
        return false;
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = &rest[digits.len()..];
    after.starts_with('=')
        && !after.starts_with("=?")
        && matches!(digits.trim_start_matches('0'), "3" | "4" | "5")
}

const IDENTITY: &str = "it writes a device identity (IMEI, IMEI-SHA, MEID, serial number or MAC address): buddy never does that - it is illegal in many countries and lets stolen phones evade blacklists";
const RAW_NV: &str = "a raw NV write: it can rewrite the device identity and its target cannot be checked, so buddy does not offer it";
const FACTORY: &str = "it switches the modem into its factory mode (the step identity editors need): buddy does not switch boot or factory modes";

/// Names that write an identity in any form.
const IDENTITY_WRITERS: &[&str] = &[
    "SNWRITE",
    "WRITESN",
    "SETSN",
    "SERIALWRITE",
    "WRITESERIAL",
    "SETSERIAL",
    "IMEIWRITE",
    "WRITEIMEI",
    "SETIMEI",
    "IMEISET",
    "FIXIMEI",
    "CPSHA",
    "MEIDWRITE",
    "WRITEMEID",
    "SETMEID",
    "SETMAC",
    "MACWRITE",
    "WRITEMAC",
    "SETWIFIMAC",
    "SETBTMAC",
    "SETBTADDR",
    "SETBDADDR",
    "PHYNUM",
    "NVENCRYPTIMEI",
    "WIMEI",
    "CIMEI",
];

/// Raw NV writers (any target, the identity's included).
const NV_WRITERS: &[&str] = &[
    "AT+GOOGSETNV",
    "AT^NVWR",
    "AT^NVWREX",
    "AT^NVWRPART",
    "AT$QCNV",
    "AT+QNVW",
    "AT+QNVFW",
    "AT!NVWRITE",
    "AT+ENVW",
];

fn not_offered_one(command: &str) -> Option<&'static str> {
    if sets_editing(command) {
        return Some(EDITING);
    }
    let name = name_of(command);
    let form = form_of(command);
    let bare = name
        .trim_start_matches("AT")
        .trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let writes = matches!(form, Form::Set | Form::Exec);
    if IDENTITY_WRITERS.iter().any(|w| bare.contains(w)) && writes {
        return Some(IDENTITY);
    }
    // (a raw NV writer in every form: its read and test forms have no use
    // that is worth the doubt)
    if NV_WRITERS.contains(&name.as_str()) {
        return Some(RAW_NV);
    }
    // MediaTek and Quectel: AT+EGMR=1,<n>,"<value>" writes (=0 reads)
    if name == "AT+EGMR" && form == Form::Set {
        let args = command.split_once('=').map(|(_, a)| a.trim()).unwrap_or("");
        if !args.starts_with('0') {
            return Some(IDENTITY);
        }
    }
    // the modem's factory test mode (the read form may run)
    if name == "AT+GOOGSETFTM" && writes {
        return Some(FACTORY);
    }
    // any other command named after an identity: read and test forms
    // only, unless its name says it reads
    let named = [
        "IMEI",
        "MEID",
        "IMEISV",
        "SERIALNO",
        "SERIALNUM",
        "WIFIMAC",
        "BTMAC",
        "BDADDR",
        "MACADDR",
    ]
    .iter()
    .any(|w| bare.contains(w));
    let reads = ["GET", "READ", "VERIFY", "CHECK", "QUERY", "INFO", "SHOW"]
        .iter()
        .any(|w| bare.contains(w));
    if named && !reads && form == Form::Set {
        return Some(IDENTITY);
    }
    None
}

/// What happens when a command is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// It runs.
    Run,
    /// It runs; its output stays masked until revealed.
    RunMasked,
    /// Gate A first (the phone's serial typed), unless Research Mode.
    Confirm,
    /// Gate A first, in every mode (destructive).
    ConfirmAlways,
    /// Never runs.
    Refused(&'static str),
}

/// The gate for a command of class `risk`, in or out of Research Mode.
/// `refused` is [`not_offered`]'s answer for it.
pub fn gate(risk: Risk, research: bool, refused: Option<&'static str>) -> Gate {
    if let Some(why) = refused {
        return Gate::Refused(why);
    }
    match risk {
        Risk::ReadOnly => Gate::Run,
        Risk::Sensitive if research => Gate::Run,
        Risk::Sensitive => Gate::RunMasked,
        Risk::Active | Risk::Dangerous | Risk::Unknown if research => Gate::Run,
        Risk::Active | Risk::Dangerous | Risk::Unknown => Gate::Confirm,
        Risk::Destructive => Gate::ConfirmAlways,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_research_tools_classes() {
        assert_eq!(classify_command("AT", ""), Risk::ReadOnly);
        assert_eq!(classify_command("AT+CSQ", ""), Risk::ReadOnly);
        assert_eq!(classify_command("AT+CGSN", ""), Risk::Sensitive);
        assert_eq!(classify_command("AT+COPS=0", ""), Risk::Active);
        assert_eq!(classify_command("AT+COPS?", ""), Risk::Sensitive);
        assert_eq!(classify_command("AT+GOOGSETNV=1", ""), Risk::Dangerous);
        assert_eq!(classify_command("AT+NVFLUSH", ""), Risk::Destructive);
        assert_eq!(
            classify_command("AT+XYZ", "factory.rf-calibration"),
            Risk::Dangerous
        );
        assert_eq!(classify_command("AT+XYZ", ""), Risk::Unknown);
        assert_eq!(combine(Risk::Unknown, Risk::ReadOnly), Risk::ReadOnly);
        assert_eq!(combine(Risk::Sensitive, Risk::Unknown), Risk::Sensitive);
        assert_eq!(combine(Risk::Sensitive, Risk::Active), Risk::Active);
    }

    #[test]
    fn lines_split_into_commands() {
        assert_eq!(commands("AT+CSQ;+CGSN"), vec!["AT+CSQ", "AT+CGSN"]);
        assert_eq!(commands("at+cmgs=\"a;b\""), vec!["AT+cmgs=\"a;b\""]);
        assert_eq!(commands("AT"), vec!["AT"]);
        assert_eq!(name_of("AT+CGSN=1"), "AT+CGSN");
        assert_eq!(name_of("ate0"), "ATE");
        assert_eq!(name_of("AT^PHYNUM=IMEI,1"), "AT^PHYNUM");
        assert_eq!(form_of("AT+CREG?"), Form::Read);
        assert_eq!(form_of("AT+CREG=?"), Form::Test);
        assert_eq!(form_of("AT+CREG=2"), Form::Set);
        assert_eq!(form_of("AT+CSQ"), Form::Exec);
    }

    #[test]
    fn identity_writers_are_never_offered() {
        for c in [
            "AT+SNWRITE=ABC",
            "AT+SNWRITE",
            "AT+EGMR=1,7,\"123456789012345\"",
            "at+egmr=1,10,\"1\"",
            "AT^PHYNUM=IMEI,123",
            "AT^CIMEI=\"1\"",
            "AT+GOOGSETNV=\"CAL.Common.Imei\",\"1\"",
            "AT+GOOGSETNV",
            "AT^NVWR=0,15,01",
            "AT$QCNV=\"/nv/item_files/x\",1",
            "AT+GOOGSETIMEISHA=00",
            "AT+SETIMEI=1",
            "AT+XIMEI=\"35\"",
            "AT+GOOGSETFTM=1",
            "AT+CSQ;+SNWRITE=1",
            "AT!NVENCRYPTIMEI=1,2",
            "AT+WIMEI=\"1\"",
        ] {
            assert!(not_offered(c).is_some(), "{c} must not be offered");
            for research in [false, true] {
                for r in Risk::ALL {
                    assert!(matches!(
                        gate(r, research, not_offered(c)),
                        Gate::Refused(_)
                    ));
                }
            }
        }
    }

    /// The lead's hard limits, each form that must stay refused - in and
    /// out of Research Mode, at every class, however it is written.
    #[test]
    fn the_hard_limits_stay_refused() {
        let refused = [
            // NV identity writes: AT+GOOGSETNV whole
            "AT+GOOGSETNV",
            "AT+GOOGSETNV?",
            "AT+GOOGSETNV=?",
            "AT+GOOGSETNV=\"CAL.Common.Imei\",\"1\"",
            "at+googsetnv=1",
            "AT + GOOGSETNV = 1",
            "AT+ GOOG SETNV=1",
            "AT+CSQ;+GOOGSETNV=1",
            "ATE0+GOOGSETNV=1",
            "AT+CSQ+GOOGSETNV=1",
            "ATE0V1;+CMEE=2;+GOOGSETNV=\"x\",\"y\"",
            // other raw NV writers, every form
            "AT^NVWR=0,15,01",
            "AT^NVWR?",
            "AT$QCNV=\"/nv/item_files/x\",1",
            "AT+QNVW=?",
            // the factory / boot mode switch: set and exec forms
            "AT+GOOGSETFTM=1",
            "AT+GOOGSETFTM=0",
            "AT+GOOGSETFTM",
            "at+googsetftm=1",
            "AT +GOOGSETFTM=1",
            "ATZ+GOOGSETFTM=1",
            "AT+CGSN;+GOOGSETFTM=1",
            // IMEI / MEID / serial / MAC writes
            "AT+SNWRITE=ABC",
            "AT+EGMR=1,7,\"123456789012345\"",
            "AT + EGMR = 1,7,\"1\"",
            "ATE0+EGMR=1,7,\"1\"",
            "AT^PHYNUM=IMEI,123",
            "AT^CIMEI=\"1\"",
            "AT+GOOGSETIMEISHA=00",
            "AT+SETIMEI=1",
            "AT+WIMEI=\"1\"",
            "AT!NVENCRYPTIMEI=1,2",
            "AT+SETWIFIMAC=001122334455",
            "AT+SETBTADDR=001122334455",
            "AT+MEIDWRITE=A0000000000000",
            "AT+SETSERIAL=X",
        ];
        for c in refused {
            assert!(not_offered(c).is_some(), "{c} must stay refused");
            for research in [false, true] {
                for r in Risk::ALL {
                    assert!(
                        matches!(gate(r, research, not_offered(c)), Gate::Refused(_)),
                        "{c}"
                    );
                }
            }
        }
        // what stays allowed (reads)
        for c in [
            "AT+GOOGSETFTM?",
            "AT+GOOGSETFTM=?",
            "AT+GOOGGETNV=1",
            "AT+CGSN",
            "AT + CSQ",
            "ATE0V1+CMEE=2",
            "AT+CMGS=\"+4915112345678\"",
            "ATD+4915112345678;",
        ] {
            assert_eq!(not_offered(c), None, "{c}");
        }
    }

    #[test]
    fn runs_of_commands_split() {
        assert_eq!(parts("ATE0V1+CMEE=2"), vec!["ATE0", "ATV1", "AT+CMEE=2"]);
        assert_eq!(parts("AT + CSQ ; + CGSN"), vec!["AT+CSQ", "AT+CGSN"]);
        assert_eq!(parts("ATS0=1&FZ"), vec!["ATS0=1", "AT&F", "ATZ"]);
        assert_eq!(parts("ATS7?"), vec!["ATS7?"]);
        assert_eq!(parts("AT+CSQ+CGSN"), vec!["AT+CSQ", "AT+CGSN"]);
        assert_eq!(parts("AT+CSCA=+4917"), vec!["AT+CSCA=+4917"]);
        assert_eq!(parts("ATD+4917;"), vec!["ATD+4917"]);
        assert_eq!(parts("AT+CMGS=\"+49 1&x\""), vec!["AT+CMGS=\"+49 1&x\""]);
        assert_eq!(parts("AT"), vec!["AT"]);
        assert_eq!(canonical(" AT + C \"a b\" "), "AT+C\"a b\"");
    }

    #[test]
    fn identity_readers_run() {
        for c in [
            "AT+GOOGGETIMEISHA",
            "AT+GOOGVERIFYIMEISHA",
            "AT+CGSN",
            "AT+CGSN=1",
            "AT+GSN",
            "AT+EGMR=0,7",
            "AT+GOOGSETFTM?",
            "AT+XIMEI?",
            "AT+XIMEI=?",
            "AT+GOOGGETNV=1",
            "AT+SNINFO",
            "AT+CIMI",
        ] {
            assert_eq!(not_offered(c), None, "{c} reads");
        }
    }

    #[test]
    fn the_gate() {
        assert_eq!(gate(Risk::ReadOnly, false, None), Gate::Run);
        assert_eq!(gate(Risk::Sensitive, false, None), Gate::RunMasked);
        assert_eq!(gate(Risk::Sensitive, true, None), Gate::Run);
        for r in [Risk::Active, Risk::Dangerous, Risk::Unknown] {
            assert_eq!(gate(r, false, None), Gate::Confirm);
            assert_eq!(gate(r, true, None), Gate::Run);
        }
        // destructive asks in Research Mode too
        assert_eq!(gate(Risk::Destructive, false, None), Gate::ConfirmAlways);
        assert_eq!(gate(Risk::Destructive, true, None), Gate::ConfirmAlways);
    }
}
