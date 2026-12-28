//! What a session (an editor window, an agent) last had of the document files on this computer, so
//! that a save doesn't replace what something else wrote to the file since: another rCAD, an agent,
//! a GitHub sync, git by hand. The counterpart of `remote::Seen`, which does this for documents kept
//! on another computer (their working copies are left to it).
//!
//! Files are compared by content, looked at right before the new one takes their place. A file that
//! was only touched, or whose line ends or indentation a tool rewrote, hasn't changed.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Entry {
    /// The path as opened, and the file it led to (through symlinks).
    path: PathBuf,
    real: PathBuf,
    /// `fingerprint` of the content this session opened or saved last.
    was: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DiskFiles(Vec<Entry>);

/// What a save may replace.
#[derive(Clone, Debug, PartialEq)]
pub enum Replace {
    /// What this session opened or saved last. A file it never had is written over.
    Known,
    /// As `Known`, for a remote document's working copy too: a session with no `remote::Seen` of it.
    KnownAnywhere,
    /// The content with this fingerprint too: the user was asked about it.
    This(String),
    Anything,
}

#[derive(Debug)]
pub enum SaveError {
    /// The file holds something else now (its fingerprint); nothing was written.
    Changed(String),
    Io(std::io::Error),
}

/// A hash of a document file's content, whatever the white space between its JSON tokens.
pub fn fingerprint(b: &[u8]) -> String {
    let (mut text, mut quoted, mut escaped) = (Vec::with_capacity(b.len()), false, false);
    for &c in b {
        if !quoted && c.is_ascii_whitespace() {
            continue;
        }
        text.push(c);
        if escaped {
            escaped = false;
        } else if c == b'\\' {
            escaped = quoted;
        } else if c == b'"' {
            quoted = !quoted;
        }
    }
    crate::remote::sha256_hex(&text)
}

/// The path from the root, and the file it leads to.
fn places(path: &Path) -> (PathBuf, PathBuf) {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let real = std::fs::canonicalize(&abs).unwrap_or_else(|_| {
        // not there (yet, or any more): its folder may still be reached through a symlink
        match (abs.parent().and_then(|d| std::fs::canonicalize(d).ok()), abs.file_name()) {
            (Some(d), Some(n)) => d.join(n),
            _ => abs.clone(),
        }
    });
    (abs, real)
}

/// The fingerprint of the file as it is, None when there is none. Read again when it is replaced meanwhile.
fn now(path: &Path) -> std::io::Result<Option<String>> {
    let state = || std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()));
    loop {
        let before = state();
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let print = fingerprint(&bytes);
        if state() == before {
            return Ok(Some(print));
        }
    }
}

impl DiskFiles {
    /// This session's content of `path` is `bytes` now: it opened or saved them.
    pub fn had(&mut self, path: &Path, bytes: &[u8]) {
        self.set(path, fingerprint(bytes));
    }

    /// As `had`, by a fingerprint kept from an earlier run; "" for content that isn't known, so that
    /// whatever is there counts as changed.
    pub fn set(&mut self, path: &Path, was: String) {
        let (path, real) = places(path);
        self.0.retain(|e| e.path != path && e.real != real);
        self.0.push(Entry { path, real, was });
    }

    /// The fingerprint of what this session has of `path`, if it opened or saved it.
    pub fn known(&self, path: &Path) -> Option<&str> {
        let (path, real) = places(path);
        let e = self.0.iter().find(|e| e.path == path).or_else(|| self.0.iter().find(|e| e.real == real))?;
        Some(&e.was)
    }

    /// The document was moved from `from` to `to`.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        if let Some(was) = self.known(from).map(String::from) {
            self.set(to, was);
        }
    }

    /// The fingerprint of `path` when it is not what this session has of it.
    pub fn changed(&self, path: &Path) -> Option<String> {
        let was = self.known(path)?;
        now(path).ok().flatten().filter(|n| n != was)
    }

    /// Write `bytes` to `path`, all of them or none, unless that would replace what `over` doesn't allow.
    pub fn save(&mut self, path: &Path, bytes: &[u8], over: &Replace) -> Result<(), SaveError> {
        let new = fingerprint(bytes);
        // (a remote document's working copy has a check of its own, see `remote::Seen`)
        let unchecked = *over == Replace::Anything || (*over != Replace::KnownAnywhere && crate::remote::link_for(path).is_some());
        let was = if unchecked { None } else { self.known(path).map(String::from) };
        let mut theirs = None;
        let res = crate::session::write_atomic_if(path, bytes, |real| {
            let Some(was) = &was else { return Ok(()) };
            theirs = now(real)?.filter(|n| n != was && *n != new && *over != Replace::This(n.clone()));
            if theirs.is_some() { Err(std::io::Error::other("the file changed")) } else { Ok(()) }
        });
        match (theirs, res) {
            (Some(t), _) => Err(SaveError::Changed(t)),
            (None, Err(e)) => Err(SaveError::Io(e)),
            (None, Ok(())) => {
                self.set(path, new);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rcad-disk-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn changed(r: Result<(), SaveError>) -> String {
        match r {
            Err(SaveError::Changed(t)) => t,
            r => panic!("expected a refusal, got {r:?}"),
        }
    }

    #[test]
    fn a_save_never_replaces_what_someone_else_wrote() {
        let dir = scratch("two");
        let p = dir.join("part.json");
        let (mut a, mut b) = (DiskFiles::default(), DiskFiles::default());
        a.save(&p, b"{\"v\": 1}", &Replace::Known).unwrap();
        b.had(&p, &std::fs::read(&p).unwrap());
        // its own saves, one after the other
        a.save(&p, b"{\"v\": 2}", &Replace::Known).unwrap();
        a.save(&p, b"{\"v\": 3}", &Replace::Known).unwrap();
        // the other session's copy is from before them
        let theirs = changed(b.save(&p, b"{\"v\": 9}", &Replace::Known));
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"v\": 3}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
        // asked about that version, which is then replaced by yet another: asked again
        a.save(&p, b"{\"v\": 4}", &Replace::Known).unwrap();
        let theirs = {
            let newer = changed(b.save(&p, b"{\"v\": 9}", &Replace::This(theirs.clone())));
            assert_ne!(newer, theirs);
            newer
        };
        b.save(&p, b"{\"v\": 9}", &Replace::This(theirs)).unwrap();
        // now it is the first one that is behind
        changed(a.save(&p, b"{\"v\": 5}", &Replace::Known));
        a.save(&p, b"{\"v\": 5}", &Replace::Anything).unwrap();
        a.save(&p, b"{\"v\": 6}", &Replace::Known).unwrap();
        // an old version put back is someone's change too
        std::fs::write(&p, b"{\"v\": 5}").unwrap();
        changed(a.save(&p, b"{\"v\": 7}", &Replace::Known));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_loses_nothing_is_not_a_change() {
        let dir = scratch("same");
        let p = dir.join("part.json");
        let mut a = DiskFiles::default();
        // a file this session never opened (an export's place, a script run again)
        std::fs::write(&p, b"{\"old\": 1}").unwrap();
        a.save(&p, b"{\n  \"v\": \"a b\"\n}", &Replace::Known).unwrap();
        // touched
        std::fs::File::options().append(true).open(&p).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)).unwrap();
        assert!(a.changed(&p).is_none());
        // line ends as git writes them on Windows
        std::fs::write(&p, b"{\r\n  \"v\": \"a b\"\r\n}").unwrap();
        assert!(a.changed(&p).is_none());
        a.save(&p, b"{\"v\": 2}", &Replace::Known).unwrap();
        // the same change made elsewhere
        std::fs::write(&p, b"{\"v\": 3}").unwrap();
        a.save(&p, b"{\"v\":3}", &Replace::Known).unwrap();
        // gone
        std::fs::remove_file(&p).unwrap();
        a.save(&p, b"{\"v\": 4}", &Replace::Known).unwrap();
        // but white space inside a text is content
        std::fs::write(&p, b"{\"v\": \"a \\\" b\"}").unwrap();
        a.had(&p, b"{\"v\": \"a \\\"  b\"}");
        assert!(a.changed(&p).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_known_by_every_path_to_it() {
        let dir = scratch("links");
        let (p, q, l) = (dir.join("a.json"), dir.join("b.json"), dir.join("link.json"));
        std::fs::write(&p, b"1").unwrap();
        std::fs::write(&q, b"2").unwrap();
        std::os::unix::fs::symlink(&p, &l).unwrap();
        let mut s = DiskFiles::default();
        s.had(&l, b"1");
        std::fs::write(&p, b"3").unwrap();
        changed(s.save(&dir.join(".").join("a.json"), b"4", &Replace::Known));
        // the link leads to another file now
        s.had(&l, b"3");
        std::fs::remove_file(&l).unwrap();
        std::os::unix::fs::symlink(&q, &l).unwrap();
        changed(s.save(&l, b"4", &Replace::Known));
        s.moved(&l, &dir.join("c.json"));
        assert_eq!(s.known(&dir.join("c.json")), Some(fingerprint(b"3").as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
