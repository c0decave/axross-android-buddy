//! The tests' own files in the temporary folder, removed again: what a test
//! makes goes when its thread ends, and whatever is left (a thread cut off,
//! a folder shared by the tests of one program) when the program ends.
//! Without this every run left some hundred folders behind, and the relay's
//! tests alone filled a 4 GB `/tmp`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, PoisonError};

static ALL: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn remove(p: &Path) {
    // (a folder or a file; gone already is as good)
    if std::fs::remove_dir_all(p).is_err() {
        let _ = std::fs::remove_file(p);
    }
}

/// Removes its paths when dropped.
struct Guard(Vec<PathBuf>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.iter().for_each(|p| remove(p));
    }
}

thread_local! {
    static MINE: RefCell<Guard> = const { RefCell::new(Guard(Vec::new())) };
}

#[cfg(unix)]
extern "C" fn at_exit() {
    let all = std::mem::take(&mut *ALL.lock().unwrap_or_else(PoisonError::into_inner));
    all.iter().for_each(|p| remove(p));
}

/// `name` under the temporary folder for everything the program's tests
/// share: removed when the program ends. Nothing is made here.
pub fn shared(name: impl AsRef<Path>) -> PathBuf {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: a plain function that lives as long as the program
        #[cfg(unix)]
        unsafe {
            libc::atexit(at_exit);
        }
    });
    let p = std::env::temp_dir().join(name);
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    if !all.contains(&p) {
        all.push(p.clone());
    }
    p
}

/// As [`shared`], for one test: removed when the thread that asked ends.
pub fn path(name: impl AsRef<Path>) -> PathBuf {
    let p = shared(name);
    MINE.with(|m| m.borrow_mut().0.push(p.clone()));
    p
}
