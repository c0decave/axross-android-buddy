//! The Logcat filter: a level, a tag, and text or a regular expression.
//! Regular expressions are `regex-lite`'s: linear in time, so a hostile
//! line from the phone cannot freeze a search (axross review A1:H3).

use buddy_device::logcat::{Level, LogEntry};

/// The longest pattern accepted.
pub const MAX_PATTERN: usize = 500;

#[derive(Clone, Debug)]
pub struct Filter {
    pub min_level: Level,
    pub tag: String,
    needle: Option<String>,
    regex: Option<regex_lite::Regex>,
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            min_level: Level::Verbose,
            tag: String::new(),
            needle: None,
            regex: None,
        }
    }
}

impl Filter {
    /// A filter, or why the pattern is not one.
    pub fn new(min_level: Level, tag: &str, text: &str, is_regex: bool) -> Result<Filter, String> {
        if text.chars().count() > MAX_PATTERN {
            return Err(format!("at most {MAX_PATTERN} characters"));
        }
        let (needle, regex) = if text.is_empty() {
            (None, None)
        } else if is_regex {
            let r = regex_lite::RegexBuilder::new(text)
                .case_insensitive(true)
                .size_limit(1 << 20)
                .nest_limit(50)
                .build()
                .map_err(|e| buddy_adb::text::clean_line(&e.to_string().replace('\n', " "), 200))?;
            (None, Some(r))
        } else {
            (Some(text.to_lowercase()), None)
        };
        Ok(Filter {
            min_level,
            tag: tag.trim().to_owned(),
            needle,
            regex,
        })
    }

    pub fn is_all(&self) -> bool {
        self.min_level == Level::Verbose
            && self.tag.is_empty()
            && self.needle.is_none()
            && self.regex.is_none()
    }

    pub fn matches(&self, e: &LogEntry) -> bool {
        if e.level < self.min_level {
            return false;
        }
        if !self.tag.is_empty() && !e.tag.eq_ignore_ascii_case(&self.tag) {
            return false;
        }
        if let Some(n) = &self.needle
            && !e.msg.to_lowercase().contains(n.as_str())
            && !e.tag.to_lowercase().contains(n.as_str())
        {
            return false;
        }
        if let Some(r) = &self.regex
            && !r.is_match(&e.msg)
            && !r.is_match(&e.tag)
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: Level, tag: &str, msg: &str) -> LogEntry {
        LogEntry {
            sec: 0,
            nsec: 0,
            pid: 1,
            tid: 1,
            uid: None,
            level,
            tag: tag.into(),
            msg: msg.into(),
        }
    }

    #[test]
    fn levels_tags_text() {
        let f = Filter::new(Level::Warn, "", "boom", false).unwrap();
        assert!(f.matches(&entry(Level::Error, "X", "a BOOM here")));
        assert!(!f.matches(&entry(Level::Info, "X", "boom")));
        let f = Filter::new(Level::Verbose, "Notes", "", false).unwrap();
        assert!(f.matches(&entry(Level::Info, "notes", "x")));
        assert!(!f.matches(&entry(Level::Info, "Other", "x")));
    }

    #[test]
    fn a_catastrophic_pattern_is_linear() {
        let f = Filter::new(Level::Verbose, "", "(a+)+$", true).unwrap();
        let line = format!("{}!", "a".repeat(4000));
        let t = std::time::Instant::now();
        for _ in 0..20 {
            f.matches(&entry(Level::Info, "T", &line));
        }
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
    }

    #[test]
    fn bad_patterns_are_said() {
        assert!(Filter::new(Level::Verbose, "", "(", true).is_err());
        assert!(Filter::new(Level::Verbose, "", &"a".repeat(600), true).is_err());
    }
}
