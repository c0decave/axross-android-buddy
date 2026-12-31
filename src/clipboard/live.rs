//! Live copying without a loop (docs/CLIPBOARD.md, "Live and the loop"):
//! what this program itself put on a clipboard is remembered and never sent
//! on; and should a platform change a clip past recognition, a guard stops
//! the automatic copying after a burst.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::Key;

/// The keys remembered (per clipboard).
const REMEMBER: usize = 32;
/// More automatic copies than this within [`BURST_WITHIN`] stop live copying.
pub const BURST: usize = 8;
pub const BURST_WITHIN: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Copy,
    /// It is what we put there, or what that side already has from us.
    Echo,
    /// Too many in a short time: live copying is to be turned off.
    Runaway,
}

fn note(list: &mut VecDeque<Key>, key: Key) {
    list.retain(|k| *k != key);
    list.push_front(key);
    list.truncate(REMEMBER);
}

#[derive(Default)]
pub struct Echo {
    /// What this program put on this computer's clipboard.
    on_computer: VecDeque<Key>,
    /// What it sent to each phone.
    on_phone: HashMap<String, VecDeque<Key>>,
    copies: VecDeque<Instant>,
}

impl Echo {
    pub fn put_on_computer(&mut self, key: Key) {
        note(&mut self.on_computer, key);
    }

    pub fn put_on_phone(&mut self, phone: &str, key: Key) {
        note(self.on_phone.entry(phone.to_owned()).or_default(), key);
    }

    fn count(&mut self, now: Instant) -> Decision {
        while self
            .copies
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > BURST_WITHIN)
        {
            self.copies.pop_front();
        }
        if self.copies.len() >= BURST {
            return Decision::Runaway;
        }
        self.copies.push_back(now);
        Decision::Copy
    }

    /// This computer's clipboard shows `key`: what was put there before is
    /// gone, so the same clip copied again later is news.
    pub fn computer_shows(&mut self, key: Key) {
        if !self.on_computer.contains(&key) {
            self.on_computer.clear();
        }
    }

    /// The same for a phone's clipboard.
    pub fn phone_shows(&mut self, phone: &str, key: Key) {
        if let Some(l) = self.on_phone.get_mut(phone)
            && !l.contains(&key)
        {
            l.clear();
        }
    }

    /// A new clip on `phone`, live copying to the computer on.
    pub fn from_phone(&mut self, phone: &str, key: Key, now: Instant) -> Decision {
        if self.on_phone.get(phone).is_some_and(|l| l.contains(&key)) {
            return Decision::Echo;
        }
        self.count(now)
    }

    /// A new clip on this computer, live sending on: whether it may be sent
    /// at all (one answer for every phone).
    pub fn from_computer(&mut self, key: Key, now: Instant) -> Decision {
        if self.on_computer.contains(&key) {
            return Decision::Echo;
        }
        self.count(now)
    }

    pub fn reset_guard(&mut self) {
        self.copies.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(n: u8) -> Key {
        [n; 32]
    }

    #[test]
    fn what_came_from_the_phone_is_not_sent_back_nor_on_to_another() {
        let mut e = Echo::default();
        let t = Instant::now();
        assert_eq!(e.from_phone("A", k(1), t), Decision::Copy);
        e.put_on_computer(k(1));
        assert_eq!(e.from_computer(k(1), t), Decision::Echo);
    }

    #[test]
    fn what_was_sent_to_a_phone_is_not_copied_back() {
        let mut e = Echo::default();
        let t = Instant::now();
        assert_eq!(e.from_computer(k(2), t), Decision::Copy);
        e.put_on_phone("A", k(2));
        assert_eq!(e.from_phone("A", k(2), t), Decision::Echo);
        // (another phone's same clip is news)
        assert_eq!(e.from_phone("B", k(2), t), Decision::Copy);
    }

    #[test]
    fn a_clip_seen_again_after_another_is_news() {
        let mut e = Echo::default();
        let t = Instant::now();
        e.put_on_computer(k(1));
        e.computer_shows(k(1));
        assert_eq!(e.from_computer(k(1), t), Decision::Echo);
        e.computer_shows(k(2));
        assert_eq!(e.from_computer(k(1), t), Decision::Copy);
        e.put_on_phone("A", k(3));
        e.phone_shows("A", k(3));
        assert_eq!(e.from_phone("A", k(3), t), Decision::Echo);
        e.phone_shows("A", k(4));
        assert_eq!(e.from_phone("A", k(3), t), Decision::Copy);
    }

    #[test]
    fn a_burst_stops_it() {
        let mut e = Echo::default();
        let t = Instant::now();
        for n in 0..BURST as u8 {
            assert_eq!(e.from_computer(k(n), t), Decision::Copy);
        }
        assert_eq!(e.from_computer(k(99), t), Decision::Runaway);
        assert_eq!(
            e.from_computer(k(98), t + BURST_WITHIN + Duration::from_secs(1)),
            Decision::Copy
        );
    }
}
