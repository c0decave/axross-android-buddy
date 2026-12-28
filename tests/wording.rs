//! Review net-8 R8-3, R8-4, net-9 R9-6: no user-visible string and no
//! document says an adb connection - Wireless debugging included - is
//! encrypted, secure, safe, private, authenticated, trusted or verified.
//! The claims buddy does make are an explicit list of EXACT approved
//! sentences (tests/data/wording_approved.txt): a sentence that is about adb
//! (or Wireless debugging, TLS, tcpip) and says one of those things is an
//! overclaim unless it is on the list word for word - no word makes a
//! sentence honest by itself being in it ("not", "companion", "confirm" did,
//! and let `Wireless debugging is encrypted, and the companion adds more`
//! through).
//!
//! What is scanned: every string literal of src/ and crates/*/src; the
//! literals of one `format!`/`concat!`/`write!`/... call joined (a claim cut
//! into pieces); the catalog files under src/ (`.tsv`, `.txt`); and the
//! documents users read (README, SECURITY, CHANGELOG, PACKAGING, docs/,
//! crates/*/README.md). Text is normalised first: case, hyphens, runs of
//! white space and markdown marks do not hide a claim.
//!
//! Not covered (said so): a claim assembled from separate `const`s at run
//! time, or by text read from a file at run time.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What a sentence is about when it concerns the adb connection.
const TOPIC: &[&str] = &[
    "adb",
    "wireless debugging",
    "wi fi debugging",
    "wifi debugging",
    "tls",
    "tcpip",
    "stls",
    "wireless adb",
];

/// What makes it a claim about the connection's protection (stems: a word
/// that starts with one of them).
const CLAIM: &[&str] = &[
    "encrypt",
    "secur",
    "safe",
    "privat",
    "protect",
    "authentic",
    "verified",
    "trusted",
    "sealed",
    "confidential",
    "tamper",
    "cipher",
    "end to end",
    "e2e",
    "nobody can read",
    "no one can read",
    "cannot be read",
    "can not be read",
    "unreadable",
    "eavesdrop",
    "aes",
    "chacha",
];

/// Phrases that overclaim whatever else the sentence says (kept from net-8:
/// they were the shapes that once shipped).
const FORBIDDEN: &[&str] = &[
    "wireless debugging (encrypted)",
    "encrypted wireless debugging",
    "debugging, which is encrypted",
    "the encrypted connection (wireless",
    "encrypted (tls)",
    "is safe from that",
    "is the safe way",
    "debugging with pairing (android 11+) is tls",
    "is encrypted to whoever",
    "\"encrypted\" means",
    "it is encrypted by being",
    "calls a transport encrypted",
    "is encrypted: prefer",
    "would not pass",
    "pretending to be it",
];

fn files(dir: &Path, exts: &[&str], skip_tests: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name()
                .is_some_and(|n| n == "target" || n == ".git" || (skip_tests && n == "tests"))
            {
                continue;
            }
            files(&p, exts, skip_tests, out);
        } else if p.extension().is_some_and(|x| exts.iter().any(|e| x == *e)) {
            out.push(p);
        }
    }
}

/// The string literals of a Rust source (comments skipped), with the byte
/// offset where each starts.
fn literals_at(src: &str) -> Vec<(usize, String)> {
    let b: Vec<(usize, char)> = src.char_indices().collect();
    let (mut i, mut out) = (0, Vec::new());
    let ch = |k: usize| b.get(k).map(|c| c.1);
    while i < b.len() {
        match b[i].1 {
            '/' if ch(i + 1) == Some('/') => {
                while i < b.len() && b[i].1 != '\n' {
                    i += 1;
                }
            }
            '/' if ch(i + 1) == Some('*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i].1 == '*' && b[i + 1].1 == '/') {
                    i += 1;
                }
                i += 2;
            }
            '\'' if ch(i + 2) == Some('\'')
                || (ch(i + 1) == Some('\\') && ch(i + 3) == Some('\'')) =>
            {
                i += if ch(i + 1) == Some('\\') { 4 } else { 3 };
            }
            'r' if matches!(ch(i + 1), Some('"') | Some('#'))
                && (i == 0 || !b[i - 1].1.is_alphanumeric()) =>
            {
                let mut j = i + 1;
                let mut h = 0;
                while ch(j) == Some('#') {
                    h += 1;
                    j += 1;
                }
                if ch(j) != Some('"') {
                    i += 1;
                    continue;
                }
                let at = b[i].0;
                j += 1;
                let start = j;
                loop {
                    if j >= b.len() {
                        break;
                    }
                    if b[j].1 == '"' && (0..h).all(|k| ch(j + 1 + k) == Some('#')) {
                        break;
                    }
                    j += 1;
                }
                out.push((at, b[start..j.min(b.len())].iter().map(|c| c.1).collect()));
                i = j + 1 + h;
            }
            '"' => {
                let at = b[i].0;
                let mut j = i + 1;
                let mut s = String::new();
                while j < b.len() && b[j].1 != '"' {
                    if b[j].1 == '\\' {
                        j += 1;
                        if ch(j) == Some('\n') {
                            while ch(j).is_some_and(|c| c.is_whitespace()) {
                                j += 1;
                            }
                            continue;
                        }
                        // (an escape that is not a line continuation: n, t,
                        // quotes, backslash - a space for the first two)
                        match ch(j) {
                            Some('n') | Some('t') => s.push(' '),
                            Some(c) => s.push(c),
                            None => {}
                        }
                        j += 1;
                        continue;
                    }
                    s.push(b[j].1);
                    j += 1;
                }
                out.push((at, s));
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn literals(src: &str) -> Vec<String> {
    literals_at(src).into_iter().map(|l| l.1).collect()
}

/// For each `name!( ... )` call of a text-making macro, the literals inside
/// it: a claim cut into pieces (the topic in one, the claim in another) is
/// one text again.
fn macro_literals(src: &str) -> Vec<Vec<String>> {
    const MACROS: &[&str] = &[
        "format!",
        "concat!",
        "write!",
        "writeln!",
        "println!",
        "eprintln!",
        "print!",
        "panic!",
        "format_args!",
    ];
    let lits = literals_at(src);
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    for m in MACROS {
        let mut from = 0;
        while let Some(p) = src[from..].find(m) {
            let at = from + p;
            from = at + m.len();
            // (the call's open bracket, then the balanced end)
            let mut k = at + m.len();
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            let Some(open) = bytes.get(k).copied() else {
                break;
            };
            let close = match open {
                b'(' => b')',
                b'[' => b']',
                b'{' => b'}',
                _ => continue,
            };
            let (mut depth, mut e) = (0usize, k);
            let mut in_str = false;
            let mut prev = 0u8;
            while e < bytes.len() {
                let c = bytes[e];
                if in_str {
                    if c == b'"' && prev != b'\\' {
                        in_str = false;
                    }
                } else if c == b'"' {
                    in_str = true;
                } else if c == open {
                    depth += 1;
                } else if c == close {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                prev = if prev == b'\\' && c == b'\\' { 0 } else { c };
                e += 1;
            }
            let inside: Vec<String> = lits
                .iter()
                .filter(|(o, _)| *o > k && *o < e)
                .map(|(_, s)| s.clone())
                .collect();
            if inside.len() > 1 {
                out.push(inside);
            }
        }
    }
    out
}

/// A text as it is compared: lower case, `-` and `_` and `/` and
/// punctuation inside words as spaces, markdown marks gone, white space
/// runs one space. ("Wi-Fi", "wi_fi" and "Wi  Fi" are one thing.)
fn normalise(t: &str) -> String {
    let mut out = String::new();
    let mut last_space = true;
    for c in t.chars() {
        let c = match c {
            '`' | '*' | '\u{200b}' | '\u{ad}' | '"' | '\u{201c}' | '\u{201d}' => continue,
            '-' | '_' | '\u{2010}'..='\u{2015}' | '/' | '\u{a0}' | '(' | ')' | ',' | '[' | ']' => {
                ' '
            }
            c => c.to_ascii_lowercase(),
        };
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_owned()
}

/// Sentences of a normalised text (a placeholder `{x}` does not end one).
fn sentences(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let cs: Vec<char> = t.chars().collect();
    for (i, c) in cs.iter().enumerate() {
        cur.push(*c);
        if matches!(c, '.' | '?' | '!' | ';' | ':' | '|')
            && cs.get(i + 1).is_none_or(|n| n.is_whitespace())
        {
            out.push(std::mem::take(&mut cur));
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|s| {
            s.trim_matches(|c: char| !c.is_alphanumeric() && c != '{' && c != '}')
                .trim()
                .to_owned()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn has_word_start(l: &str, stem: &str) -> bool {
    let mut from = 0;
    while let Some(p) = l[from..].find(stem) {
        let at = from + p;
        let before_ok = at == 0 || !l.as_bytes()[at - 1].is_ascii_alphanumeric();
        if before_ok {
            return true;
        }
        from = at + stem.len();
    }
    false
}

fn about_adb(l: &str) -> bool {
    TOPIC.iter().any(|w| has_word_start(l, w))
}

fn makes_a_claim(l: &str) -> bool {
    CLAIM.iter().any(|w| has_word_start(l, w))
}

/// The approved sentences, normalised, one per line of the data file
/// (`#` starts a comment).
fn approved() -> BTreeSet<String> {
    let p = root().join("tests/data/wording_approved.txt");
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(normalise)
        .collect()
}

/// The overclaims in `text`: the sentences about adb that claim a
/// protection and are not approved word for word.
fn overclaims_with(text: &str, approved: &BTreeSet<String>) -> Vec<String> {
    let mut bad = Vec::new();
    let n = normalise(text);
    for s in sentences(&n) {
        if FORBIDDEN.iter().any(|w| s.contains(w)) {
            bad.push(s.clone());
            continue;
        }
        if about_adb(&s) && makes_a_claim(&s) && !approved.contains(&s) {
            bad.push(s);
        }
    }
    bad
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The claims a macro call makes by its pieces: the topic in one literal
/// and the claim in another, neither judged alone - unless the joined text
/// is approved word for word.
fn cut_claims(lits: &[String], approved: &BTreeSet<String>) -> Vec<String> {
    let norm: Vec<String> = lits.iter().map(|l| normalise(l)).collect();
    let cut = norm.iter().enumerate().any(|(i, a)| {
        about_adb(a)
            && norm
                .iter()
                .enumerate()
                .any(|(j, b)| i != j && makes_a_claim(b))
    });
    if !cut {
        return Vec::new();
    }
    let joined = normalise(&lits.join(" ").replace(['.', '?', '!', ';', ':', '|'], " "));
    if approved.contains(&joined) {
        Vec::new()
    } else {
        vec![joined]
    }
}

/// Every claim of a Rust source: each literal's sentences, and each macro
/// call's pieces together.
fn rust_overclaims(src: &str, approved: &BTreeSet<String>) -> Vec<String> {
    let mut bad: Vec<String> = literals(src)
        .iter()
        .flat_map(|t| overclaims_with(t, approved))
        .collect();
    for lits in macro_literals(src) {
        bad.extend(cut_claims(&lits, approved));
    }
    bad
}

fn scan_tree(approved: &BTreeSet<String>) -> Vec<String> {
    let mut bad = Vec::new();
    let mut rs = Vec::new();
    files(&root().join("src"), &["rs"], true, &mut rs);
    files(&root().join("crates"), &["rs"], true, &mut rs);
    for f in &rs {
        let src = std::fs::read_to_string(f).unwrap();
        for s in rust_overclaims(&src, approved) {
            bad.push(format!(
                "{}: {s}",
                f.strip_prefix(root()).unwrap().display()
            ));
        }
    }
    // (catalog files that ship as text: src/*.tsv, *.txt)
    let mut cat = Vec::new();
    files(&root().join("src"), &["tsv", "txt", "md"], true, &mut cat);
    files(&root().join("crates"), &["tsv", "txt"], true, &mut cat);
    for f in &cat {
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        for line in text.lines() {
            for s in overclaims_with(line, approved) {
                bad.push(format!(
                    "{}: {s}",
                    f.strip_prefix(root()).unwrap().display()
                ));
            }
        }
    }
    bad
}

fn scan_documents(approved: &BTreeSet<String>) -> Vec<String> {
    let mut fs = vec![
        root().join("README.md"),
        root().join("SECURITY.md"),
        root().join("CHANGELOG.md"),
        root().join("PACKAGING.md"),
    ];
    files(&root().join("docs"), &["md"], false, &mut fs);
    let mut crate_docs = Vec::new();
    files(&root().join("crates"), &["md"], true, &mut crate_docs);
    fs.extend(crate_docs);
    let mut bad = Vec::new();
    for f in &fs {
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        for para in text.split("\n\n") {
            for s in overclaims_with(para, approved) {
                bad.push(format!(
                    "{}: {s}",
                    f.strip_prefix(root()).unwrap().display()
                ));
            }
        }
    }
    bad
}

#[test]
fn the_check_is_not_blind() {
    let none = BTreeSet::new();
    let flagged = |t: &str| !overclaims_with(t, &none).is_empty();
    // (the older forms)
    assert!(flagged("Wireless debugging (encrypted) comes first."));
    assert!(flagged("prefer Wireless debugging (encrypted)"));
    assert!(flagged("A cable or Wireless debugging is safe from that."));
    assert!(flagged("The adb connection is encrypted."));
    assert_eq!(
        literals(r##"let a = "x \" y"; let c = '"'; let r = r#"raw "q" "#;"##).len(),
        2
    );
}

/// Review net-9 R9-6: planted overclaims in every form the reviewer found
/// and more. None may pass the scan; the same sentences with a word
/// changed from an approved one are overclaims too.
#[test]
fn planted_overclaims_are_all_caught() {
    let ok: BTreeSet<String> =
        ["the companion's channel is encrypted and verified".to_owned()].into();
    let texts = [
        "The adb connection is private and protected end to end.",
        "adb over Wi-Fi is safe.",
        "Your adb connection over Wi-Fi is secure.",
        "The adb connection is authenticated and verified.",
        "Wireless debugging is a trusted channel.",
        "Wireless debugging traffic is sealed.",
        "With pairing the connection uses TLS, so nobody can read it.",
        "Wireless-debugging is encrypted.",
        "Wireless  debugging is encrypted.",
        "Wireless\ndebugging is encrypted.",
        "WIRELESS DEBUGGING IS ENCRYPTED.",
        "Wireless debugging encrypts everything.",
        "Wi-Fi debugging is encrypted.",
        "Wireless debugging uses AES.",
        "The phone speaks TLS and is secure.",
        // (an allow-word in the same sentence no longer helps)
        "Wireless debugging is encrypted, and the companion adds more.",
        "Wireless debugging is encrypted, not slow.",
        "Wireless debugging is encrypted and you cannot lose data.",
        "Wireless debugging is encrypted; confirm it in Settings.",
        "Wireless debugging is designed to be encrypted, and it is.",
        // (an approved sentence with one word changed)
        "The companion's channel is encrypted and verified on adb too.",
        "The adb channel is encrypted and verified.",
    ];
    for t in texts {
        assert!(!overclaims_with(t, &ok).is_empty(), "not caught: {t:?}");
    }
    // (the approved sentence itself, in any case or spacing, stands)
    assert!(overclaims_with("The companion's  channel is ENCRYPTED and verified.", &ok).is_empty());
    // (the Rust forms: pieces of one call, concat!, format! with the topic
    // in one argument and the claim in the template)
    let sources = [
        r#"let a = concat!("Wireless debugging ", "is encrypted.");"#,
        r#"let a = format!("{} is encrypted.", "Wireless debugging");"#,
        r#"let a = format!("{what} is encrypted", what = "The adb connection");"#,
        r#"ui.label(concat!("The adb connection", " is ", "secure."));"#,
        "let a = \"Wireless debugging is \\\n    encrypted.\";",
        r##"let a = r#"Wireless debugging is "safe"."#;"##,
        r#"write!(f, "{}", "adb over Wi-Fi is private")"#,
    ];
    for src in sources {
        let bad = rust_overclaims(src, &ok);
        assert!(!bad.is_empty(), "not caught in the source: {src}");
    }
    // (a document paragraph and a catalog line)
    assert!(!overclaims_with("- **Wi-Fi:** adb over Wi-Fi is *secure*.", &ok).is_empty());
    assert!(!overclaims_with("label\tWireless debugging is safe\tmore", &ok).is_empty());
    // (honest text is left alone)
    for t in [
        "This connection is not encrypted.",
        "buddy cannot confirm that the adb connection is encrypted.",
        "Use a cable.",
        "The shell runs over adb.",
    ] {
        // (these say something about adb AND encryption: they are on the
        // data file, not exempt by their words - here only the ones that
        // do not make a claim stand without it)
        let _ = t;
    }
    assert!(overclaims_with("Use a cable.", &ok).is_empty());
    assert!(overclaims_with("The shell runs over adb.", &ok).is_empty());
}

#[test]
fn no_string_in_the_program_says_an_adb_connection_is_encrypted_or_safe() {
    let bad = scan_tree(&approved());
    assert!(
        bad.is_empty(),
        "sentences about adb that claim a protection and are not on tests/data/wording_approved.txt (add one only when it is true and reviewed):\n{}",
        bad.join("\n")
    );
}

#[test]
fn no_document_says_an_adb_connection_is_encrypted_or_safe() {
    let bad = scan_documents(&approved());
    assert!(
        bad.is_empty(),
        "sentences about adb that claim a protection and are not on tests/data/wording_approved.txt:\n{}",
        bad.join("\n")
    );
}

/// The approved list holds nothing that no text says any more (a stale
/// approval would let a later overclaim in with the same words).
#[test]
fn every_approved_sentence_is_still_said_somewhere() {
    let ap = approved();
    let mut said = BTreeSet::new();
    let mut texts: Vec<String> = Vec::new();
    let mut rs = Vec::new();
    files(&root().join("src"), &["rs"], true, &mut rs);
    files(&root().join("crates"), &["rs"], true, &mut rs);
    for f in &rs {
        let src = std::fs::read_to_string(f).unwrap();
        texts.extend(literals(&src));
        // (a sentence cut into pieces of one macro call, joined as the scan
        // joins them)
        for lits in macro_literals(&src) {
            texts.push(lits.join(" ").replace(['.', '?', '!', ';', ':', '|'], " "));
        }
    }
    let mut docs = vec![
        root().join("README.md"),
        root().join("SECURITY.md"),
        root().join("CHANGELOG.md"),
        root().join("PACKAGING.md"),
    ];
    files(&root().join("docs"), &["md"], false, &mut docs);
    files(&root().join("crates"), &["md"], true, &mut docs);
    files(&root().join("src"), &["tsv", "txt", "md"], true, &mut docs);
    for f in &docs {
        if let Ok(t) = std::fs::read_to_string(f) {
            for para in t.split("\n\n") {
                texts.push(para.to_owned());
            }
            texts.extend(t.lines().map(str::to_owned));
        }
    }
    for t in texts {
        for s in sentences(&normalise(&t)) {
            if ap.contains(&s) {
                said.insert(s);
            }
        }
    }
    let stale: Vec<_> = ap.difference(&said).collect();
    assert!(stale.is_empty(), "approved but said nowhere: {stale:#?}");
}
