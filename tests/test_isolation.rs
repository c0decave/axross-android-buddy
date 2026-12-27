//! Review net-6 R6-3: a test that sets a process-wide override (the host's
//! network, a probe's answer) before it takes the serialising lock replaces
//! the network of a test that runs under the lock. In the tests that build
//! a `Gui` (the lock is taken inside), no `set_override` may stand just
//! before the call that takes it.
use std::path::Path;

#[test]
fn no_global_override_is_set_before_the_lock_is_taken() {
    let mut bad = Vec::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let takes =
                l.contains("Gui::alone(") || l.contains("Gui::new(") || l.contains("Gui::shared(");
            if !takes || l.trim_start().starts_with("//") {
                continue;
            }
            // (the statement just before, in the same function)
            let mut j = i;
            while j > 0 {
                j -= 1;
                let t = lines[j].trim();
                if t.is_empty() || t.starts_with("//") {
                    continue;
                }
                if t.contains("set_override") {
                    bad.push(format!("{}:{}", p.display(), j + 1));
                }
                break;
            }
        }
    }
    assert!(bad.is_empty(), "set before the lock is taken: {bad:?}");
}
