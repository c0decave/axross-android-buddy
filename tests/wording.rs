//! Review net-8 R8-3, R8-4: no user-visible string and no document says an
//! adb connection - Wireless debugging included - is encrypted, safe or
//! verified. The one correct claim is the companion channel's, allowed by
//! name. Scans EVERY string literal of src/ and crates/*/src (not a fixed
//! list) and the documents users read.
use std::path::{Path, PathBuf};

/// Words that make a sentence about adb and encryption honest: a negation,
/// "designed" (a design intent, not a fact), "cannot confirm", or the
/// companion channel (the one thing buddy calls encrypted and verified).
const ALLOW: &[&str] = &[
    "not ",
    "n't",
    "cannot",
    "can't",
    "never",
    "no encryption",
    "needs no",
    "designed",
    "confirm",
    "unencrypted",
    "companion",
];

/// Phrases that overclaim whatever else the sentence says.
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

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name()
                .is_some_and(|n| n == "target" || n == "tests" || n == ".git")
            {
                continue;
            }
            files(&p, ext, out);
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

/// The string literals of a Rust source (comments skipped).
fn literals(src: &str) -> Vec<String> {
    let b: Vec<char> = src.chars().collect();
    let (mut i, mut out) = (0, Vec::new());
    while i < b.len() {
        match b[i] {
            '/' if b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            '\'' if b.get(i + 2) == Some(&'\'')
                || (b.get(i + 1) == Some(&'\\') && b.get(i + 3) == Some(&'\'')) =>
            {
                i += if b.get(i + 1) == Some(&'\\') { 4 } else { 3 };
            }
            'r' if matches!(b.get(i + 1), Some('"') | Some('#'))
                && (i == 0 || !b[i - 1].is_alphanumeric()) =>
            {
                let mut j = i + 1;
                let mut h = 0;
                while b.get(j) == Some(&'#') {
                    h += 1;
                    j += 1;
                }
                if b.get(j) != Some(&'"') {
                    i += 1;
                    continue;
                }
                j += 1;
                let start = j;
                loop {
                    if j >= b.len() {
                        break;
                    }
                    if b[j] == '"' && (0..h).all(|k| b.get(j + 1 + k) == Some(&'#')) {
                        break;
                    }
                    j += 1;
                }
                out.push(b[start..j.min(b.len())].iter().collect());
                i = j + 1 + h;
            }
            '"' => {
                let mut j = i + 1;
                let mut s = String::new();
                while j < b.len() && b[j] != '"' {
                    if b[j] == '\\' {
                        j += 1;
                        if b.get(j) == Some(&'\n') {
                            while b.get(j).is_some_and(|c| c.is_whitespace()) {
                                j += 1;
                            }
                            continue;
                        }
                    }
                    if let Some(c) = b.get(j) {
                        s.push(*c);
                    }
                    j += 1;
                }
                out.push(s);
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn sentences(t: &str) -> Vec<String> {
    let t = t.replace('\n', " ");
    let mut out = Vec::new();
    let mut cur = String::new();
    let cs: Vec<char> = t.chars().collect();
    for (i, c) in cs.iter().enumerate() {
        cur.push(*c);
        if matches!(c, '.' | '?' | '!' | ';') && cs.get(i + 1).is_none_or(|n| n.is_whitespace()) {
            out.push(std::mem::take(&mut cur));
        }
    }
    out.push(cur);
    out
}

/// The overclaims in `text` (a user-visible string or a document paragraph).
fn overclaims(text: &str) -> Vec<String> {
    let mut bad = Vec::new();
    for s in sentences(text) {
        let l = s.to_lowercase();
        let adb = l.contains("wireless debugging")
            || l.contains("tls")
            || l.contains("adb")
            || l.contains("wi-fi debugging");
        if !adb {
            continue;
        }
        let allowed = ALLOW.iter().any(|w| l.contains(w));
        let encrypt = l.contains("encrypt");
        let safe =
            l.contains("wireless debugging") && (l.contains(" safe") || l.contains("secure"));
        if (encrypt || safe) && !allowed {
            bad.push(s.trim().to_owned());
        }
        if FORBIDDEN.iter().any(|w| l.contains(w)) {
            bad.push(s.trim().to_owned());
        }
    }
    bad
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_check_is_not_blind() {
    assert!(!overclaims("Wireless debugging (encrypted) comes first.").is_empty());
    assert!(!overclaims("prefer Wireless debugging (encrypted)").is_empty());
    assert!(!overclaims("A cable or Wireless debugging is safe from that.").is_empty());
    assert!(!overclaims("The adb connection is encrypted.").is_empty());
    assert!(
        overclaims("Wireless debugging is designed to be encrypted; buddy cannot confirm it.")
            .is_empty()
    );
    assert!(overclaims("The companion's channel is encrypted and verified.").is_empty());
    assert!(overclaims("This adb connection is not encrypted.").is_empty());
    assert_eq!(
        literals(r##"let a = "x \" y"; let c = '"'; let r = r#"raw "q" "#;"##).len(),
        2
    );
}

#[test]
fn no_string_in_the_program_says_an_adb_connection_is_encrypted_or_safe() {
    let mut fs = Vec::new();
    files(&root().join("src"), "rs", &mut fs);
    files(&root().join("crates"), "rs", &mut fs);
    let mut bad = Vec::new();
    for f in &fs {
        let src = std::fs::read_to_string(f).unwrap();
        for lit in literals(&src) {
            for s in overclaims(&lit) {
                bad.push(format!(
                    "{}: {s}",
                    f.strip_prefix(root()).unwrap().display()
                ));
            }
        }
    }
    assert!(bad.is_empty(), "overclaims:\n{}", bad.join("\n"));
}

#[test]
fn no_document_says_an_adb_connection_is_encrypted_or_safe() {
    let mut fs = vec![
        root().join("README.md"),
        root().join("SECURITY.md"),
        root().join("CHANGELOG.md"),
    ];
    files(&root().join("docs"), "md", &mut fs);
    let mut bad = Vec::new();
    for f in &fs {
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        for para in text.split("\n\n") {
            for s in overclaims(para) {
                bad.push(format!(
                    "{}: {s}",
                    f.strip_prefix(root()).unwrap().display()
                ));
            }
        }
    }
    assert!(bad.is_empty(), "overclaims:\n{}", bad.join("\n"));
}
