//! The research tool's AT catalog: 1,269 commands from the Pixel 6-8 modem
//! firmwares, each with its category, risk class, evidence level (A full
//! handler analysis, B standard plus dispatch, C symbol/string-derived, D
//! semantics open, T text only), argument forms, firmware syntax, long
//! description, evidence and code references.
//!
//! It is embedded as `data/at-catalog.tsv.deflate`: the research tool's
//! `data/at-catalog.tsv` (14 tab-separated fields, see `data/SOURCE`)
//! compressed by [`generate`], which is deterministic - a test checks that
//! the resource is exactly what [`generate`] makes of its own content.
//! A user's catalog file adds or overrides entries as the research tool's
//! `--profile-catalog` does (5 to 14 fields; the original 8 too).
//!
//! The descriptions are the research catalog's (German). Loading and
//! searching run on a worker: the text is 2 MB.

use crate::risk::{self, Risk};

/// The embedded catalog (raw deflate of the research tool's TSV).
pub const EMBEDDED: &[u8] = include_bytes!("../data/at-catalog.tsv.deflate");
/// The deflate level [`generate`] uses.
pub const LEVEL: u8 = 10;
/// The most a catalog may inflate to.
pub const MAX_TSV: usize = 16 * 1024 * 1024;

/// The resource made of a catalog TSV: raw deflate at [`LEVEL`] (the same
/// bytes for the same input, every time).
pub fn generate(tsv: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec(tsv, LEVEL)
}

/// The TSV of a resource made by [`generate`].
pub fn inflate(resource: &[u8]) -> Result<Vec<u8>, String> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(resource, MAX_TSV)
        .map_err(|e| format!("the catalog does not inflate: {e:?}"))
}

/// Whether a line still holds a `<placeholder>` of a template: such a
/// line is never sent.
pub fn has_placeholders(line: &str) -> bool {
    line.find('<').is_some_and(|i| line[i..].contains('>'))
}

/// One command of the catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// How to run it (empty: no safe invocation is known).
    pub invocation: String,
    pub category: String,
    pub risk: Risk,
    pub description: String,
    pub parser: String,
    pub handlers: String,
    pub build_mask: u32,
    /// A, B, C, D or T (see the module's text).
    pub evidence_level: String,
    pub arguments: String,
    pub firmware_syntax: String,
    pub long_description: String,
    pub evidence: String,
    pub code_reference: String,
    /// From the user's own file.
    pub user: bool,
    /// Why buddy never runs it (identity writers), or None.
    pub not_offered: Option<&'static str>,
}

impl Entry {
    /// Whether a profile or a category run may take it as it is.
    pub fn runnable(&self) -> bool {
        !self.invocation.is_empty() && risk::not_offered(&self.invocation).is_none()
    }

    /// Why buddy never sends this entry (a hard limit), or None.
    pub fn refused(&self) -> Option<&'static str> {
        self.not_offered
            .or_else(|| risk::not_offered(&self.invocation))
            .or_else(|| risk::not_offered(&self.name))
    }

    /// An editable line for an entry that cannot run as it is: the
    /// parameters as `<placeholders>` (from the catalog's argument text),
    /// never for a refused entry. Not runnable until they are filled in
    /// ([`has_placeholders`]).
    pub fn template(&self) -> Option<String> {
        if self.refused().is_some() || !self.name.to_ascii_uppercase().starts_with("AT") {
            return None;
        }
        let quoted = self
            .arguments
            .split('`')
            .nth(1)
            .map(str::trim)
            .unwrap_or_default();
        let t = if quoted.starts_with('=') {
            format!("{}{quoted}", self.name)
        } else if quoted
            .to_ascii_uppercase()
            .starts_with(&self.name.to_ascii_uppercase())
        {
            quoted.to_owned()
        } else {
            format!("{}=<parameters>", self.name)
        };
        // (the first form only: `=?` and `?` follow after a semicolon)
        let t = t.split("; ").next().unwrap_or(&t).trim().to_owned();
        risk::not_offered(&t).is_none().then_some(t)
    }

    /// The text search looks at (lowercase).
    fn haystack(&self) -> String {
        format!(
            "{} {} {} {} {} {} {} {}",
            self.name,
            self.invocation,
            self.category,
            self.description,
            self.handlers,
            self.long_description,
            self.evidence,
            self.firmware_syntax
        )
        .to_lowercase()
    }
}

/// The firmware builds of the research catalog, by bit of `build_mask`.
pub const BUILDS: &[&str] = &[
    "g5300q-12973597-SPI",
    "g5300q-12973597",
    "g5300q-16536936",
    "g5123b-12866815",
    "g5123b-15910359",
];

/// The catalog.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    /// Lowercase search text per entry.
    hay: Vec<String>,
}

/// What a search asks for (every part optional).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    /// A category or its prefix ("gati" takes "gati.radio").
    pub category: String,
    pub risk: Option<Risk>,
    pub evidence: String,
    /// Only those with an invocation.
    pub runnable: bool,
}

fn split_tsv(line: &str) -> Vec<&str> {
    line.split('\t').collect()
}

/// Why an entry is never run: its invocation, or - without one - its name
/// in the set form (identity writers are refused in every form).
fn refused(name: &str, invocation: &str) -> Option<&'static str> {
    if !invocation.is_empty()
        && let Some(r) = risk::not_offered(invocation)
    {
        return Some(r);
    }
    risk::not_offered(name).or_else(|| risk::not_offered(&format!("{name}=1")))
}

impl Catalog {
    /// The embedded catalog (on a worker: 2 MB inflated and read).
    pub fn embedded() -> Result<Catalog, String> {
        let tsv = inflate(EMBEDDED)?;
        let text = String::from_utf8(tsv).map_err(|_| "the catalog is not UTF-8".to_owned())?;
        let mut c = Catalog::default();
        c.load_tsv(&text, "the embedded catalog", false)?;
        Ok(c)
    }

    /// Adds or merges the entries of a TSV catalog (the research tool's
    /// format: at least 5 fields, `#` comments). A user's entries override
    /// fields they give. The number of lines read.
    pub fn load_tsv(&mut self, text: &str, source: &str, user: bool) -> Result<usize, String> {
        let mut n = 0;
        for (i, line) in text.lines().enumerate() {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let f = split_tsv(line);
            if f.len() < 5 {
                return Err(format!(
                    "{source}:{}: expected at least 5 tab-separated fields",
                    i + 1
                ));
            }
            let g = |k: usize| f.get(k).map(|s| s.trim().to_owned()).unwrap_or_default();
            let build_mask = match f.get(7).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                None => 0,
                Some(m) => {
                    let parsed = match m.strip_prefix("0x").or_else(|| m.strip_prefix("0X")) {
                        Some(h) => u32::from_str_radix(h, 16),
                        None => m.parse(),
                    };
                    parsed.map_err(|_| format!("{source}:{}: invalid build mask", i + 1))?
                }
            };
            let name = g(0);
            if name.is_empty() {
                return Err(format!("{source}:{}: an entry without a name", i + 1));
            }
            let invocation = g(1);
            if !invocation.is_empty() && crate::frame::check_command(&invocation).is_some() {
                return Err(format!(
                    "{source}:{}: the invocation is not one command line",
                    i + 1
                ));
            }
            let e = Entry {
                not_offered: refused(&name, &invocation),
                name,
                invocation,
                category: g(2),
                risk: Risk::parse(&g(3)),
                description: g(4),
                parser: if f.len() > 5 { g(5) } else { "generic".into() },
                handlers: g(6),
                build_mask,
                evidence_level: g(8),
                arguments: g(9),
                firmware_syntax: g(10),
                long_description: g(11),
                evidence: g(12),
                code_reference: g(13),
                user,
            };
            self.add_or_merge(e, user);
            n += 1;
        }
        Ok(n)
    }

    /// The research tool's merge: an entry of the same name (and, where
    /// both have one, the same invocation) is completed, or overridden by
    /// a user's.
    fn add_or_merge(&mut self, incoming: Entry, prefer: bool) {
        let key = incoming.name.to_ascii_uppercase();
        for (i, cur) in self.entries.iter_mut().enumerate() {
            if cur.name.to_ascii_uppercase() != key
                || (!incoming.invocation.is_empty()
                    && !cur.invocation.is_empty()
                    && !cur.invocation.eq_ignore_ascii_case(&incoming.invocation))
            {
                continue;
            }
            macro_rules! take {
                ($f:ident) => {
                    if cur.$f.is_empty() || (prefer && !incoming.$f.is_empty()) {
                        cur.$f = incoming.$f.clone();
                    }
                };
            }
            take!(invocation);
            take!(category);
            take!(description);
            take!(handlers);
            take!(evidence_level);
            take!(arguments);
            take!(firmware_syntax);
            take!(long_description);
            take!(evidence);
            take!(code_reference);
            if cur.risk == Risk::Unknown || (prefer && incoming.risk != Risk::Unknown) {
                cur.risk = incoming.risk;
            }
            if prefer && !incoming.parser.is_empty() {
                cur.parser = incoming.parser.clone();
            }
            cur.build_mask |= incoming.build_mask;
            cur.user |= incoming.user;
            // (a user cannot lift a refusal: it is the command's, not the file's)
            cur.not_offered = refused(&cur.name, &cur.invocation);
            self.hay[i] = cur.haystack();
            return;
        }
        self.hay.push(incoming.haystack());
        self.entries.push(incoming);
    }

    /// Categories with their entry counts, sorted.
    pub fn categories(&self) -> Vec<(String, usize)> {
        let mut m = std::collections::BTreeMap::new();
        for e in &self.entries {
            *m.entry(e.category.clone()).or_insert(0usize) += 1;
        }
        m.into_iter().collect()
    }

    /// The entries `q` asks for, by index, in catalog order.
    pub fn search(&self, q: &Query) -> Vec<usize> {
        let text = q.text.trim().to_lowercase();
        let cat = q.category.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                (text.is_empty() || self.hay[*i].contains(&text))
                    && (cat.is_empty() || {
                        let c = e.category.to_lowercase();
                        c == cat || c.starts_with(&format!("{cat}."))
                    })
                    && q.risk.is_none_or(|r| e.risk == r)
                    && (q.evidence.is_empty() || e.evidence_level.eq_ignore_ascii_case(&q.evidence))
                    && (!q.runnable || e.runnable())
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// The entry for a command as typed: by invocation, else by name with
    /// `=`/`?` after it (the research tool's `find_for_invocation`).
    pub fn find(&self, command: &str) -> Option<&Entry> {
        let t = command.trim().to_ascii_uppercase();
        self.entries
            .iter()
            .find(|e| !e.invocation.is_empty() && e.invocation.eq_ignore_ascii_case(&t))
            .or_else(|| {
                self.entries.iter().find(|e| {
                    let n = e.name.to_ascii_uppercase();
                    t == n
                        || (t.len() > n.len()
                            && t.starts_with(&n)
                            && matches!(t.as_bytes()[n.len()], b'=' | b'?'))
                })
            })
    }

    /// A command line's class: every command of it looked up, the
    /// catalog's class combined with the classifier's (the research tool's
    /// `effective_risk`), the strictest one of the line.
    pub fn risk_of(&self, line: &str) -> Risk {
        // (every single command of the line: `ATE0+GOOGFLUSHNV` is
        // destructive, not ATE's read-only)
        risk::parts(line)
            .iter()
            .map(|c| {
                let e = self.find(c);
                risk::combine(
                    e.map_or(Risk::Unknown, |e| e.risk),
                    risk::classify_command(c, e.map_or("", |e| e.category.as_str())),
                )
            })
            .max_by_key(|r| r.strictness())
            .unwrap_or(Risk::Unknown)
    }

    /// A category's invocations (each once), for a category run.
    pub fn category_invocations(&self, category: &str) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        self.search(&Query {
            category: category.into(),
            runnable: true,
            ..Default::default()
        })
        .into_iter()
        .map(|i| self.entries[i].invocation.clone())
        .filter(|c| seen.insert(c.to_ascii_uppercase()))
        .collect()
    }
}

/// The research tool's profiles.
pub const PROFILES: &[&str] = &["overview", "radio", "hardware", "privacy"];

/// The commands of a profile (the research tool's `builtin_profile`).
pub fn profile(name: &str) -> &'static [&'static str] {
    match name {
        "overview" => &[
            "AT",
            "AT+CGMI",
            "AT+CGMM",
            "AT+CGMR",
            "AT+GOOGGETSWVERSION",
            "AT+GOOGGETBUILDDATE",
            "AT+GOOGSECUREBOOTSTATUS",
            "AT+COPS?",
            "AT+CEREG?",
            "AT+CSQ",
            "AT+CESQ",
        ],
        "radio" => &[
            "AT+CSQ",
            "AT+CESQ",
            "AT+COPS?",
            "AT+CREG?",
            "AT+CGREG?",
            "AT+CEREG?",
            "AT+RSRP?",
            "AT+NCELL?",
            "AT+SCELL?",
            "AT+GOOGNWINFO",
            "AT+GOOGLTECELL",
            "AT+GOOGNRCELL",
            "AT+GOOGGETRXMEAS=7",
            "AT+GOOGGETRXMEAS=8",
            "AT+GOOGGETTXPWR=7",
        ],
        "hardware" => &[
            "AT+GOOGGETHWINFO",
            "AT+GOOGGETANTSTAT",
            "AT+GOOGTHERMISTOR?",
            "AT+GOOGDEVICESTATE?",
            "AT+GOOGCPFEATURES?",
            "AT+GOOGCONFPACK?",
        ],
        "privacy" => &[
            "AT+CGSN",
            "AT+GSN",
            "AT+CIMI",
            "AT+CSUPI",
            "AT+ICCID?",
            "AT+EID?",
            "AT+CNUM",
            "AT+GOOGGETIMEISHA",
            "AT+GOOGVERIFYIMEISHA",
        ],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_catalog() {
        let c = Catalog::embedded().unwrap();
        assert_eq!(c.entries.len(), 1269);
        let count = |r: Risk| c.entries.iter().filter(|e| e.risk == r).count();
        assert_eq!(count(Risk::ReadOnly), 19);
        assert_eq!(count(Risk::Sensitive), 36);
        assert_eq!(count(Risk::Active), 14);
        assert_eq!(count(Risk::Dangerous), 896);
        assert_eq!(count(Risk::Destructive), 7);
        assert_eq!(count(Risk::Unknown), 297);
        let e = c.find("AT+GOOGGETIMEISHA").unwrap();
        assert_eq!(e.evidence_level, "A");
        assert!(e.not_offered.is_none(), "reading the IMEI-SHA is fine");
        assert!(!e.long_description.is_empty() && !e.code_reference.is_empty());
        // the identity writers are marked
        for n in ["AT+SNWRITE", "AT+GOOGSETNV", "AT+GOOGSETFTM"] {
            let e = c.entries.iter().find(|e| e.name == n).unwrap();
            assert!(e.not_offered.is_some(), "{n}");
        }
        // templates: placeholders for the open ones, none for the refused,
        // and no entry's template is itself a refused line
        let t = c.find("AT+CGDCONT").unwrap().template().unwrap();
        assert!(
            t.starts_with("AT+CGDCONT=<cid>") && has_placeholders(&t),
            "{t}"
        );
        for e in &c.entries {
            if e.refused().is_some() {
                assert!(e.template().is_none(), "{}", e.name);
            } else if let Some(t) = e.template() {
                assert!(risk::not_offered(&t).is_none(), "{t}");
            }
        }
        // (the factory mode's read form may run; the writers have none)
        assert!(c.find("AT+GOOGSETFTM?").unwrap().runnable());
        assert!(
            !c.entries
                .iter()
                .find(|e| e.name == "AT+SNWRITE")
                .unwrap()
                .runnable()
        );
        let marked: Vec<&str> = c
            .entries
            .iter()
            .filter(|e| e.not_offered.is_some())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(marked, vec!["AT+GOOGSETFTM", "AT+GOOGSETNV", "AT+SNWRITE"]);
    }

    #[test]
    fn the_resource_is_what_the_generator_makes() {
        let tsv = inflate(EMBEDDED).unwrap();
        assert_eq!(
            generate(&tsv),
            EMBEDDED,
            "regenerate data/at-catalog.tsv.deflate"
        );
        assert_eq!(generate(&tsv), generate(&tsv));
        let first = tsv.split(|&b| b == b'\n').next().unwrap();
        assert_eq!(
            first.iter().filter(|&&b| b == b'\t').count(),
            13,
            "14 fields"
        );
    }

    /// Writes the resource from the research tool's TSV:
    /// `BUDDY_MODEM_CATALOG_SRC=.../data/at-catalog.tsv cargo test -p axross-buddy-modem regenerate -- --ignored`
    #[test]
    #[ignore]
    fn regenerate() {
        let src = std::env::var_os("BUDDY_MODEM_CATALOG_SRC").expect("BUDDY_MODEM_CATALOG_SRC");
        let tsv = std::fs::read(src).unwrap();
        let out = concat!(env!("CARGO_MANIFEST_DIR"), "/data/at-catalog.tsv.deflate");
        std::fs::write(out, generate(&tsv)).unwrap();
    }

    #[test]
    fn search_categories_and_risk() {
        let c = Catalog::embedded().unwrap();
        let cats = c.categories();
        assert!(
            cats.iter()
                .any(|(n, k)| n == "factory.rf-calibration" && *k == 887)
        );
        let hits = c.search(&Query {
            text: "imei".into(),
            ..Default::default()
        });
        assert!(
            hits.iter()
                .any(|&i| c.entries[i].name == "AT+GOOGGETIMEISHA")
        );
        let gati = c.search(&Query {
            category: "gati".into(),
            ..Default::default()
        });
        assert!(
            gati.iter()
                .all(|&i| c.entries[i].category.starts_with("gati."))
        );
        assert!(
            c.search(&Query {
                evidence: "a".into(),
                ..Default::default()
            })
            .len()
                == 2
        );
        assert_eq!(c.risk_of("AT+CSQ"), Risk::ReadOnly);
        assert_eq!(c.risk_of("AT+CGSN"), Risk::Sensitive);
        assert_eq!(c.risk_of("AT+CSQ;+CGSN"), Risk::Sensitive);
        assert_eq!(c.risk_of("AT+NVFLUSH"), Risk::Destructive);
        assert_eq!(c.risk_of("AT+CSQ;+NVFLUSH"), Risk::Destructive);
        assert_eq!(c.risk_of("AT+NOSUCHTHING"), Risk::Unknown);
        assert_eq!(c.risk_of("AT+CFUN=0"), Risk::Active);
        for p in PROFILES {
            assert!(!profile(p).is_empty());
            for cmd in profile(p) {
                assert!(risk::not_offered(cmd).is_none());
            }
        }
    }

    #[test]
    fn a_users_file_adds_and_overrides_but_never_lifts_a_refusal() {
        let mut c = Catalog::embedded().unwrap();
        // the research tool's example file
        let n = c
            .load_tsv(
                "# name\tinvocation\tcategory\trisk\tdescription\tparser\thandlers\tbuild_mask\nAT+GOOGCHPPCELLINFO\tAT+GOOGCHPPCELLINFO=0\tgati.radio\tsensitive\tCHPP cell information for stack 0.\tgeneric\t\t0x0\n",
                "extra.tsv",
                true,
            )
            .unwrap();
        assert_eq!(n, 1);
        let e = c.find("AT+GOOGCHPPCELLINFO=0").unwrap();
        assert!(e.user);
        assert_eq!(e.description, "CHPP cell information for stack 0.");
        c.load_tsv(
            "AT+SNWRITE\tAT+SNWRITE=1\tmine\tread-only\tharmless, says the file\n",
            "x",
            true,
        )
        .unwrap();
        let e = c.find("AT+SNWRITE=1").unwrap();
        assert!(e.not_offered.is_some());
        c.load_tsv(
            "AT+MINE\tAT+MINE?\tmine\tread-only\tmy command\n",
            "x",
            true,
        )
        .unwrap();
        assert_eq!(c.risk_of("AT+MINE?"), Risk::ReadOnly);
        assert!(c.load_tsv("AT+X\tAT+X\n", "bad", true).is_err());
        assert!(
            c.load_tsv("AT+X\tAT+X\rAT+CFUN=0\tc\tread-only\td\n", "bad", true)
                .is_err()
        );
        assert!(
            c.load_tsv("AT+X\t\tc\tread-only\td\t\t\tzz\n", "bad", true)
                .is_err()
        );
    }
}
