//! The fake phone's lock screen, for the Wake / Unlock / Lock tests: the
//! screen on or off, a lock screen showing or not, its kind (swipe, PIN,
//! password, pattern), the entry (bouncer) up, a lockout that ignores
//! every entry - and what the shell's `input`, `wm dismiss-keyguard`,
//! `dumpsys window policy`, `dumpsys power`, `dumpsys lock_settings` and
//! `uiautomator dump` see and do.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FakeLock {
    Swipe,
    Pin(String),
    Password(String),
    /// The dots 1..9.
    Pattern(Vec<u8>),
}

#[derive(Clone, Debug)]
pub struct FakeKeyguard {
    pub lock: FakeLock,
    pub screen_on: bool,
    pub showing: bool,
    /// The PIN, password or pattern entry is up.
    pub bouncer: bool,
    /// Locked out after wrong tries: entries are ignored.
    pub locked_out: bool,
    /// Wrong entries seen.
    pub failed: u32,
    /// Times it was unlocked.
    pub unlocks: u32,
    /// What `input text` typed into the entry so far.
    pub typed: String,
    /// The gesture being drawn (`input motionevent`).
    pub pointer: Vec<(i32, i32)>,
    /// The pattern view's place (left, top, right, bottom).
    pub bounds: (i32, i32, i32, i32),
    /// `uiautomator dump` fails (as it does on some phones).
    pub no_uiautomator: bool,
    /// `dumpsys lock_settings` says nothing of the kind.
    pub hide_kind: bool,
    /// KEYCODE_SLEEP leaves the screen on (only POWER turns it off).
    pub sleep_ignored: bool,
    /// Every `input text` fails, its error echoing the command (a secret
    /// in it must never reach the window or the log).
    pub refuse_input: bool,
}

impl FakeKeyguard {
    /// A locked phone with `lock`, its screen off.
    pub fn new(lock: FakeLock) -> FakeKeyguard {
        FakeKeyguard {
            lock,
            screen_on: false,
            showing: true,
            bouncer: false,
            locked_out: false,
            failed: 0,
            unlocks: 0,
            typed: String::new(),
            pointer: Vec::new(),
            bounds: (90, 1200, 990, 2100),
            no_uiautomator: false,
            hide_kind: false,
            sleep_ignored: false,
            refuse_input: false,
        }
    }

    fn secure(&self) -> bool {
        !matches!(self.lock, FakeLock::Swipe)
    }

    fn unlock(&mut self) {
        self.showing = false;
        self.bouncer = false;
        self.unlocks += 1;
    }

    fn wrong(&mut self) {
        self.failed += 1;
    }

    /// `input <args>`: what the lock screen does with it (Err: the error
    /// the shell prints).
    pub fn input(&mut self, args: &[String]) -> Result<(), String> {
        if self.refuse_input && args.first().is_some_and(|a| a == "text") {
            return Err(format!("Error: input {} was refused", args.join(" ")));
        }
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        match a.as_slice() {
            ["keyevent", k, ..] => match *k {
                "KEYCODE_WAKEUP" | "224" => self.screen_on = true,
                "KEYCODE_SLEEP" | "223" if !self.sleep_ignored => self.sleep(),
                "KEYCODE_POWER" | "26" => {
                    if self.screen_on {
                        self.sleep();
                    } else {
                        self.screen_on = true;
                    }
                }
                "KEYCODE_MENU" | "82" if self.screen_on && self.showing => self.dismiss(),
                "KEYCODE_ENTER" | "66" => {
                    if self.screen_on && self.showing && self.bouncer && !self.locked_out {
                        let ok = match &self.lock {
                            FakeLock::Pin(p) | FakeLock::Password(p) => *p == self.typed,
                            _ => false,
                        };
                        if ok {
                            self.unlock();
                        } else {
                            self.wrong();
                        }
                    }
                    self.typed.clear();
                }
                _ => {}
            },
            ["text", t] => {
                if self.screen_on && self.showing && self.bouncer && !self.locked_out {
                    self.typed.push_str(&t.replace("%s", " "));
                }
            }
            ["swipe", ..] => {
                if self.screen_on && self.showing {
                    self.dismiss();
                }
            }
            ["motionevent", action, x, y] => {
                let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) else {
                    return Ok(());
                };
                match *action {
                    "DOWN" => self.pointer = vec![(x, y)],
                    "MOVE" => self.pointer.push((x, y)),
                    "UP" => {
                        self.pointer.push((x, y));
                        let dots = self.dots();
                        self.pointer.clear();
                        if self.screen_on && self.showing && self.bouncer && !self.locked_out {
                            if self.lock == FakeLock::Pattern(dots) {
                                self.unlock();
                            } else {
                                self.wrong();
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The dots the gesture passed over.
    fn dots(&self) -> Vec<u8> {
        let (l, t, r, b) = self.bounds;
        let (cw, ch) = ((r - l) / 3, (b - t) / 3);
        let mut out: Vec<u8> = Vec::new();
        for &(x, y) in &self.pointer {
            for d in 1..=9u8 {
                let (row, col) = (i32::from((d - 1) / 3), i32::from((d - 1) % 3));
                let (cx, cy) = (l + cw * col + cw / 2, t + ch * row + ch / 2);
                if (x - cx).abs() < cw / 4 && (y - cy).abs() < ch / 4 && !out.contains(&d) {
                    out.push(d);
                }
            }
        }
        out
    }

    fn sleep(&mut self) {
        self.screen_on = false;
        self.showing = true;
        self.bouncer = false;
        self.typed.clear();
    }

    /// `wm dismiss-keyguard` (or a swipe up): a swipe lock goes, a secure
    /// one shows its entry.
    pub fn dismiss(&mut self) {
        if !self.screen_on || !self.showing {
            return;
        }
        if self.secure() {
            self.bouncer = true;
        } else {
            self.unlock();
        }
    }

    pub fn window_policy(&self) -> String {
        format!(
            "WINDOW MANAGER POLICY STATE (dumpsys window policy)\n    mShowingDream=false\n    KeyguardServiceDelegate\n      showing={}\n      showingAndNotOccluded={}\n      secure={}\n    KeyguardStateMonitor\n      mIsShowing={}\n",
            self.showing,
            self.showing,
            self.secure(),
            self.showing
        )
    }

    pub fn power(&self) -> String {
        format!(
            "POWER MANAGER (dumpsys power)\nPower Manager State:\n  mWakefulness={}\n",
            if self.screen_on { "Awake" } else { "Asleep" }
        )
    }

    pub fn lock_settings(&self) -> String {
        if self.hide_kind {
            return "Current lock settings service state:\n".into();
        }
        let kind = match self.lock {
            FakeLock::Swipe => "NONE",
            FakeLock::Pin(_) => "PIN",
            FakeLock::Password(_) => "PASSWORD",
            FakeLock::Pattern(_) => "PATTERN",
        };
        format!(
            "Current lock settings service state:\n  User State:\n    User 0\n      CredentialType: {kind}\n"
        )
    }

    /// `uiautomator dump`'s XML (None: it fails).
    pub fn ui_dump(&self) -> Option<String> {
        if self.no_uiautomator {
            return None;
        }
        let (l, t, r, b) = self.bounds;
        let pattern = matches!(self.lock, FakeLock::Pattern(_)) && self.bouncer;
        Some(format!(
            "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\"><node index=\"0\" text=\"\" resource-id=\"com.android.systemui:id/{}\" class=\"android.view.View\" package=\"com.android.systemui\" bounds=\"[{l},{t}][{r},{b}]\" /></hierarchy>",
            if pattern {
                "lockPatternView"
            } else {
                "keyguard_host_view"
            }
        ))
    }
}
