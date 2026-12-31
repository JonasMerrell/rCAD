//! `rcad serve`: the rCAD project server. It keeps the projects of one computer (netdash's
//! `~/rCAD Projects`) and lets rCAD on other computers on the network list, open, save and make
//! them, with the same pairing token as netdash's receiver (`capture/receiver`), so a computer
//! paired with one is paired with the other.
//!
//! The document routes are the ones the receiver already serves for the editor (`src/remote.rs`),
//! with the same document ids (`<root index>-<base64url path>`), so working copies and the phone
//! app see the same documents:
//!
//!     GET  /api/ping                          {"ok", "server": "rcad", "version", "host", "files", "projects"}
//!     GET  /api/projects                      {"roots", "documents": [...], "projects": [...]}
//!     POST /api/projects                      {"name", "git"?, "folder"?}: a new project with an empty document: {"id", "project"}
//!     POST /api/project/<pid>/documents       {"name"}: a new empty document in that project: {"id"}
//!     GET  /api/project/<pid>/file/<path>     one of the project's other files (listed in its "files")
//!     POST /api/project/<pid>/move            {"folder"}: move the project into a folder ("" for the top): {"project_id", "documents"}
//!     POST /api/folders                       {"name", "folder"?}: a new folder for projects: {"id", "path"}
//!     POST /api/folder/<fid>/rename           {"name"}; /move {"folder"}; /remove (only an empty one):
//!                                             {"id", "path", "documents"} (old id -> new id)
//!     GET  /api/doc/<id>/content              the document, with its sha256 as ETag (If-None-Match: 304)
//!     PUT  /api/doc/<id>/content              If-Match "<etag>" (412 when it changed here since), If-Match: *,
//!                                             or ?copy=<name> for a new document beside it
//!     GET  /api/doc/<id>/files                its chats and its folder's cache entries (`cache_sync`)
//!     GET  /api/doc/<id>/files/<dir>/<file>   one of those; PUT a chat (If-Match, or If-None-Match: * for a new one)
//!     GET  /api/doc/<id>/files/.rcad-cache/[<kind>/]<key>.<ext>
//!                                             a cache entry; PUT a new one (If-None-Match: *; checked, never replaced)
//!     GET  /api/machines                      the CNC machines kept here for every computer (`machine_file` sync):
//!                                             {"machines": [{"id", "name", "revision", "etag", "size", "modified"}]}
//!     GET  /api/machines/<id>                 one, as a .rcadmachine file with its sha256 as ETag
//!     PUT  /api/machines/<id>                 keep one: If-Match "<etag>" of the copy it replaces (412 when it changed
//!                                             since) or If-None-Match: * for a new one; checked (a machine file of that
//!                                             id, every mesh matching its hash). Kept in <first projects folder>/.rcad-machines
//!
//! Projects can be kept in folders (`CNC/Spindle mount/Spindle mount.json`). A folder that holds a
//! document itself, or is a git repository, is a project, and everything below it belongs to it;
//! any other folder is a folder of projects. Folders are paths below the first projects folder
//! (`"CNC"`, `"CNC/Fixtures"`), made when a project is put in one that isn't there yet. A moved
//! project's old document ids keep working (`.rcad-moves.json` in the projects folder), so copies
//! open elsewhere still save to it.
//!
//! Every route needs `Authorization: Bearer <token>`. A save into a git project is committed and
//! synced in the background (`rcad github sync`), as after a save in the editor.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use base64::Engine;
use serde_json::{Value, json};

use crate::serve_http::{Http, Payload, Request, Response};

/// Folders never searched for documents.
const SKIP_DIRS: [&str; 4] = ["target", "node_modules", "__pycache__", "rcad-scan"];
/// How deep below a projects folder documents are looked for (folders of projects, then the
/// project's own folders).
const MAX_DEPTH: usize = 8;
/// Most other files listed for one project (a repository's renders and scripts).
const MAX_FILES: usize = 2000;
/// Where moved projects' old document paths are remembered, in each projects folder.
const MOVES_FILE: &str = ".rcad-moves.json";
/// Where the machines every computer shares are kept, in the first projects folder (hidden from the projects).
#[cfg(feature = "cam")]
const MACHINES_DIR: &str = ".rcad-machines";
/// Biggest upload: a document carries its imported STEP and mesh files inside it.
const MAX_UPLOAD: usize = 512 << 20;

pub struct Server {
    pub roots: Vec<PathBuf>,
    token: String,
    host: String,
    /// The rcad program, for `rcad github sync` after saves into git projects.
    exe: Option<PathBuf>,
    /// Held while a file is checked and replaced, so two saves can't both pass the etag check.
    write_lock: Mutex<()>,
    /// path -> (mtime, size, sha256 hex)
    hashes: Mutex<HashMap<PathBuf, (SystemTime, u64, String)>>,
    /// (root, old document path) -> its path since its project was moved
    moves: Mutex<HashMap<(usize, String), String>>,
}

// ---------------------------------------------------------------- the command

fn usage() -> &'static str {
    "usage: rcad serve [--bind ADDR] [--port N] [--projects DIR]… [--token-file FILE]\n\n\
     Serve this computer's rCAD projects to rCAD on other computers on the network.\n\
     --bind        address to listen on (default 0.0.0.0)\n\
     --port        port (default 8766)\n\
     --projects    a projects folder (repeat for more; default RCAD_PROJECTS or ~/rCAD Projects)\n\
     --token-file  the pairing token (default ~/.config/rcad-capture/token, the receiver's)\n\
     --no-git-sync don't commit and sync git projects after a save"
}

pub fn main(args: &[String]) -> i32 {
    let mut bind = "0.0.0.0".to_string();
    let mut port: u16 = 8766;
    let mut roots: Vec<PathBuf> = vec![];
    let mut token_file: Option<PathBuf> = None;
    let mut git_sync = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| -> Option<String> {
            let v = it.next().cloned();
            if v.is_none() {
                eprintln!("{name} needs a value\n\n{}", usage());
            }
            v
        };
        match a.as_str() {
            "--bind" => match val("--bind") {
                Some(v) => bind = v,
                None => return 2,
            },
            "--port" => match val("--port").and_then(|v| v.parse().ok()) {
                Some(v) => port = v,
                None => {
                    eprintln!("--port needs a number");
                    return 2;
                }
            },
            "--projects" => match val("--projects") {
                Some(v) => roots.push(expand(&v)),
                None => return 2,
            },
            "--token-file" => match val("--token-file") {
                Some(v) => token_file = Some(expand(&v)),
                None => return 2,
            },
            "--no-git-sync" => git_sync = false,
            "-h" | "--help" => {
                println!("{}", usage());
                return 0;
            }
            other => {
                eprintln!("unknown option {other}\n\n{}", usage());
                return 2;
            }
        }
    }
    if roots.is_empty() {
        roots = default_roots();
    }
    let token_file = token_file.unwrap_or_else(default_token_file);
    let token = match load_token(&token_file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let exe = git_sync.then(|| std::env::current_exe().ok()).flatten();
    let server = Arc::new(Server::new(roots, token, exe));
    let addr = format!("{bind}:{port}");
    let http = match Http::bind(&addr) {
        Ok(h) => Arc::new(h),
        Err(e) => {
            eprintln!("can't listen on {addr}: {e}");
            return 1;
        }
    };
    eprintln!("rcad serve: {} on http://{addr}, projects in {}", server.host, server.roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", "));
    run(server, http);
    0
}

/// Serve requests from `http` until it is stopped.
pub fn run(server: Arc<Server>, http: Arc<Http>) {
    let s = server.clone();
    http.run(Arc::new(move |rq| respond(server.handle(rq))), Arc::new(move |rq| s.authed(rq)));
}

fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home().join(rest.trim_start_matches('/')),
        _ => PathBuf::from(p),
    }
}

/// The receiver's project folders, in its order (`rcad_projects.default_roots`), so document ids
/// (which start with the folder's index) are the same in both.
pub fn default_roots() -> Vec<PathBuf> {
    let h = home();
    let (docs, plain) = (h.join("Documents").join("rCAD Projects"), h.join("rCAD Projects"));
    let first = if h.join("Documents").is_dir() { docs.clone() } else { plain.clone() };
    let mut out: Vec<PathBuf> = std::env::var_os("RCAD_PROJECTS").filter(|v| !v.is_empty()).map(PathBuf::from).into_iter().collect();
    for d in [first, docs, plain] {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

fn default_token_file() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".config"));
    base.join("rcad-capture").join("token")
}

/// The token in `file`, made (readable only by this user) when there is none yet.
fn load_token(file: &Path) -> Result<String, String> {
    if let Ok(t) = std::fs::read_to_string(file) {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    use ring::rand::SecureRandom;
    let mut b = [0u8; 24];
    ring::rand::SystemRandom::new().fill(&mut b).map_err(|_| "no random numbers for a token")?;
    let tok = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("can't make {}: {e}", d.display()))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(file).map_err(|e| format!("can't write the token to {}: {e}", file.display()))?;
    writeln!(f, "{tok}").map_err(|e| e.to_string())?;
    Ok(tok)
}

fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty()))
        .or_else(|| std::process::Command::new("hostname").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|h| !h.is_empty()))
        .unwrap_or_else(|| "rcad-server".into())
}

// ---------------------------------------------------------------- ids and files

/// `<root index>-<base64url of the path below that root>`, as the receiver makes them.
pub fn make_id(root: usize, rel: &str) -> String {
    format!("{root}-{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rel.as_bytes()))
}

/// The root index and relative path in an id (not checked against the disk).
fn split_id(id: &str) -> Option<(usize, String)> {
    let (i, enc) = id.split_once('-')?;
    if i.is_empty() || !i.bytes().all(|b| b.is_ascii_digit()) || enc.is_empty() || !enc.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(enc.trim_end_matches('=')).ok()?;
    Some((i.parse().ok()?, String::from_utf8(raw).ok()?))
}

/// The path below `root` with forward slashes.
fn rel_of(root: &Path, p: &Path) -> Option<String> {
    let r = p.strip_prefix(root).ok()?;
    Some(r.iter().map(|c| c.to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
}

/// Whether the file looks like an rCAD document (its start names the format).
pub fn is_doc(p: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let mut head = vec![0u8; 4096];
    let n = f.read(&mut head).unwrap_or(0);
    let head = &head[..n];
    let start = head.iter().position(|b| !b.is_ascii_whitespace());
    start.is_some_and(|s| head[s] == b'{') && head.windows(14).any(|w| w == b"\"cad-rust-app/")
}

/// Whether a folder is a project: it holds a document itself, or is a git repository. Everything
/// below a project belongs to it; any other folder in a projects folder is a folder of projects.
fn is_project_dir(d: &Path) -> bool {
    if d.join(".git").exists() {
        return true;
    }
    let Ok(rd) = std::fs::read_dir(d) else { return false };
    rd.filter_map(|e| e.ok()).any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        !n.starts_with('.') && n.ends_with(".json") && e.file_type().is_ok_and(|t| t.is_file()) && is_doc(&e.path())
    })
}

/// A folder or project name a client typed, cleaned; an error for one the lists leave out.
fn listed_name(typed: &str) -> Result<String, String> {
    let name = crate::project::clean_name(typed);
    if SKIP_DIRS.contains(&name.as_str()) {
        return Err(format!("folders named {name} are left out of the project list: pick another name"));
    }
    Ok(name)
}

/// A folder path a client typed (names joined by '/', each cleaned as a file name); "" is the
/// projects folder itself.
fn clean_folder(typed: &str) -> Result<String, String> {
    let mut out = vec![];
    for part in typed.split(['/', '\\']).map(str::trim).filter(|p| !p.is_empty()) {
        if part.starts_with('.') {
            return Err(format!("a folder name can't start with a dot ({part})"));
        }
        out.push(listed_name(part)?);
    }
    Ok(out.join("/"))
}

/// Why the bytes aren't a document, or None.
fn check_doc(bytes: &[u8]) -> Option<String> {
    let Some(s) = bytes.iter().position(|b| !b.is_ascii_whitespace()) else { return Some("that is empty, not an rCAD document".into()) };
    if bytes[s] != b'{' || !bytes[..bytes.len().min(4096)].windows(14).any(|w| w == b"\"cad-rust-app/") {
        return Some("that isn't an rCAD document".into());
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(_)) => None,
        Ok(_) => Some("that isn't an rCAD document".into()),
        Err(e) => Some(format!("the document isn't valid JSON: {e}")),
    }
}

/// Why the bytes aren't a chat file of the document named `doc_name`, or None.
fn check_chat(bytes: &[u8], doc_name: &str) -> Option<String> {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(m)) => (m.contains_key("lines") && m.get("document").and_then(|d| d.as_str()) != Some(doc_name)).then(|| "that chat belongs to another document".into()),
        Ok(_) => Some("a chat file isn't an object".into()),
        Err(_) => Some("a chat file isn't valid JSON".into()),
    }
}

/// Whether `name` may be a file in the side folder `dir` (the receiver's SIDE_DIRS).
fn side_name_ok(dir: &str, name: &str) -> bool {
    match dir {
        ".rcad-chats" => {
            let stem = name.strip_suffix(".json").map(|s| s.strip_suffix(".context").unwrap_or(s));
            stem.is_some_and(|s| (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        }
        _ => false,
    }
}

/// The ids of the document's chats: files in `.rcad-chats` beside it naming it as their document
/// (read as leniently as the receiver does).
fn chat_ids(doc: &Path) -> Vec<String> {
    let name = doc.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Ok(rd) = std::fs::read_dir(doc.parent().unwrap_or(Path::new(".")).join(crate::claude_chats::DIR)) else { return vec![] };
    rd.filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".json") && !n.ends_with(".context.json") && !n.starts_with('.')))
        .filter_map(|p| serde_json::from_slice::<Value>(&std::fs::read(p).ok()?).ok())
        .filter(|v| v.get("document").and_then(|d| d.as_str()) == Some(name.as_str()))
        .filter_map(|v| v.get("id").and_then(|i| i.as_str()).map(String::from))
        .collect()
}

/// "owner/name" of a GitHub remote URL (https or ssh).
fn short_repo(url: &str) -> Option<String> {
    let u = url.trim();
    let rest = ["https://github.com/", "http://github.com/", "git@github.com:", "ssh://git@github.com/"]
        .iter()
        .find_map(|p| u.strip_prefix(p))
        .or_else(|| u.strip_prefix("https://").and_then(|r| r.split_once('@')).and_then(|(_, r)| r.strip_prefix("github.com/")))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, name) = rest.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/')).then(|| format!("{owner}/{name}"))
}

fn mtime_secs(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// Write `bytes` to `target` through a temporary file beside it, keeping the old file's permissions.
fn replace_file(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    // (not named after the file, whose name may be as long as a name can be)
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let tmp = dir.join(format!(".rcad-upload-{}-{}.part", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        if let Ok(m) = std::fs::metadata(target) {
            let _ = std::fs::set_permissions(&tmp, m.permissions());
        }
        std::fs::rename(&tmp, target)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

// ---------------------------------------------------------------- responses

type Res = (u16, Body);

enum Body {
    Json(Value),
    /// A file sent with its etag.
    File(PathBuf, String),
    /// 304 for this etag.
    NotModified(String, u64),
}

fn err(code: u16, msg: impl Into<String>) -> Res {
    (code, Body::Json(json!({"error": msg.into()})))
}

fn ok(v: Value) -> Res {
    (200, Body::Json(v))
}

/// Compare a token without stopping at the first difference.
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// An etag header's value without quotes or weak mark; "*" stays.
fn bare_tag(v: &str) -> String {
    let v = v.trim();
    v.strip_prefix("W/").unwrap_or(v).trim_matches('"').to_string()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query(url: &str) -> HashMap<String, String> {
    url.split_once('?')
        .map(|(_, q)| q.split('&').filter(|kv| !kv.is_empty()).map(|kv| kv.split_once('=').unwrap_or((kv, ""))).map(|(k, v)| (percent_decode(k), percent_decode(v))).collect())
        .unwrap_or_default()
}

/// Where a document that isn't at `doc` any more is now, when its project was moved here.
pub fn moved_to(doc: &Path) -> Option<PathBuf> {
    for root in doc.ancestors().skip(1) {
        let Some(moves) = std::fs::read(root.join(MOVES_FILE)).ok().and_then(|b| serde_json::from_slice::<HashMap<String, String>>(&b).ok()) else { continue };
        let mut rel = rel_of(root, doc)?;
        // (as Server::resolve; a path never leads out of the folder)
        for _ in 0..16 {
            rel = moves.get(&rel)?.clone();
            let p = std::fs::canonicalize(root.join(&rel)).ok().filter(|p| p.is_file() && std::fs::canonicalize(root).is_ok_and(|r| p.starts_with(r)));
            if p.is_some() {
                return p;
            }
        }
    }
    None
}

// ---------------------------------------------------------------- the server

impl Server {
    pub fn new(roots: Vec<PathBuf>, token: String, exe: Option<PathBuf>) -> Server {
        let mut moves = HashMap::new();
        for (i, root) in roots.iter().enumerate() {
            let saved: HashMap<String, String> = std::fs::read(root.join(MOVES_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            moves.extend(saved.into_iter().map(|(old, new)| ((i, old), new)));
        }
        Server { roots, token, host: host_name(), exe, write_lock: Mutex::new(()), hashes: Mutex::new(HashMap::new()), moves: Mutex::new(moves) }
    }

    fn authed(&self, rq: &Request) -> bool {
        rq.header("Authorization").and_then(|a| a.strip_prefix("Bearer ")).is_some_and(|t| same_secret(t.trim(), &self.token))
    }

    fn handle(&self, rq: &mut Request) -> Res {
        if !self.authed(rq) {
            return err(401, "bad or missing token");
        }
        let url = rq.url.clone();
        let path = url.split('?').next().unwrap_or("");
        let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(percent_decode).collect();
        let p: Vec<&str> = parts.iter().map(|s| s.as_str()).collect();
        let q = query(&url);
        match rq.method.as_str() {
            "GET" => self.get(rq, &p, &q),
            "POST" => {
                let body = rq.body(1 << 20).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(json!({}));
                self.post(&p, &body)
            }
            "PUT" => self.put(rq, &p, &q),
            _ => err(405, "method not allowed"),
        }
    }

    fn get(&self, rq: &Request, p: &[&str], _q: &HashMap<String, String>) -> Res {
        match p {
            ["api", "ping"] => ok(json!({
                "ok": true, "server": "rcad", "version": env!("CARGO_PKG_VERSION"), "host": self.host,
                "roots": self.roots, "files": true, "projects": true, "machines": cfg!(feature = "cam"),
            })),
            ["api", "projects"] => ok(self.list()),
            #[cfg(feature = "cam")]
            ["api", "machines"] => ok(self.machines()),
            #[cfg(feature = "cam")]
            ["api", "machines", id] => match self.machine_file(id).filter(|f| f.is_file()) {
                Some(f) => self.send_tagged(rq, f),
                None => err(404, "no such machine"),
            },
            ["api", "doc", id, "content"] => match self.resolve(id) {
                Some(path) => self.send_tagged(rq, path),
                None => err(404, "no such document"),
            },
            ["api", "doc", id, "files"] => self.side_files(id),
            ["api", "project", pid, "file", rest @ ..] if !rest.is_empty() => match self.project_file(pid, &rest.join("/")) {
                Some(f) => self.send_tagged(rq, f),
                None => err(404, "no such file"),
            },
            ["api", "doc", id, "files", rest @ ..] if rest.first() == Some(&crate::cache_sync::DIR) => {
                let rel = rest.join("/");
                match self.resolve(id).and_then(|d| crate::cache_sync::file_in(d.parent()?, &rel)) {
                    Some(f) if f.is_file() => {
                        // the entries used go last when the folder is trimmed
                        crate::cache_sync::touch(&f);
                        let tag = rest.last().unwrap_or(&"").to_string();
                        (200, Body::File(f, tag))
                    }
                    _ => err(404, "no such file"),
                }
            }
            ["api", "doc", id, "files", dir, name] => match self.resolve(id).and_then(|d| self.side_file(&d, dir, name)) {
                Some(f) if f.is_file() => self.send_tagged(rq, f),
                _ => err(404, "no such file"),
            },
            _ => err(404, "not found"),
        }
    }

    fn post(&self, p: &[&str], body: &Value) -> Res {
        let text = |k: &str| body.get(k).and_then(|n| n.as_str()).unwrap_or("");
        match p {
            ["api", "projects"] => self.new_project(text("name"), body.get("git").and_then(|g| g.as_bool()).unwrap_or(true), text("folder")),
            ["api", "project", pid, "documents"] => self.new_document(pid, text("name")),
            ["api", "project", pid, "move"] => self.move_project(pid, text("folder")),
            ["api", "folders"] => self.new_folder(text("name"), text("folder")),
            ["api", "folder", fid, action @ ("rename" | "move" | "remove")] => self.folder_action(fid, action, body),
            _ => err(404, "not found"),
        }
    }

    fn put(&self, rq: &mut Request, p: &[&str], q: &HashMap<String, String>) -> Res {
        #[cfg(feature = "cam")]
        if let ["api", "machines", id] = p {
            return self.put_machine(rq, id);
        }
        if let ["api", "doc", id, "files", rest @ ..] = p {
            if rest.first() == Some(&crate::cache_sync::DIR) {
                return self.put_cache(rq, id, &rest.join("/"));
            }
        }
        let (id, side) = match p {
            ["api", "doc", id, "content"] => (*id, None),
            ["api", "doc", id, "files", dir, name] => (*id, Some((*dir, *name))),
            _ => return err(404, "not found"),
        };
        let n = rq.body_length().unwrap_or(0);
        if n == 0 || n > MAX_UPLOAD {
            return err(if n > 0 { 413 } else { 411 }, "bad size");
        }
        let copy = q.get("copy").cloned();
        let want = if rq.header("If-None-Match").map(|v| v.trim()) == Some("*") { Some(String::new()) } else { rq.header("If-Match").map(bare_tag) };
        if want.is_none() && copy.is_none() {
            return err(428, "say which copy this replaces (If-Match) or that it is new (If-None-Match: *)");
        }
        let Some(doc) = self.resolve(id) else { return err(404, "no such document") };
        let target = match side {
            None => doc.clone(),
            Some((dir, name)) => match self.side_file(&doc, dir, name) {
                Some(f) => f,
                None => return err(400, "that file can't be written"),
            },
        };
        let bytes = match rq.body(MAX_UPLOAD) {
            Ok(b) if b.len() == n => b,
            Ok(b) => return err(400, format!("short body {}/{n}", b.len())),
            Err(e) => return err(400, e),
        };
        let who = rq.header("X-Rcad-Client").unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || " ._-".contains(*c)).take(40).collect::<String>();
        if let Some(name) = copy {
            if side.is_some() {
                return err(400, "only a document can be saved as a copy");
            }
            return self.save_copy(id, &doc, &name, &bytes);
        }
        let checked = match side {
            None => check_doc(&bytes),
            Some((_, _)) => check_chat(&bytes, &doc.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        };
        if let Some(e) = checked {
            return err(400, e);
        }
        if side.is_some() {
            self.ensure_chats_ignored(&doc);
        }
        let want = want.unwrap_or_default();
        let (tag, meta) = {
            let _g = self.write_lock.lock().unwrap();
            let now = self.etag(&target);
            let stale = match want.as_str() {
                "" => now.is_some(),
                "*" => now.is_none(),
                w => now.as_deref() != Some(w),
            };
            if stale {
                let modified = std::fs::metadata(&target).ok().map(|m| mtime_secs(&m));
                return (
                    412,
                    Body::Json(
                        json!({"error": if now.is_some() { "the copy here changed since you opened it" } else { "the file is gone here" }, "etag": now, "modified": modified}),
                    ),
                );
            }
            if let Err(e) = replace_file(&target, &bytes) {
                return err(507, format!("can't write it: {e}"));
            }
            let meta = std::fs::metadata(&target).ok();
            (self.etag(&target), meta)
        };
        let mut git = false;
        if side.is_none() && self.git_root(&doc).is_some() {
            if let Some(exe) = self.exe.clone() {
                let who = if who.trim().is_empty() { "another computer".to_string() } else { who.trim().to_string() };
                let doc = doc.clone();
                std::thread::spawn(move || {
                    let out = std::process::Command::new(exe).args(["github", "sync", "--doc"]).arg(&doc).args(["--message", &format!("Saved from rCAD on {who}")]).output();
                    if let Ok(o) = out.as_ref().map_err(|_| ()).and_then(|o| if o.status.success() { Err(()) } else { Ok(o) }) {
                        log::warn!("sync after saving {} failed: {}", doc.display(), String::from_utf8_lossy(&o.stdout));
                    }
                });
                git = true;
            }
        }
        ok(json!({"ok": true, "etag": tag, "modified": meta.as_ref().map(mtime_secs), "size": meta.map(|m| m.len()), "git": git}))
    }

    // ---------------------------------------------------------------- documents

    /// The document an id names, or None (ids never reach outside the project folders).
    /// A document id of a project that was moved names it where it is now.
    pub fn resolve(&self, id: &str) -> Option<PathBuf> {
        let (i, mut rel) = split_id(id)?;
        let root = std::fs::canonicalize(self.roots.get(i)?).ok()?;
        let found = |rel: &str| {
            let p = std::fs::canonicalize(root.join(rel)).ok()?;
            (p.starts_with(&root) && p != root && p.extension().is_some_and(|e| e == "json") && p.is_file()).then_some(p)
        };
        for _ in 0..16 {
            if let Some(p) = found(&rel) {
                return Some(p);
            }
            rel = self.moves.lock().unwrap().get(&(i, rel))?.clone();
        }
        None
    }

    /// The project folder a project id names (see `is_project_dir`), not inside another project.
    fn resolve_project(&self, pid: &str) -> Option<(usize, PathBuf)> {
        let (i, rel) = split_id(pid)?;
        let root = std::fs::canonicalize(self.roots.get(i)?).ok()?;
        let p = std::fs::canonicalize(root.join(&rel)).ok()?;
        let inside = p.strip_prefix(&root).ok()?;
        if inside.as_os_str().is_empty() || inside.iter().any(|c| c.to_string_lossy().starts_with('.')) || !p.is_dir() || !is_project_dir(&p) {
            return None;
        }
        (!p.ancestors().skip(1).take_while(|a| *a != root).any(is_project_dir)).then_some((i, p))
    }

    /// A file in a project (not hidden, nor in a hidden or skipped folder), by its path in it.
    fn project_file(&self, pid: &str, rel: &str) -> Option<PathBuf> {
        let (_, dir) = self.resolve_project(pid)?;
        if rel.split('/').any(|c| c.is_empty() || c.starts_with('.') || SKIP_DIRS.contains(&c)) {
            return None;
        }
        let p = std::fs::canonicalize(dir.join(rel)).ok()?;
        (p.starts_with(&dir) && p.is_file()).then_some(p)
    }

    /// A project's files other than its documents: (path in it, size, modified).
    fn other_files(dir: &Path) -> Vec<Value> {
        fn walk(dir: &Path, top: &Path, depth: usize, out: &mut Vec<Value>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                if out.len() >= MAX_FILES {
                    return;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if name.starts_with('.') {
                    continue;
                }
                if ft.is_dir() {
                    if depth < MAX_DEPTH && !SKIP_DIRS.contains(&name.as_str()) {
                        walk(&e.path(), top, depth + 1, out);
                    }
                } else if ft.is_file() && !(name.ends_with(".json") && is_doc(&e.path())) {
                    let m = e.metadata().ok();
                    out.push(json!({"path": rel_of(top, &e.path()), "size": m.as_ref().map_or(0, |m| m.len()), "modified": m.as_ref().map_or(0, mtime_secs)}));
                }
            }
        }
        let mut out = vec![];
        walk(dir, dir, 0, &mut out);
        out
    }

    /// The folders of projects and the projects in the projects folders: (root, path below it).
    fn tree(&self) -> (Vec<(usize, String)>, Vec<(usize, String)>) {
        fn walk(root: &Path, dir: &Path, depth: usize, folders: &mut Vec<String>, projects: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            let mut dirs: Vec<_> = rd.filter_map(|e| e.ok()).filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).collect();
            dirs.sort_by_key(|e| e.file_name());
            for e in dirs {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                let Some(rel) = rel_of(root, &e.path()) else { continue };
                if is_project_dir(&e.path()) {
                    projects.push(rel);
                } else {
                    folders.push(rel);
                    if depth + 1 < MAX_DEPTH {
                        walk(root, &e.path(), depth + 1, folders, projects);
                    }
                }
            }
        }
        let (mut folders, mut projects) = (vec![], vec![]);
        for (i, root) in self.roots.iter().enumerate() {
            let (mut f, mut p) = (vec![], vec![]);
            walk(root, root, 0, &mut f, &mut p);
            folders.extend(f.into_iter().map(|r| (i, r)));
            projects.extend(p.into_iter().map(|r| (i, r)));
        }
        (folders, projects)
    }

    /// The folder (a path below the first projects folder, "" for that folder itself) to make a
    /// project or folder in, made when it isn't there yet; never inside a project.
    fn folder_dir(&self, typed: &str) -> Result<PathBuf, Res> {
        let rel = clean_folder(typed).map_err(|e| err(400, e))?;
        let Some(root) = self.roots.first() else { return Err(err(500, "no projects folder")) };
        let root = std::fs::canonicalize(root).map_err(|e| err(500, format!("can't open {}: {e}", root.display())))?;
        let mut dir = root.clone();
        for part in rel.split('/').filter(|p| !p.is_empty()) {
            dir.push(part);
            if dir.is_file() || (dir.is_dir() && is_project_dir(&dir)) {
                return Err(err(409, format!("{} is a project, not a folder of projects", rel_of(&root, &dir).unwrap_or_default())));
            }
        }
        std::fs::create_dir_all(&dir).map_err(|e| err(500, format!("can't make {}: {e}", dir.display())))?;
        let dir = std::fs::canonicalize(&dir).map_err(|e| err(500, e.to_string()))?;
        if !dir.starts_with(&root) {
            return Err(err(400, "that folder is outside the projects folder"));
        }
        Ok(dir)
    }

    /// Every document: (root index, path below it, full path).
    fn scan(&self) -> Vec<(usize, String, PathBuf)> {
        fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if name.starts_with('.') {
                    continue;
                }
                if ft.is_dir() {
                    if depth < MAX_DEPTH && !SKIP_DIRS.contains(&name.as_str()) {
                        walk(&e.path(), depth + 1, out);
                    }
                } else if name.ends_with(".json") && is_doc(&e.path()) {
                    out.push(e.path());
                }
            }
        }
        let mut out = vec![];
        for (i, root) in self.roots.iter().enumerate() {
            let mut found = vec![];
            walk(root, 0, &mut found);
            out.extend(found.into_iter().filter_map(|p| Some((i, rel_of(root, &p)?, p))));
        }
        out
    }

    fn git_root(&self, doc: &Path) -> Option<PathBuf> {
        let roots: Vec<PathBuf> = self.roots.iter().filter_map(|r| std::fs::canonicalize(r).ok()).collect();
        let mut d = std::fs::canonicalize(doc.parent()?).ok()?;
        loop {
            if !roots.iter().any(|r| d.starts_with(r)) {
                return None;
            }
            if d.join(".git").exists() {
                return Some(d);
            }
            if roots.contains(&d) || !d.pop() {
                return None;
            }
        }
    }

    fn repo_of(git_root: &Path) -> Option<String> {
        let cfg = std::fs::read_to_string(git_root.join(".git").join("config")).ok()?;
        let mut in_origin = false;
        for line in cfg.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_origin = l == "[remote \"origin\"]";
            } else if in_origin {
                if let Some(v) = l.strip_prefix("url").map(|r| r.trim_start()).and_then(|r| r.strip_prefix('=')) {
                    return short_repo(v);
                }
            }
        }
        None
    }

    /// A document's summary; `project` is the path of the project holding it ("" for a loose one).
    fn summary(&self, i: usize, rel: &str, path: &Path, project: &str) -> Option<Value> {
        let m = std::fs::metadata(path).ok()?;
        let git = self.git_root(path);
        let (folder, name) = match project.rsplit_once('/') {
            Some((f, n)) => (f, n),
            None if project.is_empty() => ("", rel.trim_end_matches(".json")),
            None => ("", project),
        };
        Some(json!({
            "id": make_id(i, rel),
            "name": path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            "project": name,
            "folder": folder,
            "path": path,
            "modified": mtime_secs(&m),
            "size": m.len(),
            "git": git.is_some(),
            "remote": git.as_deref().and_then(Server::repo_of),
            "chats": chat_ids(path).len(),
            "busy": false,
        }))
    }

    /// The documents (newest first, as the receiver lists them), the projects holding them and the
    /// folders the projects are kept in.
    pub fn list(&self) -> Value {
        let (folders, projects) = self.tree();
        let project_of = |i: usize, rel: &str| -> String {
            projects.iter().filter(|(r, p)| *r == i && rel.len() > p.len() && rel.starts_with(p.as_str()) && rel.as_bytes()[p.len()] == b'/').map(|(_, p)| p.clone()).max_by_key(|p| p.len()).unwrap_or_default()
        };
        let mut docs: Vec<Value> = self.scan().iter().filter_map(|(i, rel, p)| self.summary(*i, rel, p, &project_of(*i, rel))).collect();
        docs.sort_by_key(|d| std::cmp::Reverse(d["modified"].as_u64().unwrap_or(0)));
        let parent_and_name = |rel: &str| -> (String, String) {
            match rel.rsplit_once('/') {
                Some((f, n)) => (f.to_string(), n.to_string()),
                None => (String::new(), rel.to_string()),
            }
        };
        let mut listed: Vec<Value> = vec![];
        for (i, rel) in &projects {
            let dir = self.roots[*i].join(rel);
            let prefix = format!("{rel}/");
            let own: Vec<&Value> = docs.iter().filter(|d| split_id(d["id"].as_str().unwrap_or("")).is_some_and(|(r, d)| r == *i && d.starts_with(&prefix))).collect();
            let git = dir.join(".git").exists();
            let modified = own.iter().filter_map(|d| d["modified"].as_u64()).max().or_else(|| std::fs::metadata(&dir).ok().map(|m| mtime_secs(&m))).unwrap_or(0);
            let (folder, name) = parent_and_name(rel);
            listed.push(json!({
                "id": make_id(*i, rel),
                "name": name,
                "folder": folder,
                "path": dir,
                "git": git,
                "remote": if git { Server::repo_of(&dir) } else { None },
                "modified": modified,
                "documents": own.iter().map(|d| d["id"].clone()).collect::<Vec<_>>(),
                "files": Server::other_files(&dir),
            }));
        }
        listed.sort_by_key(|p| std::cmp::Reverse(p["modified"].as_u64().unwrap_or(0)));
        let folders: Vec<Value> = folders
            .iter()
            .map(|(i, rel)| {
                let (parent, name) = parent_and_name(rel);
                json!({"id": make_id(*i, rel), "root": i, "path": rel, "name": name, "folder": parent})
            })
            .collect();
        json!({"roots": self.roots, "documents": docs, "projects": listed, "folders": folders})
    }

    fn new_folder(&self, name: &str, folder: &str) -> Res {
        if name.trim().is_empty() {
            return err(400, "give the folder a name");
        }
        let rel = match clean_folder(&format!("{folder}/{name}")) {
            Ok(r) => r,
            Err(e) => return err(400, e),
        };
        let _g = self.write_lock.lock().unwrap();
        if self.roots.first().is_some_and(|r| r.join(&rel).exists()) {
            return err(409, format!("{rel} is already there"));
        }
        match self.folder_dir(&rel) {
            Ok(_) => ok(json!({"id": make_id(0, &rel), "path": rel})),
            Err(e) => e,
        }
    }

    fn new_project(&self, name: &str, git: bool, folder: &str) -> Res {
        if name.trim().is_empty() {
            return err(400, "give the project a name");
        }
        if let Err(e) = listed_name(name) {
            return err(400, e);
        }
        let _g = self.write_lock.lock().unwrap();
        let parent = match self.folder_dir(folder) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let Some(root) = self.roots.first().and_then(|r| std::fs::canonicalize(r).ok()) else { return err(500, "no projects folder") };
        let doc = match crate::project::create(&parent, name) {
            Ok(d) => d,
            Err(e) => return err(500, e),
        };
        if let Err(e) = replace_file(&doc, crate::workspace::Workspace::default().to_json().as_bytes()) {
            return err(500, format!("can't write {}: {e}", doc.display()));
        }
        let mut note = None;
        if git && crate::vcs::version().is_some() {
            if let Err(e) = crate::vcs::init(&doc, &crate::vcs::Identity::guess(None)) {
                note = Some(format!("not tracked with git: {e}"));
            }
        }
        let project = doc.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let rel = rel_of(&root, &doc).unwrap_or_default();
        let project_rel = rel_of(&root, doc.parent().unwrap_or(&root)).unwrap_or_default();
        let folder = project_rel.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
        ok(json!({"id": make_id(0, &rel), "project": project, "project_id": make_id(0, &project_rel), "folder": folder, "note": note}))
    }

    /// Move a project into a folder of its projects folder, remembering where its documents went.
    fn move_project(&self, pid: &str, folder: &str) -> Res {
        let Some((i, from)) = self.resolve_project(pid) else { return err(404, "no such project") };
        if i != 0 {
            return err(400, "only projects in the first projects folder can be moved");
        }
        let _g = self.write_lock.lock().unwrap();
        let parent = match self.folder_dir(folder) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let Some(name) = from.file_name() else { return err(400, "that's the projects folder") };
        if parent.starts_with(&from) {
            return err(400, "a project can't go inside itself");
        }
        let folder = self.roots.first().and_then(|r| rel_of(&std::fs::canonicalize(r).ok()?, &parent)).unwrap_or_default();
        match self.move_dir(&from, &parent.join(name)) {
            Ok((new, moved)) => ok(json!({"project_id": make_id(0, &new), "folder": folder, "documents": moved})),
            Err(e) => e,
        }
    }

    /// A folder of projects by its id: in the first projects folder, not a project nor inside one.
    fn resolve_folder(&self, fid: &str) -> Option<PathBuf> {
        let (i, rel) = split_id(fid)?;
        if i != 0 {
            return None;
        }
        let root = std::fs::canonicalize(self.roots.first()?).ok()?;
        let p = std::fs::canonicalize(root.join(&rel)).ok()?;
        let inside = p.strip_prefix(&root).ok()?;
        if inside.as_os_str().is_empty() || inside.iter().any(|c| c.to_string_lossy().starts_with('.')) || !p.is_dir() {
            return None;
        }
        (!p.ancestors().take_while(|a| *a != root).any(is_project_dir)).then_some(p)
    }

    /// Rename a folder of projects ({"name"}), move it into another ({"folder"}), or remove it
    /// when it is empty.
    fn folder_action(&self, fid: &str, action: &str, body: &Value) -> Res {
        let Some(from) = self.resolve_folder(fid) else { return err(404, "no such folder") };
        let Some(root) = self.roots.first().and_then(|r| std::fs::canonicalize(r).ok()) else { return err(500, "no projects folder") };
        let old = rel_of(&root, &from).unwrap_or_default();
        let text = |k: &str| body.get(k).and_then(|n| n.as_str()).unwrap_or("").to_string();
        let _g = self.write_lock.lock().unwrap();
        let to = match action {
            "rename" => {
                let name = text("name");
                if name.trim().is_empty() || name.trim().starts_with('.') {
                    return err(400, "give the folder a name (not starting with a dot)");
                }
                match listed_name(&name) {
                    Ok(n) => from.with_file_name(n),
                    Err(e) => return err(400, e),
                }
            }
            "move" => {
                // checked before folder_dir makes anything
                let target = match clean_folder(&text("folder")) {
                    Ok(t) => t,
                    Err(e) => return err(400, e),
                };
                if target == old || target.starts_with(&format!("{old}/")) {
                    return err(400, "a folder can't go inside itself");
                }
                let parent = match self.folder_dir(&target) {
                    Ok(p) => p,
                    Err(e) => return e,
                };
                parent.join(from.file_name().unwrap_or_default())
            }
            "remove" => {
                if std::fs::read_dir(&from).map(|mut d| d.next().is_some()).unwrap_or(true) {
                    return err(409, format!("{old} isn't empty: only an empty folder can be removed"));
                }
                return match std::fs::remove_dir(&from) {
                    Ok(()) => ok(json!({"removed": old})),
                    Err(e) => err(500, format!("can't remove {old}: {e}")),
                };
            }
            _ => return err(404, "not found"),
        };
        match self.move_dir(&from, &to) {
            Ok((new, moved)) => ok(json!({"id": make_id(0, &new), "path": new, "documents": moved})),
            Err(e) => e,
        }
    }

    /// Move a project or folder within the first projects folder (the write lock held), and
    /// remember where its documents went so their old ids keep working: (its new path, old id ->
    /// new id of each document).
    fn move_dir(&self, from: &Path, to: &Path) -> Result<(String, serde_json::Map<String, Value>), Res> {
        let Some(root) = self.roots.first().and_then(|r| std::fs::canonicalize(r).ok()) else { return Err(err(500, "no projects folder")) };
        let (old, new) = (rel_of(&root, from).unwrap_or_default(), rel_of(&root, to).unwrap_or_default());
        let mut moved = serde_json::Map::new();
        if to == from {
            return Ok((new, moved));
        }
        if to.exists() {
            return Err(err(409, format!("{new} is already there")));
        }
        let docs: Vec<String> = self.scan().into_iter().filter(|(r, rel, _)| *r == 0 && rel.starts_with(&format!("{old}/"))).map(|(_, rel, _)| rel).collect();
        if let Err(e) = std::fs::rename(from, to) {
            return Err(err(500, format!("can't move {old}: {e}")));
        }
        let mut moves = self.moves.lock().unwrap();
        for rel in &docs {
            let now = format!("{new}{}", &rel[old.len()..]);
            moved.insert(make_id(0, rel), json!(make_id(0, &now)));
            moves.insert((0, rel.clone()), now);
        }
        let saved: HashMap<&str, &str> = moves.iter().filter(|((r, _), _)| *r == 0).map(|((_, a), b)| (a.as_str(), b.as_str())).collect();
        if let Err(e) = replace_file(&root.join(MOVES_FILE), serde_json::to_string_pretty(&saved).unwrap_or_default().as_bytes()) {
            log::warn!("can't remember the move of {old}: {e}");
        }
        drop(moves);
        self.hashes.lock().unwrap().retain(|p, _| !p.starts_with(from));
        Ok((new, moved))
    }

    fn new_document(&self, pid: &str, name: &str) -> Res {
        let Some((i, folder)) = self.resolve_project(pid) else { return err(404, "no such project") };
        if name.trim().is_empty() {
            return err(400, "give the document a name");
        }
        let mut clean = crate::project::clean_name(name);
        if clean.to_lowercase().ends_with(".json") {
            clean.truncate(clean.len() - 5);
        }
        let doc = folder.join(format!("{clean}.json"));
        let _g = self.write_lock.lock().unwrap();
        if doc.exists() {
            return err(409, format!("{clean}.json already exists in {}", folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        if let Err(e) = replace_file(&doc, crate::workspace::Workspace::default().to_json().as_bytes()) {
            return err(500, format!("can't write {}: {e}", doc.display()));
        }
        let root = std::fs::canonicalize(&self.roots[i]).unwrap_or_else(|_| self.roots[i].clone());
        ok(json!({"id": make_id(i, &rel_of(&root, &doc).unwrap_or_default()), "name": clean}))
    }

    fn save_copy(&self, id: &str, doc: &Path, name: &str, bytes: &[u8]) -> Res {
        let mut clean: String = name.trim().chars().filter(|c| c.is_ascii_alphanumeric() || " ()._-".contains(*c)).take(80).collect();
        clean = clean.trim_matches(|c: char| c == ' ' || c == '.').to_string();
        if clean.to_lowercase().ends_with(".json") {
            clean.truncate(clean.len() - 5);
        }
        if clean.is_empty() {
            return err(400, "give the copy a name");
        }
        if let Some(e) = check_doc(bytes) {
            return err(400, e);
        }
        let target = doc.with_file_name(format!("{clean}.json"));
        {
            let _g = self.write_lock.lock().unwrap();
            if target.exists() {
                return err(409, format!("{clean}.json already exists here"));
            }
            if let Err(e) = replace_file(&target, bytes) {
                return err(507, format!("can't write it: {e}"));
            }
        }
        let (i, _) = split_id(id).unwrap_or((0, String::new()));
        let root = std::fs::canonicalize(&self.roots[i]).unwrap_or_else(|_| self.roots[i].clone());
        let rel = rel_of(&root, &target).unwrap_or_default();
        ok(json!({"ok": true, "id": make_id(i, &rel), "etag": self.etag(&target), "name": format!("{clean}.json")}))
    }

    // ---------------------------------------------------------------- side files

    /// One of a document's own chat files (`.rcad-chats/<name>` in its folder), or None: nothing
    /// else is reachable (cache entries go through `cache_sync`).
    fn side_file(&self, doc: &Path, dir: &str, name: &str) -> Option<PathBuf> {
        if !side_name_ok(dir, name) {
            return None;
        }
        let d = doc.parent()?.join(dir);
        if d.is_symlink() || (d.exists() && !d.is_dir()) {
            return None;
        }
        let f = d.join(name);
        (!f.is_symlink()).then_some(f)
    }

    fn side_files(&self, id: &str) -> Res {
        let Some(doc) = self.resolve(id) else { return err(404, "no such document") };
        let chats = chat_ids(&doc);
        let mut out = vec![];
        for dir in [crate::claude_chats::DIR] {
            let Ok(rd) = std::fs::read_dir(doc.parent().unwrap().join(dir)) else { continue };
            let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            for n in names {
                // another document's chat (documents can share a folder)
                if dir == crate::claude_chats::DIR && !chats.iter().any(|c| n.split('.').next() == Some(c.as_str())) {
                    continue;
                }
                let Some(f) = self.side_file(&doc, dir, &n) else { continue };
                let Ok(m) = std::fs::metadata(&f) else { continue };
                if m.is_file() {
                    out.push(json!({"path": format!("{dir}/{n}"), "size": m.len(), "modified": mtime_secs(&m), "etag": self.etag(&f)}));
                }
            }
        }
        // cache entries are named by their content's key: no etag to work out
        let mut cached = crate::cache_sync::entries(&doc.parent().unwrap().join(crate::cache_sync::DIR));
        cached.sort();
        for (rel, _, size, modified) in cached {
            let modified = modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            out.push(json!({"path": rel, "size": size, "modified": modified, "etag": null}));
        }
        ok(json!({"files": out}))
    }

    /// Take a cache entry another computer made (`cache_sync`): only a new one, only a valid one.
    fn put_cache(&self, rq: &mut Request, id: &str, rel: &str) -> Res {
        if !crate::cache_sync::is_entry(rel) {
            return err(400, "that file can't be written");
        }
        if rq.header("If-None-Match").map(|v| v.trim()) != Some("*") {
            return err(428, "cache entries are only ever added (If-None-Match: *)");
        }
        let n = rq.body_length().unwrap_or(0);
        if n == 0 || n as u64 > crate::cache_sync::MAX_ENTRY {
            return err(if n > 0 { 413 } else { 411 }, "bad size");
        }
        let Some(doc) = self.resolve(id) else { return err(404, "no such document") };
        let folder = doc.parent().unwrap().to_path_buf();
        let Some(target) = crate::cache_sync::file_in(&folder, rel) else { return err(400, "that file can't be written") };
        if target.exists() {
            return (412, Body::Json(json!({"error": "that entry is here already"})));
        }
        let bytes = match rq.body(n) {
            Ok(b) if b.len() == n => b,
            Ok(b) => return err(400, format!("short body {}/{n}", b.len())),
            Err(e) => return err(400, e),
        };
        if let Some(e) = crate::cache_sync::check(rel, &bytes) {
            return err(400, e);
        }
        let added = {
            let _g = self.write_lock.lock().unwrap();
            match crate::cache_sync::write(&target, &bytes) {
                Ok(a) => a,
                Err(e) => return err(507, format!("can't write it: {e}")),
            }
        };
        if !added {
            return (412, Body::Json(json!({"error": "that entry is here already"})));
        }
        crate::cache_sync::trim(&folder.join(crate::cache_sync::DIR), crate::cache_sync::FOLDER_LIMIT);
        ok(json!({"ok": true, "size": bytes.len()}))
    }

    /// Chats stay out of version control (as the editor keeps them).
    fn ensure_chats_ignored(&self, doc: &Path) {
        let d = doc.parent().unwrap().join(crate::claude_chats::DIR);
        let _ = std::fs::create_dir_all(&d);
        let gi = d.join(".gitignore");
        if !gi.exists() {
            let _ = std::fs::write(gi, "# rCAD's Claude chats: kept on this computer, not in version control\n*\n");
        }
    }

    // ---------------------------------------------------------------- etags

    /// The sha256 of a file (hex), kept while its mtime and size stay the same; None if it is gone.
    /// Not kept while the file is seconds old: another save of the same size right after it can carry
    /// the same mtime, and would pass for this one.
    pub fn etag(&self, p: &Path) -> Option<String> {
        let m = std::fs::metadata(p).ok()?;
        let key = (m.modified().ok()?, m.len());
        let settled = SystemTime::now().duration_since(key.0).is_ok_and(|d| d.as_secs() >= 2);
        if let Some(hit) = self.hashes.lock().unwrap().get(p) {
            if (hit.0, hit.1) == key {
                return Some(hit.2.clone());
            }
        }
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        let mut f = std::fs::File::open(p).ok()?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            ctx.update(&buf[..n]);
        }
        let hex: String = ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if settled {
            self.hashes.lock().unwrap().insert(p.to_path_buf(), (key.0, key.1, hex.clone()));
        }
        Some(hex)
    }

    /// Where a machine's file is kept (`machine_file` sync): none for an id that can't be one.
    #[cfg(feature = "cam")]
    fn machine_file(&self, id: &str) -> Option<PathBuf> {
        crate::machine_file::valid_id(id).ok()?;
        Some(self.roots.first()?.join(MACHINES_DIR).join(format!("{id}.{}", crate::machine_file::EXT)))
    }

    #[cfg(feature = "cam")]
    fn machines(&self) -> Value {
        let dir = self.roots.first().map(|r| r.join(MACHINES_DIR));
        let mut v: Vec<Value> = dir
            .and_then(|d| std::fs::read_dir(d).ok())
            .map(|r| {
                r.flatten()
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        let id = n.strip_suffix(&format!(".{}", crate::machine_file::EXT))?.to_string();
                        let p = e.path();
                        let meta = std::fs::metadata(&p).ok()?;
                        let (name, revision) = crate::machine_file::peek_package(&std::fs::read(&p).ok()?).unwrap_or_default();
                        Some(json!({"id": id, "name": name, "revision": revision, "etag": self.etag(&p)?, "size": meta.len(), "modified": mtime_secs(&meta)}))
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        json!({"machines": v})
    }

    #[cfg(feature = "cam")]
    fn put_machine(&self, rq: &mut Request, id: &str) -> Res {
        let Some(target) = self.machine_file(id) else { return err(400, "that can't be a machine id") };
        let want = if rq.header("If-None-Match").map(|v| v.trim()) == Some("*") { Some(String::new()) } else { rq.header("If-Match").map(bare_tag) };
        let Some(want) = want else { return err(428, "say which copy this replaces (If-Match) or that it is new (If-None-Match: *)") };
        let n = rq.body_length().unwrap_or(0);
        if n == 0 || n as u64 > crate::machine_file::MAX_PACKAGE {
            return err(if n > 0 { 413 } else { 411 }, "bad size");
        }
        let bytes = match rq.body(crate::machine_file::MAX_PACKAGE as usize) {
            Ok(b) => b,
            Err(e) => return err(400, e),
        };
        if let Err(e) = crate::machine_file::check_package(&bytes, id) {
            return err(422, e);
        }
        let _guard = self.write_lock.lock().unwrap();
        let now = if target.is_file() { self.etag(&target) } else { None };
        let fits = match (want.as_str(), &now) {
            ("", None) | ("*", _) => true,
            ("", Some(_)) => false,
            (t, Some(n)) => t == n,
            (_, None) => false,
        };
        if !fits {
            return (412, Body::Json(json!({"error": "the machine changed here since", "etag": now})));
        }
        let _ = std::fs::create_dir_all(target.parent().unwrap());
        let tmp = target.with_extension(format!("tmp{}", std::process::id()));
        if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &target)) {
            let _ = std::fs::remove_file(&tmp);
            return err(500, format!("can't keep it: {e}"));
        }
        ok(json!({"id": id, "etag": crate::remote::sha256_hex(&bytes)}))
    }

    fn send_tagged(&self, rq: &Request, p: PathBuf) -> Res {
        let Some(tag) = self.etag(&p) else { return err(404, "no such file") };
        let modified = std::fs::metadata(&p).map(|m| mtime_secs(&m)).unwrap_or(0);
        if rq.header("If-None-Match").map(bare_tag).as_deref() == Some(tag.as_str()) {
            return (304, Body::NotModified(tag, modified));
        }
        (200, Body::File(p, tag))
    }
}

fn respond((code, body): Res) -> Response {
    let json = |code: u16, v: Value| Response { code, headers: vec![("Content-Type", "application/json".into())], body: Payload::Bytes(v.to_string().into_bytes()) };
    let tagged = |tag: &str, modified: u64| vec![("ETag", format!("\"{tag}\"")), ("X-Rcad-Modified", modified.to_string())];
    match body {
        Body::Json(v) => json(code, v),
        Body::NotModified(tag, modified) => Response { code: 304, headers: tagged(&tag, modified), body: Payload::None },
        Body::File(p, tag) => match std::fs::File::open(&p) {
            Ok(f) => {
                let modified = f.metadata().map(|m| mtime_secs(&m)).unwrap_or(0);
                let mut headers = tagged(&tag, modified);
                headers.push(("Content-Type", if p.extension().is_some_and(|e| e == "json") { "application/json" } else { "application/octet-stream" }.into()));
                Response { code, headers, body: Payload::File(f) }
            }
            Err(_) => json(404, json!({"error": "no such file"})),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{Client, SaveError, Server as Paired};

    struct Running {
        dir: PathBuf,
        url: String,
        http: Arc<Http>,
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.http.stop();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn start(name: &str) -> Running {
        let dir = std::env::temp_dir().join(format!("rcad-serve-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("projects");
        std::fs::create_dir_all(root.join("bracket")).unwrap();
        std::fs::write(root.join("bracket/bracket.json"), crate::workspace::Workspace::default().to_json()).unwrap();
        std::fs::write(root.join("bracket/notes.json"), "{\"not\": \"a document\"}").unwrap();
        let http = Arc::new(Http::bind("127.0.0.1:0").unwrap());
        let url = format!("http://{}", http.addr().unwrap());
        let server = Arc::new(Server::new(vec![root], "secret".into(), None));
        let h = http.clone();
        std::thread::spawn(move || run(server, h));
        Running { dir, url, http }
    }

    fn client(r: &Running) -> Client {
        Client::connect(&Paired { urls: vec![r.url.clone()], token: "secret".into(), host: String::new() }).unwrap()
    }

    /// Two computers share their machines through the server: sent, installed, edits go across, a stale send is
    /// refused, an edit on both sides keeps both, and what isn't a machine file is refused.
    #[cfg(feature = "cam")]
    #[test]
    fn machines_sync_between_computers() {
        use crate::machine_file as mf;
        let r = start("machines");
        let c = client(&r);
        // (b has no machines folder yet: the sync makes it)
        let (a, b) = (r.dir.join("a/machines"), r.dir.join("b/machines"));
        std::fs::create_dir_all(&a).unwrap();
        // a machine on computer a, from an old-layout file
        let part = crate::cam_machine::MachinePart { name: "Base".into(), mesh: crate::cam_machine::pack_tris(&crate::cam_machine::cuboid([10.0, 5.0, 2.0])), ..Default::default() };
        let m = crate::cam_machine::MachineModel { name: "Mill".into(), parts: vec![part], ..Default::default() };
        std::fs::write(a.join("Mill.json"), serde_json::to_string(&m).unwrap()).unwrap();
        assert!(mf::migrate_in(&a, None, false).errors.is_empty());
        let ra = mf::sync_in(&a, &c).unwrap();
        assert_eq!((ra.pushed.clone(), ra.errors.clone()), (vec!["Mill".to_string()], vec![]));
        assert_eq!(c.machines().unwrap()[0]["name"], json!("Mill"));
        // computer b gets it, identical
        let rb = mf::sync_in(&b, &c).unwrap();
        assert_eq!(rb.pulled, ["Mill"]);
        let read = |d: &Path| mf::parse(&std::fs::read_to_string(d.join("Mill/machine.json")).unwrap()).unwrap();
        assert_eq!(read(&a).parts, read(&b).parts);
        assert_eq!(mf::sync_in(&b, &c).unwrap().unchanged, ["Mill"]);
        // the sync's own record isn't taken for an old machine file
        assert!(mf::migrate_in(&b, None, true).machines.is_empty());
        // an edit on b goes to a
        let mut f = read(&b);
        f.notes = "new spindle".into();
        write_machine(&b, &mut f);
        assert_eq!(mf::sync_in(&b, &c).unwrap().pushed, ["Mill"]);
        assert_eq!(mf::sync_in(&a, &c).unwrap().pulled, ["Mill"]);
        assert_eq!(read(&a).notes, "new spindle");
        // edits on both: a keeps its own and gets b's beside it
        let mut fa = read(&a);
        fa.maker = "A".into();
        write_machine(&a, &mut fa);
        let mut fb = read(&b);
        fb.maker = "B".into();
        write_machine(&b, &mut fb);
        assert_eq!(mf::sync_in(&b, &c).unwrap().pushed, ["Mill"]);
        let ra = mf::sync_in(&a, &c).unwrap();
        assert_eq!(ra.conflicts.len(), 1, "{ra:?}");
        assert_eq!(read(&a).maker, "A");
        let copy = mf::parse(&std::fs::read_to_string(a.join(&ra.conflicts[0].1).join("machine.json")).unwrap()).unwrap();
        assert_eq!(copy.maker, "B");
        // settled: the next sync makes no more copies and sends none; a's next change goes up, b gets it
        let again = mf::sync_in(&a, &c).unwrap();
        assert!(again.conflicts.is_empty() && again.pushed.is_empty(), "{again:?}");
        assert_eq!(c.machines().unwrap().len(), 1, "the copy stays on a");
        let mut fa = read(&a);
        fa.notes = "A wins".into();
        write_machine(&a, &mut fa);
        assert_eq!(mf::sync_in(&a, &c).unwrap().pushed, ["Mill"]);
        assert_eq!(mf::sync_in(&b, &c).unwrap().pulled, ["Mill"]);
        assert_eq!((read(&b).notes.as_str(), read(&b).maker.as_str()), ("A wins", "A"));
        // a stale send and junk are refused
        let (bytes, tag) = c.machine("Mill").unwrap();
        assert!(matches!(c.put_machine("Mill", &bytes, "0000"), Err(SaveError::Stale(Some(t))) if t == tag));
        assert!(matches!(c.put_machine("Other", &bytes, ""), Err(SaveError::Other(e)) if e.contains("not \"Other\"")));
        assert!(matches!(c.put_machine("Mill", b"PK junk", &tag), Err(SaveError::Other(_))));
        assert!(c.machine("../x").is_err());
        // the machines folder is no project
        assert_eq!(c.documents().unwrap().len(), 1);
    }

    #[cfg(feature = "cam")]
    fn write_machine(root: &Path, f: &mut crate::machine_file::MachineFile) {
        f.revision += 1;
        std::fs::write(root.join(&f.id).join("machine.json"), serde_json::to_string_pretty(&*f).unwrap()).unwrap();
    }

    #[test]
    fn wrong_token_is_refused() {
        let r = start("token");
        let e = Client::connect(&Paired { urls: vec![r.url.clone()], token: "nope".into(), host: String::new() }).err().unwrap();
        assert!(e.contains("token"), "{e}");
    }

    /// Clients without the token can neither hold the server up nor bring it down.
    #[test]
    fn half_sent_and_oversized_requests_hold_nobody_up() {
        use std::net::TcpStream;
        let r = start("slow");
        let addr = r.url.trim_start_matches("http://").to_string();
        let ask = |text: &str| {
            let mut s = TcpStream::connect(&addr).unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            s.write_all(text.as_bytes()).unwrap();
            s
        };
        let status = |mut s: TcpStream| {
            let mut b = [0u8; 12];
            s.read_exact(&mut b).map(|_| String::from_utf8_lossy(&b[9..]).into_owned()).unwrap_or_else(|e| e.to_string())
        };
        // uploads that never come, heads that never end
        let _held: Vec<TcpStream> = (0..40)
            .flat_map(|_| [ask("PUT /api/doc/0-YQ/content HTTP/1.1\r\nContent-Length: 5000\r\n\r\nx"), ask("GET /api/ping HTTP/1.1\r\nX: "), ask("")])
            .collect();
        assert_eq!(client(&r).documents().unwrap().len(), 1);
        // bodies of impossible size, refused without making room for them
        for n in ["100000000000000", "18446744073709551615", "99999999999999999999999", "-1", "1, 2"] {
            let s = status(ask(&format!("PUT /x HTTP/1.1\r\nContent-Length: {n}\r\n\r\nx")));
            assert!(s == "401" || s == "400", "{n}: {s}");
        }
        let auth = "Authorization: Bearer secret\r\n";
        let id = make_id(0, "bracket/bracket.json");
        assert_eq!(status(ask(&format!("PUT /api/doc/{id}/content HTTP/1.1\r\n{auth}If-Match: *\r\nContent-Length: 100000000000000\r\n\r\nx"))), "413");
        assert_eq!(status(ask(&format!("POST /api/folders HTTP/1.1\r\n{auth}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"))), "411");
        assert_eq!(status(ask("nonsense\r\n\r\n")), "400");
        // two requests in one go are answered in turn, on one connection
        let mut s = ask(&format!("GET /api/ping HTTP/1.1\r\n{auth}\r\nGET /api/nope HTTP/1.1\r\n{auth}Connection: close\r\n\r\n"));
        let mut all = String::new();
        s.read_to_string(&mut all).unwrap();
        assert!(all.starts_with("HTTP/1.1 200") && all.contains("HTTP/1.1 404"), "{all}");
        assert_eq!(client(&r).documents().unwrap().len(), 1);
    }

    /// A refused upload gets its answer, however big it is: the save's 412 isn't lost to a reset.
    #[test]
    fn a_big_refused_upload_still_gets_the_answer() {
        let r = start("refused");
        let c = client(&r);
        let id = make_id(0, "bracket/bracket.json");
        let mut ws = crate::workspace::Workspace::default();
        ws.studios[0].name = "x".repeat(20 << 20);
        let big = ws.to_json();
        let (_, tag) = c.content(&id, None).unwrap().unwrap();
        assert!(matches!(c.put(&id, None, big.as_bytes(), "0000"), Err(SaveError::Stale(Some(t))) if t == tag));
        // refused before its body is read
        assert!(matches!(c.put(&make_id(0, "gone/gone.json"), None, big.as_bytes(), &tag), Err(SaveError::Other(e)) if e.contains("no such document")));
        let now = c.put(&id, None, big.as_bytes(), &tag).unwrap();
        assert_eq!(c.content(&id, None).unwrap().unwrap(), (big.into_bytes(), now));
    }

    #[test]
    fn lists_opens_and_saves_with_etags() {
        let r = start("save");
        let c = client(&r);
        let docs = c.documents().unwrap();
        assert_eq!(docs.len(), 1, "only the document, not notes.json");
        let d = &docs[0];
        assert_eq!((d.name.as_str(), d.project.as_str()), ("bracket", "bracket"));
        assert_eq!(d.id, make_id(0, "bracket/bracket.json"));
        let (bytes, tag) = c.content(&d.id, None).unwrap().unwrap();
        assert_eq!(tag, crate::remote::sha256_hex(&bytes));
        assert!(c.content(&d.id, Some(&tag)).unwrap().is_none(), "unchanged: 304");
        // a save over the copy it was made from goes in
        let mut ws = crate::workspace::Workspace::default();
        ws.studios[0].name = "Changed".into();
        let new = ws.to_json();
        let t2 = c.put(&d.id, None, new.as_bytes(), &tag).unwrap();
        assert_ne!(t2, tag);
        // a second save still made from the first copy is refused, with the etag now
        match c.put(&d.id, None, new.as_bytes(), &tag) {
            Err(SaveError::Stale(Some(now))) => assert_eq!(now, t2),
            other => panic!("expected stale, got {other:?}"),
        }
        // and something that isn't a document never replaces it
        assert!(matches!(c.put(&d.id, None, b"{\"x\": 1}", &t2), Err(SaveError::Other(_))));
        // a copy beside it
        let (cid, _, name) = c.put_copy(&d.id, "bracket (laptop)", new.as_bytes()).unwrap();
        assert_eq!(name, "bracket (laptop).json");
        assert_eq!(c.documents().unwrap().len(), 2);
        assert!(c.content(&cid, None).unwrap().is_some());
    }

    /// A working copy of the server's bracket, as `remote::open` leaves it.
    fn working_copy(r: &Running, c: &Client) -> PathBuf {
        let id = make_id(0, "bracket/bracket.json");
        let (bytes, etag) = c.content(&id, None).unwrap().unwrap();
        let local = r.dir.join("copy/bracket.json");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, &bytes).unwrap();
        crate::remote::write_link(&local, &crate::remote::Link { id, synced: etag.clone(), etag, ..Default::default() }).unwrap();
        local
    }

    fn named(name: &str) -> Vec<u8> {
        let mut ws = crate::workspace::Workspace::default();
        ws.studios[0].name = name.into();
        ws.to_json().into_bytes()
    }

    /// Two sessions on one computer (agents, an editor window) share the working copy and its link:
    /// the second one's save must not pass for one made from the first one's.
    #[test]
    fn sessions_sharing_a_working_copy_dont_overwrite_each_other() {
        use crate::remote::{Seen, link_for, push_seen, set_aside, unsent};
        let r = start("shared");
        let c = client(&r);
        let local = working_copy(&r, &c);
        let id = make_id(0, "bracket/bracket.json");
        let (mut a, mut b) = (Seen::of(&local).unwrap(), Seen::of(&local).unwrap());
        let save = |s: &mut Seen, bytes: &[u8]| {
            let kept = s.keep_others_unsent(&local);
            std::fs::write(&local, bytes).unwrap();
            s.wrote(&local);
            kept
        };
        assert_eq!(save(&mut a, &named("A")), None);
        a.synced(&push_seen(&c, &local, &a).unwrap().etag);
        assert_eq!(save(&mut b, &named("B")), None, "A's save is on the server");
        assert!(matches!(push_seen(&c, &local, &b), Err(SaveError::Stale(_))));
        assert_eq!(c.content(&id, None).unwrap().unwrap().0, named("A"));
        // the link tells the next session what B's version was made from, too
        assert_eq!(link_for(&local).unwrap().etag, b.etag);
        assert!(unsent(&local));
        // set aside, so the document opens as it is on the server; B's version isn't lost
        let kept = set_aside(&local).unwrap();
        assert!(!local.exists());
        assert_eq!(std::fs::read(&kept).unwrap(), named("B"));
        // A goes on saving
        save(&mut a, &named("A2"));
        a.synced(&push_seen(&c, &local, &a).unwrap().etag);
        // a save of A's that never got out is kept beside when B writes over it
        save(&mut a, &named("A3"));
        let kept = save(&mut b, &named("B2")).unwrap();
        assert_eq!(std::fs::read(kept).unwrap(), named("A3"));
    }

    /// A save that reached the server but whose answer was lost isn't somebody else's change.
    #[test]
    fn own_save_with_a_lost_answer_is_no_conflict() {
        use crate::remote::{Seen, push_seen};
        let r = start("lost");
        let c = client(&r);
        let local = working_copy(&r, &c);
        let id = make_id(0, "bracket/bracket.json");
        let mut s = Seen::of(&local).unwrap();
        let send_and_lose = |s: &mut Seen, name: &str| {
            std::fs::write(&local, named(name)).unwrap();
            s.wrote(&local);
            c.put(&id, None, &named(name), &s.etag).unwrap();
        };
        // sent again as it is
        send_and_lose(&mut s, "one");
        s.synced(&push_seen(&c, &local, &s).unwrap().etag);
        // sent again with more changes
        send_and_lose(&mut s, "two");
        std::fs::write(&local, named("three")).unwrap();
        s.wrote(&local);
        push_seen(&c, &local, &s).unwrap();
        assert_eq!(c.content(&id, None).unwrap().unwrap().0, named("three"));
    }

    /// An earlier version of this session's own that someone puts back on the server is their change.
    #[test]
    fn an_older_own_version_put_back_is_a_conflict() {
        use crate::remote::{Seen, push_seen};
        let r = start("putback");
        let c = client(&r);
        let local = working_copy(&r, &c);
        let id = make_id(0, "bracket/bracket.json");
        let mut s = Seen::of(&local).unwrap();
        let opened = std::fs::read(&local).unwrap();
        let write = |s: &mut Seen, name: &str| {
            std::fs::write(&local, named(name)).unwrap();
            s.wrote(&local);
        };
        for name in ["41", "42"] {
            write(&mut s, name);
            s.synced(&push_seen(&c, &local, &s).unwrap().etag);
        }
        write(&mut s, "43");
        for back in [named("41"), opened] {
            let (_, now) = c.content(&id, None).unwrap().unwrap();
            c.put(&id, None, &back, &now).unwrap();
            assert!(matches!(push_seen(&c, &local, &s), Err(SaveError::Stale(_))));
            assert_eq!(c.content(&id, None).unwrap().unwrap().0, back);
        }
    }

    /// Two saves of the same size within one tick of the file system's clock are still two versions.
    #[test]
    fn saves_in_the_same_instant_have_their_own_etags() {
        let r = start("tick");
        let s = Server::new(vec![r.dir.join("projects")], "secret".into(), None);
        let p = r.dir.join("projects/bracket/bracket.json");
        let at = SystemTime::now();
        let tag = |text: &str| {
            std::fs::write(&p, text).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(at).unwrap();
            s.etag(&p).unwrap()
        };
        assert_ne!(tag("41"), tag("42"));
    }

    #[test]
    fn a_blank_upload_is_no_document() {
        let r = start("blank");
        let c = client(&r);
        let id = make_id(0, "bracket/bracket.json");
        let (bytes, tag) = c.content(&id, None).unwrap().unwrap();
        assert!(matches!(c.put(&id, None, b" \n", &tag), Err(SaveError::Other(_))));
        assert_eq!(c.content(&id, None).unwrap().unwrap().0, bytes);
    }

    /// What is made is listed: names the lists leave out are refused, long ones work.
    #[test]
    fn odd_project_names() {
        let r = start("names");
        let c = client(&r);
        for (path, body) in [
            ("/api/projects", json!({"name": "target", "git": false})),
            ("/api/projects", json!({"name": "x", "git": false, "folder": "node_modules"})),
            ("/api/folders", json!({"name": "target"})),
        ] {
            assert!(c.post_json(path, &body).unwrap_err().contains("pick another name"), "{body}");
        }
        c.post_json("/api/folders", &json!({"name": "CNC"})).unwrap();
        assert!(c.post_json(&format!("/api/folder/{}/rename", make_id(0, "CNC")), &json!({"name": "target"})).is_err());
        for name in ["部".repeat(80), "x".repeat(240)] {
            let v = c.post_json("/api/projects", &json!({"name": name, "git": false})).unwrap();
            assert!(c.documents().unwrap().iter().any(|d| d.id == v["id"].as_str().unwrap()));
        }
    }

    #[test]
    fn chats_go_back_and_forth() {
        let r = start("chats");
        let c = client(&r);
        let id = c.documents().unwrap()[0].id.clone();
        let chat = json!({"id": "abc-1", "document": "bracket.json", "title": "t", "lines": [], "created": 1, "updated": 2}).to_string();
        let t = c.put(&id, Some(".rcad-chats/abc-1.json"), chat.as_bytes(), "").unwrap();
        assert!(matches!(c.put(&id, Some(".rcad-chats/abc-1.json"), chat.as_bytes(), ""), Err(SaveError::Stale(_))), "new means new");
        let files = c.files(&id).unwrap();
        assert!(files.iter().any(|f| f.path == ".rcad-chats/abc-1.json" && f.etag.as_deref() == Some(t.as_str())), "{files:?}");
        assert_eq!(c.file(&id, ".rcad-chats/abc-1.json").unwrap(), chat.as_bytes());
        // a chat of another document, and paths outside the side folders, can't be written
        let other = json!({"id": "x", "document": "other.json", "lines": []}).to_string();
        assert!(c.put(&id, Some(".rcad-chats/x.json"), other.as_bytes(), "").is_err());
        assert!(c.put(&id, Some(".git/config"), b"x", "").is_err());
        assert!(c.file(&id, "../bracket.json").is_err());
    }

    #[test]
    fn ids_stay_inside_the_projects_folder() {
        let r = start("ids");
        let s = Server::new(vec![r.dir.join("projects")], "t".into(), None);
        assert!(s.resolve(&make_id(0, "bracket/bracket.json")).is_some());
        assert!(s.resolve(&make_id(0, "../../etc/passwd")).is_none());
        assert!(s.resolve(&make_id(0, "bracket/../../x.json")).is_none());
        assert!(s.resolve(&make_id(1, "bracket/bracket.json")).is_none());
        assert!(s.resolve("0-***").is_none());
        assert!(s.resolve_project(&make_id(0, "bracket")).is_some());
        assert!(s.resolve_project(&make_id(0, "..")).is_none());
    }

    #[test]
    fn makes_projects_and_documents() {
        let r = start("new");
        let c = client(&r);
        let call = |path: &str, body: Value| -> Result<Value, String> {
            let resp = ureq::post(&format!("{}{path}", r.url)).set("Authorization", "Bearer secret").send_string(&body.to_string());
            match resp {
                Ok(r) => Ok(serde_json::from_str(&r.into_string().unwrap()).unwrap()),
                Err(ureq::Error::Status(code, _)) => Err(code.to_string()),
                Err(e) => Err(e.to_string()),
            }
        };
        let v = call("/api/projects", json!({"name": "Gear box", "git": false})).unwrap();
        assert_eq!(v["project"], "Gear box");
        let pid = v["project_id"].as_str().unwrap().to_string();
        let d = call(&format!("/api/project/{pid}/documents"), json!({"name": "housing"})).unwrap();
        assert_eq!(d["name"], "housing");
        assert_eq!(call(&format!("/api/project/{pid}/documents"), json!({"name": "housing"})).err().as_deref(), Some("409"));
        assert_eq!(call(&format!("/api/project/{}/documents", make_id(0, "..")), json!({"name": "x"})).err().as_deref(), Some("404"));
        let list: Value =
            serde_json::from_str(&ureq::get(&format!("{}/api/projects", r.url)).set("Authorization", "Bearer secret").call().unwrap().into_string().unwrap()).unwrap();
        let gb = list["projects"].as_array().unwrap().iter().find(|p| p["name"] == "Gear box").unwrap();
        assert_eq!(gb["documents"].as_array().unwrap().len(), 2);
        // a second project of the same name gets its own folder
        assert_eq!(call("/api/projects", json!({"name": "Gear box", "git": false})).unwrap()["project"], "Gear box 2");
        assert!(c.documents().unwrap().iter().any(|d| d.name == "housing" && d.project == "Gear box"));
    }

    #[test]
    fn folders_hold_projects() {
        let r = start("folders");
        let c = client(&r);
        let call = |path: &str, body: Value| -> Result<Value, String> {
            let resp = ureq::post(&format!("{}{path}", r.url)).set("Authorization", "Bearer secret").send_string(&body.to_string());
            match resp {
                Ok(r) => Ok(serde_json::from_str(&r.into_string().unwrap()).unwrap()),
                Err(ureq::Error::Status(code, _)) => Err(code.to_string()),
                Err(e) => Err(e.to_string()),
            }
        };
        let list = || -> Value { serde_json::from_str(&ureq::get(&format!("{}/api/projects", r.url)).set("Authorization", "Bearer secret").call().unwrap().into_string().unwrap()).unwrap() };
        assert_eq!(call("/api/folders", json!({"name": "CNC"})).unwrap()["path"], "CNC");
        assert_eq!(call("/api/folders", json!({"name": "CNC"})).err().as_deref(), Some("409"));
        // folders are never made inside a project, or outside the projects folder
        assert_eq!(call("/api/folders", json!({"name": "x", "folder": "bracket"})).err().as_deref(), Some("409"));
        assert_eq!(call("/api/folders", json!({"name": "x", "folder": "../.."})).err().as_deref(), Some("400"));
        // a project in a folder that isn't there yet makes it
        let v = call("/api/projects", json!({"name": "Spindle", "git": false, "folder": "CNC/Fixtures"})).unwrap();
        assert_eq!((v["project"].as_str(), v["folder"].as_str()), (Some("Spindle"), Some("CNC/Fixtures")));
        let pid = v["project_id"].as_str().unwrap().to_string();
        assert!(call(&format!("/api/project/{pid}/documents"), json!({"name": "collet"})).is_ok());
        let l = list();
        let folders: Vec<&str> = l["folders"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(folders, ["CNC", "CNC/Fixtures"]);
        let sp = l["projects"].as_array().unwrap().iter().find(|p| p["name"] == "Spindle").unwrap();
        assert_eq!((sp["folder"].as_str(), sp["documents"].as_array().unwrap().len()), (Some("CNC/Fixtures"), 2));
        let docs = c.documents().unwrap();
        let collet = docs.iter().find(|d| d.name == "collet").unwrap();
        assert_eq!((collet.project.as_str(), collet.folder.as_str()), ("Spindle", "CNC/Fixtures"));
        assert_eq!(crate::remote::find(&docs, "CNC/Fixtures/Spindle/collet.json").map(|d| d.id.as_str()), Some(collet.id.as_str()));
        // a project's other files are listed and can be fetched, but not hidden ones or outside it
        std::fs::write(r.dir.join("projects/bracket/bracket.pdf"), b"%PDF").unwrap();
        std::fs::create_dir_all(r.dir.join("projects/bracket/.git")).unwrap();
        std::fs::write(r.dir.join("projects/bracket/.git/config"), b"x").unwrap();
        let br = list()["projects"].as_array().unwrap().iter().find(|p| p["name"] == "bracket").unwrap().clone();
        let files: Vec<&str> = br["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(files, ["bracket.pdf", "notes.json"]);
        let bid = br["id"].as_str().unwrap().to_string();
        assert_eq!(c.project_file(&bid, "bracket.pdf").unwrap(), b"%PDF");
        assert!(c.project_file(&bid, ".git/config").is_err());
        assert!(c.project_file(&bid, "../bracket/bracket.pdf").is_err());
        std::fs::remove_dir_all(r.dir.join("projects/bracket/.git")).unwrap();
        // a moved project's documents keep answering to their old ids, so open copies still save
        let old = make_id(0, "bracket/bracket.json");
        let (_, tag) = c.content(&old, None).unwrap().unwrap();
        let m = call(&format!("/api/project/{}/move", make_id(0, "bracket")), json!({"folder": "CNC"})).unwrap();
        assert_eq!(m["documents"][&old], make_id(0, "CNC/bracket/bracket.json"));
        assert_eq!(call(&format!("/api/project/{}/move", m["project_id"].as_str().unwrap()), json!({"folder": "CNC/bracket/in"})).err().as_deref(), Some("409"));
        let t2 = c.put(&old, None, crate::workspace::Workspace::default().to_json().as_bytes(), &tag).unwrap();
        assert_eq!(c.content(&make_id(0, "CNC/bracket/bracket.json"), None).unwrap().unwrap().1, t2);
        assert!(!r.dir.join("projects/bracket").exists());
        // folders are renamed, moved and removed (only when empty); their documents keep their ids too
        let cnc = make_id(0, "CNC");
        let rn = call(&format!("/api/folder/{cnc}/rename"), json!({"name": "Machining"})).unwrap();
        assert_eq!(rn["path"], "Machining");
        assert!(c.content(&old, None).unwrap().is_some(), "moved twice, still found");
        assert_eq!(call(&format!("/api/folder/{}/move", make_id(0, "Machining")), json!({"folder": "Machining/Fixtures"})).err().as_deref(), Some("400"));
        assert_eq!(call(&format!("/api/folder/{}/remove", make_id(0, "Machining")), json!({})).err().as_deref(), Some("409"));
        assert_eq!(call(&format!("/api/folder/{}/rename", make_id(0, "Machining/bracket")), json!({"name": "x"})).err().as_deref(), Some("404"), "a project isn't a folder");
        call("/api/folders", json!({"name": "Empty"})).unwrap();
        let mv = call(&format!("/api/folder/{}/move", make_id(0, "Empty")), json!({"folder": "Machining"})).unwrap();
        assert_eq!(mv["path"], "Machining/Empty");
        assert!(call(&format!("/api/folder/{}/remove", make_id(0, "Machining/Empty")), json!({})).is_ok());
        assert!(!r.dir.join("projects/Machining/Empty").exists());
        let old = make_id(0, "bracket/bracket.json");
        // and after a restart too
        let again = Server::new(vec![r.dir.join("projects")], "t".into(), None);
        assert!(again.resolve(&old).is_some_and(|p| p.ends_with("Machining/bracket/bracket.json")));
        assert_eq!(list()["projects"].as_array().unwrap().iter().find(|p| p["name"] == "bracket").unwrap()["folder"], "Machining");
    }

    #[test]
    fn cache_entries_go_both_ways() {
        use std::io::Write;
        let r = start("cache");
        let c = client(&r);
        let id = make_id(0, "bracket/bracket.json");
        let gz = |b: &[u8]| {
            let mut e = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
            e.write_all(b).unwrap();
            e.finish().unwrap()
        };
        let mut sim = b"RCADSIM1".to_vec();
        sim.extend(0xabu64.to_le_bytes());
        sim.extend([7; 100]);
        let (rel, bytes) = (".rcad-cache/cam-sim/00000000000000ab.sim.gz", gz(&sim));
        // a new entry is taken, and kept where the editor's caches look for it
        c.put(&id, Some(rel), &bytes, "").unwrap();
        assert_eq!(std::fs::read(r.dir.join("projects/bracket").join(rel)).unwrap(), bytes);
        assert!(r.dir.join("projects/bracket/.rcad-cache/.gitignore").is_file());
        // but never replaced, and only as a new one
        assert!(matches!(c.put(&id, Some(rel), &gz(b"other"), ""), Err(SaveError::Stale(_))));
        assert!(c.put(&id, Some(rel), &bytes, "*").is_err());
        // only what its name says it is
        assert!(c.put(&id, Some(".rcad-cache/cam-sim/00000000000000ac.sim.gz"), &bytes, "").is_err());
        assert!(c.put(&id, Some(".rcad-cache/cam-build/00000000000000ab.build.gz"), &bytes, "").is_err());
        assert!(c.put(&id, Some(".rcad-cache/00000000000000ab.part.gz"), &sim, "").is_err());
        assert!(c.put(&id, Some(".rcad-cache/00000000000000ab.json.gz"), &gz(b"{\"bodies\": []}"), "").is_err(), "the old format isn't taken");
        let mut part = b"RCADPRT1".to_vec();
        part.extend(0xabu64.to_le_bytes());
        c.put(&id, Some(".rcad-cache/00000000000000ab.part.gz"), &gz(&part), "").unwrap();
        // and nowhere else
        for bad in [".rcad-cache/cam-sim/../../x.sim.gz", ".rcad-cache/cam-sim/x/00000000000000ab.sim.gz", ".rcad-cache/notes.txt", ".rcad-cache/.gitignore"] {
            assert!(c.put(&id, Some(bad), &bytes, "").is_err(), "{bad}");
        }
        assert!(!r.dir.join("x.sim.gz").exists() && !r.dir.join("projects/x.sim.gz").exists());
        // listed and served to the next computer
        let files: Vec<String> = c.files(&id).unwrap().into_iter().map(|f| f.path).filter(|p| p.starts_with(".rcad-cache")).collect();
        assert_eq!(files, [".rcad-cache/00000000000000ab.part.gz", rel]);
        assert_eq!(c.file(&id, rel).unwrap(), bytes);
        assert!(c.file(&id, ".rcad-cache/cam-sim/00000000000000ac.sim.gz").is_err());
    }

    #[test]
    fn short_repo_names() {
        assert_eq!(short_repo("https://github.com/JonasMerrell/bracket.git").as_deref(), Some("JonasMerrell/bracket"));
        assert_eq!(short_repo("git@github.com:a/b").as_deref(), Some("a/b"));
        assert_eq!(short_repo("https://x@github.com/a/b/").as_deref(), Some("a/b"));
        assert_eq!(short_repo("https://gitlab.com/a/b"), None);
    }
}
