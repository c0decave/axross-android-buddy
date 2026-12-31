//! The file editor's jobs (0.3.0, docs/FILES.md "Edit files"): opening a
//! phone's file, a page of a large one, a search in the bytes, a save, a
//! save as a copy and a new file - each on a worker, its result an
//! [`Event::Edit`] or [`Event::FileMade`]. The phone's side of each is
//! `buddy_device::edit`.
//!
//! No job logs a byte, a character or a path of the file: the job runtime
//! logs the job's name only (src/jobs.rs).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_device::Device;
use buddy_device::edit::{self, EditError, How, Opened, Saved, Version};

use crate::editbuf::{self, Needle};
use crate::jobs::{DeviceKey, Event, Jobs};

/// What an editor's job sends back (to the editor `id`).
#[derive(Debug)]
pub enum EditEv {
    /// Bytes read or written so far, of `total`.
    Progress { done: u64, total: u64 },
    /// The file read (`load`: the read's number - an older read's result
    /// is dropped).
    Opened {
        load: u64,
        result: Result<Opened, EditError>,
    },
    /// Page `page` of a large file (`load`: the read it belongs to).
    Page {
        load: u64,
        page: u64,
        result: Result<Vec<u8>, EditError>,
    },
    /// The unsaved bytes written to this computer (a phone that is gone:
    /// review 1 H1): the file written, or why not.
    SavedHere(Result<std::path::PathBuf, String>),
    /// A search's result (`seq`: the search's own number).
    Found {
        seq: u64,
        at: Option<(usize, usize)>,
    },
    /// A save of the buffer's state `state`; `ours`: the SHA-256 of the
    /// bytes it was to write; `copy`: saved as a copy beside the file.
    Saved {
        state: u64,
        ours: String,
        copy: bool,
        result: Result<Saved, EditError>,
    },
}

/// Saves running now (quitting asks first).
static SAVING: AtomicUsize = AtomicUsize::new(0);

/// How many saves run now.
pub fn saving() -> usize {
    SAVING.load(Ordering::SeqCst)
}

struct Saving;

impl Saving {
    fn start() -> Saving {
        SAVING.fetch_add(1, Ordering::SeqCst);
        Saving
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        SAVING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Progress at most ten times a second, and at every 1/32 of the whole
/// and the end: a phone that stalls right after a fast part still shows
/// where it is (not the last figure older than 100 ms) - at most 32 more.
struct Every {
    at: Instant,
    sent: u64,
}

impl Every {
    fn new() -> Every {
        Every {
            at: Instant::now(),
            sent: 0,
        }
    }

    fn ready(&mut self, done: u64, total: u64) -> bool {
        let step = (total / 32).max(1);
        if done >= total
            || self.at.elapsed() >= Duration::from_millis(100)
            || done.saturating_sub(self.sent) >= step
        {
            self.at = Instant::now();
            self.sent = done;
            true
        } else {
            false
        }
    }
}

fn send(jobs: &Jobs, key: &DeviceKey, id: u64, ev: EditEv, cancel: &Cancel) {
    jobs.send(
        Event::Edit {
            key: key.clone(),
            id,
            ev,
        },
        Some(cancel),
    );
}

/// Opens `path` for the editor `id` (`load`: the read's number).
pub fn open(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    load: u64,
    path: Vec<u8>,
    cancel: Cancel,
) {
    let key2 = key.clone();
    jobs.spawn_or(
        "edit-open",
        move |jobs| {
            let mut every = Every::new();
            let r = edit::open(&dev, &path, &cancel, &mut |done, total| {
                if every.ready(done, total) {
                    // (never waits on a full channel: progress may be lost)
                    jobs.post(Event::Edit {
                        key: key.clone(),
                        id,
                        ev: EditEv::Progress { done, total },
                    });
                }
            });
            send(jobs, &key, id, EditEv::Opened { load, result: r }, &cancel);
        },
        // (a job that panicked or never ran: said, the tab never waits)
        move |jobs| {
            jobs.post(Event::Edit {
                key: key2,
                id,
                ev: EditEv::Opened {
                    load,
                    result: Err(EditError::Failed(
                        "the open ended by an internal error".into(),
                    )),
                },
            });
        },
    );
}

/// Reads page `page` of a large file.
#[allow(clippy::too_many_arguments)]
pub fn page(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    load: u64,
    path: Vec<u8>,
    size: u64,
    page: u64,
    cancel: Cancel,
) {
    let key2 = key.clone();
    jobs.spawn_or(
        "edit-page",
        move |jobs| {
            let result = edit::read_page(&dev, &path, size, page, &cancel);
            send(jobs, &key, id, EditEv::Page { load, page, result }, &cancel);
        },
        move |jobs| {
            jobs.post(Event::Edit {
                key: key2,
                id,
                ev: EditEv::Page {
                    load,
                    page,
                    result: Err(EditError::Failed(
                        "the read ended by an internal error".into(),
                    )),
                },
            });
        },
    );
}

/// Searches the bytes (a snapshot: the editor's buffer goes on changing).
#[allow(clippy::too_many_arguments)]
pub fn find(
    jobs: &Jobs,
    key: DeviceKey,
    id: u64,
    seq: u64,
    data: Arc<Vec<u8>>,
    needle: Needle,
    from: usize,
    forward: bool,
    cancel: Cancel,
) {
    let key2 = key.clone();
    jobs.spawn_or(
        "edit-find",
        move |jobs| {
            let stop = || cancel.is_cancelled();
            let at = editbuf::find(&data, &needle, from, forward, &stop);
            send(jobs, &key, id, EditEv::Found { seq, at }, &cancel);
        },
        move |jobs| {
            jobs.post(Event::Edit {
                key: key2,
                id,
                ev: EditEv::Found { seq, at: None },
            });
        },
    );
}

/// What a save writes over.
#[derive(Clone, Debug)]
pub enum SaveTo {
    /// The file: `expect` the version opened (None: overwrite what is
    /// there - the user's choice after a conflict).
    File { mode: u32, expect: Option<Version> },
    /// A copy: "<name> (edited)<.ext>", numbered if taken - beside it,
    /// or in `dir`.
    Copy { dir: Option<Vec<u8>> },
}

/// Saves the bytes of the buffer's state `state` to `path`.
#[allow(clippy::too_many_arguments)]
pub fn save(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    path: Vec<u8>,
    data: Arc<Vec<u8>>,
    state: u64,
    to: SaveTo,
    how: How,
    cancel: Cancel,
) {
    let guard = Saving::start();
    let key2 = key.clone();
    jobs.spawn_or(
        "edit-save",
        move |jobs| {
            let _guard = guard;
            let ours = edit::sha256_hex(&data);
            let mut every = Every::new();
            let copy = matches!(to, SaveTo::Copy { .. });
            let result = match to {
                SaveTo::File { mode, expect } => edit::save(
                    &dev,
                    &path,
                    &data,
                    mode,
                    expect.as_ref(),
                    how,
                    &cancel,
                    &mut |done, total| {
                        if every.ready(done, total) {
                            jobs.post(Event::Edit {
                                key: key.clone(),
                                id,
                                ev: EditEv::Progress { done, total },
                            });
                        }
                    },
                ),
                SaveTo::Copy { dir } => {
                    save_copy(&dev, &path, dir, &data, how, &cancel, &mut |done, total| {
                        if every.ready(done, total) {
                            jobs.post(Event::Edit {
                                key: key.clone(),
                                id,
                                ev: EditEv::Progress { done, total },
                            });
                        }
                    })
                }
            };
            // (a save's end is never dropped: it waits for room, closing
            // ends the wait)
            send(
                jobs,
                &key,
                id,
                EditEv::Saved {
                    state,
                    ours,
                    copy,
                    result,
                },
                &Cancel::new(),
            );
        },
        move |jobs| {
            jobs.post(Event::Edit {
                key: key2,
                id,
                ev: EditEv::Saved {
                    state,
                    ours: String::new(),
                    copy: false,
                    result: Err(EditError::Failed(
                        "the save ended by an internal error - the file is as it was, or whole; reopen it to see".into(),
                    )),
                },
            });
        },
    );
}

/// A copy's name: "a (edited).txt", "a (edited 2).txt", ...
pub fn copy_name(name: &[u8], k: u32) -> Vec<u8> {
    tagged_name(name, "edited", k)
}

/// "a (<word>).txt", "a (<word> 2).txt", ... within 255 bytes: the stem
/// and a long extension cut, at a character's boundary where the name is
/// UTF-8 (review 1 L6).
pub fn tagged_name(name: &[u8], word: &str, k: u32) -> Vec<u8> {
    // (the extension: after the last dot, not a leading one)
    let dot = name.iter().rposition(|&c| c == b'.').filter(|&i| i > 0);
    let (stem, ext) = match dot {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, &b""[..]),
    };
    let tag = if k <= 1 {
        format!(" ({word})")
    } else {
        format!(" ({word} {k})")
    };
    // (a long extension leaves the stem half the room at the least)
    let ext = edit::cut_name(ext, (255 - tag.len()) / 2);
    let room = 255usize.saturating_sub(tag.len() + ext.len());
    let mut n = edit::cut_name(stem, room).to_vec();
    n.extend_from_slice(tag.as_bytes());
    n.extend_from_slice(ext);
    n
}

/// An editor's bytes saved on this computer, in `dir`, as "<name> (unsaved
/// edit).ext" (numbered if taken; never over a file): a phone that is gone
/// (review 1 H1).
pub fn save_here(
    jobs: &Jobs,
    key: DeviceKey,
    id: u64,
    dir: std::path::PathBuf,
    name: Vec<u8>,
    data: Arc<Vec<u8>>,
) {
    let key2 = key.clone();
    jobs.spawn_or(
        "edit-save-here",
        move |jobs| {
            let r = write_here(&dir, &name, &data);
            jobs.send(
                Event::Edit {
                    key,
                    id,
                    ev: EditEv::SavedHere(r),
                },
                None,
            );
        },
        move |jobs| {
            jobs.post(Event::Edit {
                key: key2,
                id,
                ev: EditEv::SavedHere(Err("ended by an internal error".into())),
            });
        },
    );
}

// gui-worker: save_here's job
fn write_here(
    dir: &std::path::Path,
    name: &[u8],
    data: &[u8],
) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    // (a name this computer takes: no separators, no characters Windows
    // refuses, no control characters)
    let safe: String = String::from_utf8_lossy(name)
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    for k in 1..=50 {
        let n = tagged_name(safe.as_bytes(), "unsaved edit", k);
        let path = dir.join(String::from_utf8_lossy(&n).as_ref());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                return f
                    .write_all(data)
                    .and_then(|_| f.sync_all())
                    .map(|_| path)
                    .map_err(|e| e.to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free name (50 of them there already)".into())
}

// gui-worker: the save's job
fn save_copy(
    dev: &Device,
    path: &[u8],
    dir: Option<Vec<u8>>,
    data: &[u8],
    how: How,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Saved, EditError> {
    let dir = dir.unwrap_or_else(|| buddy_device::files::parent(path));
    let name = buddy_device::files::base_name(path).to_vec();
    for k in 1..=50 {
        match edit::create_with(dev, &dir, &copy_name(&name, k), data, how, cancel, progress) {
            Err(EditError::Exists) => continue,
            r => return r,
        }
    }
    Err(EditError::Failed(
        "no free name for the copy (50 copies there already)".into(),
    ))
}

/// A new file `name` in `dir` (the file manager's "New file…").
#[allow(clippy::too_many_arguments)]
pub fn create(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    dir: Vec<u8>,
    name: Vec<u8>,
    data: Vec<u8>,
    how: How,
    then_edit: bool,
    cancel: Cancel,
) {
    let guard = Saving::start();
    let key2 = key.clone();
    jobs.spawn_or(
        "edit-create",
        move |jobs| {
            let _guard = guard;
            let result = edit::create(&dev, &dir, &name, &data, how, &cancel);
            jobs.send(
                Event::FileMade {
                    key,
                    result,
                    then_edit,
                },
                None,
            );
        },
        move |jobs| {
            jobs.post(Event::FileMade {
                key: key2,
                result: Err(EditError::Failed(
                    "the new file ended by an internal error: refresh the folder to see".into(),
                )),
                then_edit: false,
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_said_at_each_step_even_when_fast() {
        let mut e = Every::new();
        let total = 32 << 20;
        // (a fast start: every 1/32 is said, the small ones in between not)
        assert!(!e.ready(64 << 10, total));
        assert!(e.ready(1 << 20, total));
        assert!(!e.ready((1 << 20) + 1, total));
        assert!(e.ready(2 << 20, total));
        assert!(e.ready(total, total));
    }

    #[test]
    fn copy_names() {
        assert_eq!(copy_name(b"a.txt", 1), b"a (edited).txt");
        assert_eq!(copy_name(b"a.txt", 3), b"a (edited 3).txt");
        assert_eq!(copy_name(b".bashrc", 1), b".bashrc (edited)");
        assert_eq!(copy_name(b"noext", 2), b"noext (edited 2)");
        assert_eq!(copy_name(b"a.tar.gz", 1), b"a.tar (edited).gz");
        let long = vec![b'x'; 255];
        assert!(copy_name(&long, 9).len() <= 255);
    }

    #[test]
    fn copy_names_stay_within_a_name_and_whole_characters() {
        // (review 1 L6: a long extension, a cut inside a character)
        let mut n = b"a.".to_vec();
        n.extend(std::iter::repeat_n(b'e', 250));
        let c = copy_name(&n, 1);
        assert!(c.len() <= 255, "{}", c.len());
        assert!(c.starts_with(b"a (edited)."));
        let u = "\u{e4}".repeat(120) + ".txt";
        let c = copy_name(u.as_bytes(), 2);
        assert!(c.len() <= 255);
        assert!(std::str::from_utf8(&c).is_ok());
        assert!(c.ends_with(b" (edited 2).txt"));
    }

    #[test]
    fn unsaved_bytes_are_written_here_never_over_a_file() {
        let d = buddy_fake::scratch::shared(format!("buddy-save-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a (unsaved edit).txt"), b"there").unwrap();
        let p = write_here(&d, b"a.txt", b"mine").unwrap();
        assert_eq!(p, d.join("a (unsaved edit 2).txt"));
        assert_eq!(std::fs::read(&p).unwrap(), b"mine");
        assert_eq!(
            std::fs::read(d.join("a (unsaved edit).txt")).unwrap(),
            b"there"
        );
        let p = write_here(&d, b"x:y?.bin", b"1").unwrap();
        assert_eq!(p, d.join("x_y_ (unsaved edit).bin"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
