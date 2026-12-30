//! Every process the program starts goes without a console window of its
//! own on Windows (review 0.2.0 UI M3): the program is a window-subsystem
//! one, so a console program it starts would get a new console, a black
//! window flashing up. A textual check, as scripts/check_gui_thread.py is:
//! each `Command::new` in the program's sources (the app and its crates,
//! not the fakes or the tests) is followed within its statement by
//! `no_window` / `creation_flags` (CREATE_NO_WINDOW), or is marked
//! `// unix-only:` on the line above (code that is built for Unix only).

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            if p.ends_with("tests") {
                continue;
            }
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn every_child_process_starts_without_a_console_window() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    for c in std::fs::read_dir(root.join("crates")).unwrap() {
        let c = c.unwrap().path();
        if c.ends_with("buddy-fake") {
            continue;
        }
        if c.join("src").is_dir() {
            rust_files(&c.join("src"), &mut files);
        }
    }
    let mut seen = 0;
    let mut bad = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        // (a file's own test module is a test: not the program)
        if let Some(i) = lines
            .windows(2)
            .position(|w| w[0] == "#[cfg(test)]" && w[1] == "mod tests {")
            && lines[i..].iter().rposition(|l| *l == "}") == Some(lines.len() - i - 1)
        {
            lines.truncate(i);
        }
        for (i, l) in lines.iter().enumerate() {
            let code = l.split("//").next().unwrap_or("");
            if !code.contains("Command::new(") {
                continue;
            }
            seen += 1;
            if i > 0 && lines[i - 1].trim_start().starts_with("// unix-only:") {
                continue;
            }
            // the statement (and the few after it that set the command up)
            let after = lines[i..(i + 16).min(lines.len())].join("\n");
            if !(code.contains("no_window(")
                || after.contains("no_window(")
                || after.contains("creation_flags("))
            {
                bad.push(format!("{}:{}: {}", f.display(), i + 1, l.trim()));
            }
        }
    }
    assert!(
        seen >= 5,
        "the check found too few starts ({seen}): broken?"
    );
    assert!(
        bad.is_empty(),
        "started without CREATE_NO_WINDOW on Windows:\n{}",
        bad.join("\n")
    );
}
