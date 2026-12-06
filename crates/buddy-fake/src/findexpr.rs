//! The fake phone's `find` for names (the buddy's quick search, 0.2.1)
//! and `ls -R` (its fallback on phones without `find`).
//!
//! `find ROOT [-mindepth N] [-maxdepth N] EXPR` with `-name`, `-iname`
//! (fnmatch: `*`, `?`, `\` escapes; `-iname` folds ASCII case only, as
//! toybox's), `-type f|d`, `-prune`, `-print`, `-print0`, `-a`, `-o`, `(`
//! and `)`. `-mindepth` and `-maxdepth` are global (GNU's way); without
//! an action, `-print`. Symlinks are never followed - nor is the folder
//! given when it is one (`/sdcard` is a link on every phone: the phone's
//! `links`), unless `-H` or `-L` comes first or the folder ends in `/`
//! (POSIX, toybox: review 0.2.1 H1). `ls -R` the same: a link given
//! without a `/` at its end is listed as itself.

use crate::phone::{Node, Phone, normalize};

enum Expr {
    Name(Vec<u8>, bool),
    Type(u8),
    Prune,
    Print(u8),
    True,
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

struct Parser<'a> {
    w: &'a [Vec<u8>],
    i: usize,
    action: bool,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&[u8]> {
        self.w.get(self.i).map(|v| v.as_slice())
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut e = self.and()?;
        while self.peek() == Some(b"-o") {
            self.i += 1;
            let r = self.and()?;
            e = Expr::Or(Box::new(e), Box::new(r));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                None | Some(b"-o") | Some(b")") => return Ok(e),
                Some(b"-a") => {
                    self.i += 1;
                }
                _ => {}
            }
            let r = self.primary()?;
            e = Expr::And(Box::new(e), Box::new(r));
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let w = self.peek().ok_or("find: incomplete expression")?.to_vec();
        self.i += 1;
        let mut arg = || -> Result<Vec<u8>, String> {
            let a = self
                .w
                .get(self.i)
                .cloned()
                .ok_or("find: a missing argument")?;
            self.i += 1;
            Ok(a)
        };
        Ok(match w.as_slice() {
            b"(" => {
                let e = self.or()?;
                if self.peek() != Some(b")") {
                    return Err("find: a missing )".into());
                }
                self.i += 1;
                e
            }
            b"-name" => Expr::Name(arg()?, false),
            b"-iname" => Expr::Name(arg()?, true),
            b"-type" => Expr::Type(arg()?.first().copied().unwrap_or(b'f')),
            b"-prune" => Expr::Prune,
            b"-print" => {
                self.action = true;
                Expr::Print(b'\n')
            }
            b"-print0" => {
                self.action = true;
                Expr::Print(0)
            }
            b"-true" => Expr::True,
            other => {
                return Err(format!(
                    "find: unknown argument {}",
                    String::from_utf8_lossy(other)
                ));
            }
        })
    }
}

/// fnmatch without brackets: `*`, `?`, `\x`; `fold`: ASCII case.
fn fnmatch(p: &[u8], n: &[u8], fold: bool) -> bool {
    let eq = |a: u8, b: u8| {
        if fold {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    };
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ni));
            pi += 1;
            continue;
        }
        let lit = if pi < p.len() && p[pi] == b'\\' && pi + 1 < p.len() {
            Some((p[pi + 1], 2))
        } else if pi < p.len() && p[pi] != b'?' {
            Some((p[pi], 1))
        } else {
            None
        };
        let step = match lit {
            _ if pi < p.len() && p[pi] == b'?' => Some(1),
            Some((c, w)) if eq(c, n[ni]) => Some(w),
            _ => None,
        };
        match step {
            Some(w) => {
                pi += w;
                ni += 1;
            }
            None => match star {
                Some((sp, sn)) => {
                    pi = sp + 1;
                    ni = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// Evaluates `e` for one entry: (true/false, pruned).
fn eval(e: &Expr, path: &[u8], node: &Node, out: &mut Vec<u8>, prune: &mut bool) -> bool {
    match e {
        Expr::Name(p, fold) => {
            let base = path.rsplit(|&c| c == b'/').next().unwrap_or(path);
            fnmatch(p, base, *fold)
        }
        Expr::Type(t) => match t {
            b'd' => matches!(node, Node::Dir { .. }),
            b'f' => matches!(node, Node::File { .. }),
            b'l' => matches!(node, Node::Symlink { .. }),
            _ => false,
        },
        Expr::Prune => {
            *prune = true;
            true
        }
        Expr::Print(end) => {
            out.extend_from_slice(path);
            out.push(*end);
            true
        }
        Expr::True => true,
        Expr::And(a, b) => eval(a, path, node, out, prune) && eval(b, path, node, out, prune),
        Expr::Or(a, b) => eval(a, path, node, out, prune) || eval(b, path, node, out, prune),
    }
}

/// `find` (see the module's text): its output and how many names it
/// looked at, or its error.
pub fn find(p: &Phone, args: &[Vec<u8>]) -> Result<(Vec<u8>, usize), String> {
    let mut i = 0;
    let mut follow = false;
    while let Some(a) = args
        .get(i)
        .filter(|a| *a == b"-H" || *a == b"-L" || *a == b"-P")
    {
        follow = a != b"-P";
        i += 1;
    }
    let root = args.get(i).cloned().ok_or("find: no folder")?;
    let follow = follow || (root.len() > 1 && root.ends_with(b"/"));
    i += 1;
    let (mut min, mut max) = (0usize, usize::MAX);
    while i < args.len() {
        let n = |k: usize| -> Result<usize, String> {
            String::from_utf8_lossy(args.get(k).ok_or("find: a missing number")?)
                .parse()
                .map_err(|_| "find: not a number".to_owned())
        };
        match args[i].as_slice() {
            b"-mindepth" => min = n(i + 1)?,
            b"-maxdepth" => max = n(i + 1)?,
            _ => break,
        }
        i += 2;
    }
    let mut parser = Parser {
        w: &args[i..],
        i: 0,
        action: false,
    };
    let mut expr = if parser.peek().is_none() {
        Expr::True
    } else {
        parser.or()?
    };
    if parser.i != parser.w.len() {
        return Err("find: an unexpected argument".into());
    }
    if !parser.action {
        expr = Expr::And(Box::new(expr), Box::new(Expr::Print(b'\n')));
    }
    let root_n = normalize(&root);
    if !p.files.contains_key(&root_n) {
        return Err(format!(
            "find: {}: No such file or directory\n",
            String::from_utf8_lossy(&root)
        ));
    }
    let mut out = Vec::new();
    let mut looked = 0usize;
    // (a link given, not followed: itself only, at depth 0)
    if is_link(p, &root_n) && !follow {
        let mut prune = false;
        if min == 0 {
            eval(
                &expr,
                &root,
                &Node::Symlink { target: Vec::new() },
                &mut out,
                &mut prune,
            );
        }
        return Ok((out, 1));
    }
    // (the root as given, its entries below it)
    let mut stack: Vec<(Vec<u8>, Vec<u8>, usize)> = vec![(root.clone(), root_n, 0)];
    while let Some((shown, real, depth)) = stack.pop() {
        let Some(node) = p.files.get(&real) else {
            continue;
        };
        looked += 1;
        let mut prune = false;
        if depth >= min {
            eval(&expr, &shown, node, &mut out, &mut prune);
        }
        if matches!(node, Node::Dir { .. }) && !prune && depth < max {
            let mut kids = p.children(&real);
            kids.reverse();
            for (name, _) in kids {
                let mut s = shown.clone();
                if !s.ends_with(b"/") {
                    s.push(b'/');
                }
                s.extend_from_slice(&name);
                let mut r = real.clone();
                if r != b"/" {
                    r.push(b'/');
                }
                r.extend_from_slice(&name);
                stack.push((s, r, depth + 1));
            }
        }
    }
    Ok((out, looked))
}

/// Whether `path` (normalised) is a symlink of the phone (its `links`,
/// or a link node).
fn is_link(p: &Phone, path: &[u8]) -> bool {
    p.links.iter().any(|(from, _)| normalize(from) == path)
        || matches!(p.files.get(path), Some(Node::Symlink { .. }))
}

/// `ls -R <dir>` (toolbox's: a header `<dir>:` before each folder's
/// names, a blank line between folders; `all`: `-a`, names with a dot
/// first too - else they are neither shown nor entered). None: no such
/// folder. Also how many names it gave.
pub fn ls_r(p: &Phone, dir: &[u8], all: bool) -> Option<(Vec<u8>, usize)> {
    let root = normalize(dir);
    // (a link given without a "/" at its end: listed as itself)
    if is_link(p, &root) && !(dir.len() > 1 && dir.ends_with(b"/")) {
        let mut out = dir.to_vec();
        out.push(b'\n');
        return Some((out, 1));
    }
    if !matches!(p.files.get(&root), Some(Node::Dir { .. })) {
        return None;
    }
    let mut out = Vec::new();
    let mut n = 0;
    // (each folder as toolbox names it: the folder given, "/" and the
    // name - "/sdcard/" gives "/sdcard//DCIM")
    let mut queue = std::collections::VecDeque::from([(root, dir.to_vec())]);
    let mut first = true;
    while let Some((d, shown)) = queue.pop_front() {
        if !first {
            out.push(b'\n');
        }
        first = false;
        out.extend_from_slice(&shown);
        out.extend_from_slice(b":\n");
        for (name, node) in p.children(&d) {
            if !all && name.starts_with(b".") {
                continue;
            }
            n += 1;
            out.extend_from_slice(&name);
            out.push(b'\n');
            if matches!(node, Node::Dir { .. }) {
                let mut c = d.clone();
                if c != b"/" {
                    c.push(b'/');
                }
                c.extend_from_slice(&name);
                let mut sh = shown.clone();
                sh.push(b'/');
                sh.extend_from_slice(&name);
                queue.push_back((c, sh));
            }
        }
    }
    Some((out, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &[&str]) -> Vec<Vec<u8>> {
        s.iter().map(|x| x.as_bytes().to_vec()).collect()
    }

    #[test]
    fn names_depths_prune_and_print0() {
        let mut p = Phone::new("Pixel");
        p.files.insert(b"/sdcard/a".to_vec(), Node::dir());
        p.files
            .insert(b"/sdcard/a/Photo.JPG".to_vec(), Node::file(b"x"));
        p.files.insert(b"/sdcard/.hid".to_vec(), Node::dir());
        p.files
            .insert(b"/sdcard/.hid/photo.jpg".to_vec(), Node::file(b"x"));
        p.files.insert(b"/sdcard/a/b".to_vec(), Node::dir());
        p.files
            .insert(b"/sdcard/a/b/deep.jpg".to_vec(), Node::file(b"x"));
        let (out, _) = find(
            &p,
            &w(&[
                "-H",
                "/sdcard",
                "-mindepth",
                "1",
                "-maxdepth",
                "2",
                "-name",
                ".*",
                "-prune",
                "-o",
                "-iname",
                "*.jpg",
                "-print0",
            ]),
        )
        .unwrap();
        assert_eq!(out, b"/sdcard/a/Photo.JPG\0");
        let (out, _) = find(&p, &w(&["-H", "/sdcard", "-maxdepth", "0"])).unwrap();
        assert_eq!(out, b"/sdcard\n");
        assert!(find(&p, &w(&["/nope"])).is_err());
        assert!(fnmatch(b"*\\*x", b"a*x", false));
        assert!(fnmatch(b"?.APK", b"a.apk", true));
        assert!(!fnmatch(b"?.APK", b"a.apk", false));
        let (t, n) = ls_r(&p, b"/sdcard/a", false).unwrap();
        assert_eq!(t, b"/sdcard/a:\nPhoto.JPG\nb\n\n/sdcard/a/b:\ndeep.jpg\n");
        assert_eq!(n, 3);
        // /sdcard is a link: not followed without -H or a "/" at its end
        let q = w(&["/sdcard", "-mindepth", "1", "-iname", "*.jpg", "-print0"]);
        assert_eq!(find(&p, &q).unwrap().0, b"");
        let mut h = vec![b"-H".to_vec()];
        h.extend(q);
        assert!(!find(&p, &h).unwrap().0.is_empty());
        assert_eq!(ls_r(&p, b"/sdcard", false).unwrap().0, b"/sdcard\n");
        assert!(
            ls_r(&p, b"/sdcard/", false)
                .unwrap()
                .0
                .starts_with(b"/sdcard/:\n")
        );
    }
}
