//! The modelling kernel runs in a child process (this same executable started
//! with `--kernel-worker`). Requests and replies are JSON lines; reply lines are
//! tagged because OpenCascade itself sometimes prints to stdout. If the worker
//! dies mid-rebuild, the feature it was working on is marked as crashed and the
//! rebuild is retried without it.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use serde::{Deserialize, Serialize};

use crate::doc::{Document, FeatId};
use crate::kernel::{self, RebuildResult};

const TAG: &str = "\u{1e}CAD ";

#[derive(Serialize, Deserialize)]
pub enum Request {
    Ping,
    /// All Part Studios of the workspace, for Derived features.
    SetStudios { studios: Vec<Document> },
    Interference { id: u64, items: Vec<kernel::ClashItem> },
    /// `full`: send every body's mesh, also those sent before (the editor's side lost them).
    /// `doc` None: Part Studio `tag` as the last SetStudios gave it (the same document, not sent twice).
    Rebuild {
        id: u64,
        tag: usize,
        doc: Option<Document>,
        skip: Vec<FeatId>,
        #[serde(default)]
        full: bool,
        /// Of `skip`, the features the kernel was stopped on for taking too long, and the limit (s).
        #[serde(default)]
        slow: Vec<FeatId>,
        #[serde(default)]
        limit: u64,
    },
    Export { id: u64, doc: Document, format: String, path: String },
    /// An assembly's placed parts as STEP (Part Studios from SetStudios), fused into one body with `single_body`.
    ExportAssembly { id: u64, items: Vec<kernel::AsmExportItem>, name: String, path: String, single_body: bool },
    /// Each part to a STEP file of its own (answered with AsmExported).
    ExportParts { id: u64, items: Vec<(kernel::AsmExportItem, String)> },
    Project { id: u64, tag: usize, key: String, doc: Document, views: Vec<kernel::ProjReq> },
    /// Mass properties, point classification or ray casting on a Part Studio's solids (agent tools).
    Query { id: u64, doc: Document, query: serde_json::Value },
    /// `kernel::KNOWN_BAD`.
    KnownBad { features: Vec<(FeatId, u64)> },
    /// Stop the interference check or export with this id, running or still waiting (read as it arrives, not
    /// after what was asked before it). It is answered as usual, with the error "cancelled".
    Cancel { id: u64 },
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Reply {
    Ready,
    Progress { id: u64, feature: FeatId },
    Rebuilt { id: u64, tag: usize, result: RebuildResult },
    Exported { id: u64, error: Option<String> },
    /// Ok(note about what didn't go as asked) or the error.
    AsmExported { id: u64, result: Result<Option<String>, String> },
    Projected { id: u64, tag: usize, key: String, views: Vec<kernel::ProjView> },
    Interference { id: u64, result: Result<kernel::Clashes, String> },
    /// How far an interference check or export is: `done` of `total` (0: not known) of what `stage` says.
    JobProgress { id: u64, stage: String, done: i32, total: i32 },
    Queried { id: u64, result: Result<serde_json::Value, String> },
}

/// Entry point of the worker process.
pub fn worker_main() {
    // a crash inside OCCT (e.g. ShapeUpgrade_UnifySameDomain on an invalid boolean result)
    // comes back as a feature error instead of killing the worker, which would otherwise be
    // respawned only to crash again on the same rebuild
    opencascade_sys::extra::ex_catch_signals();
    die_with_parent();
    // requests are read on a thread of their own, so that the end of input (the editor or agent that
    // started this worker has gone, however it ended) stops the worker even in the middle of a boolean
    // that never finishes; otherwise it went on at full speed with nobody waiting (VTOL report)
    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.starts_with("{\"Cancel\"") {
                if let Ok(Request::Cancel { id }) = serde_json::from_str::<Request>(&line) {
                    kernel::job::cancel(id);
                    continue;
                }
            }
            if tx.send(line).is_err() {
                return;
            }
        }
        exit_now();
    });
    let send = |r: &Reply| {
        let t = std::time::Instant::now();
        let mut out = std::io::stdout().lock();
        let json = serde_json::to_string(r).unwrap_or_default();
        let _ = writeln!(out, "{TAG}{json}");
        let _ = out.flush();
        if kernel::prof::on() {
            eprintln!("[ipc] out {} bytes {:.4} s", json.len(), t.elapsed().as_secs_f64());
        }
    };
    // serials of the meshes sent so far: a body that is the same as before goes as a stub (`BodyMesh::stub`),
    // which the editor's side fills from its copy; sending every part's triangles after every change made
    // each step of a script with hundreds of parts take a tenth of a second or more (VTOL report)
    let mut sent: std::collections::HashSet<u64> = Default::default();
    for line in rx {
        let t = std::time::Instant::now();
        let Ok(req) = serde_json::from_str::<Request>(&line) else { continue };
        if kernel::prof::on() {
            eprintln!("[ipc] in {} bytes {:.4} s", line.len(), t.elapsed().as_secs_f64());
        }
        match req {
            Request::Ping => send(&Reply::Ready),
            Request::Interference { id, items } => {
                let result = job(id, &send, || kernel::interference(&items));
                send(&Reply::Interference { id, result });
            }
            Request::Cancel { id } => kernel::job::cancel(id),
            Request::KnownBad { features } => {
                if let Ok(mut l) = kernel::KNOWN_BAD.lock() {
                    *l = features;
                }
            }
            Request::SetStudios { studios } => {
                if let Ok(mut s) = kernel::STUDIOS.lock() {
                    *s = studios;
                }
            }
            Request::Rebuild { id, tag, doc, skip, full, slow, limit } => {
                if let Ok(mut s) = kernel::SLOW.lock() {
                    *s = (slow, limit);
                }
                let Some(doc) = doc.or_else(|| kernel::STUDIOS.lock().ok().and_then(|s| s.get(tag).cloned())) else {
                    send(&Reply::Rebuilt { id, tag, result: kernel::RebuildResult::default() });
                    continue;
                };
                // bodies kept from an earlier rebuild were sent with it: they come back as stubs
                kernel::STUB_KEPT.set(!full);
                let mut result = kernel::rebuild(&doc, &skip, |f| send(&Reply::Progress { id, feature: f }));
                for b in &mut result.bodies {
                    if b.serial != 0 && !sent.insert(b.serial) && !full {
                        b.to_stub();
                    }
                }
                send(&Reply::Rebuilt { id, tag, result });
            }
            Request::Export { id, doc, format, path } => {
                let error = job(id, &send, || kernel::export(&doc, &format, &path)).err();
                send(&Reply::Exported { id, error });
            }
            Request::ExportAssembly { id, items, name, path, single_body } => {
                let result = job(id, &send, || kernel::export_assembly(&items, &name, &path, single_body));
                send(&Reply::AsmExported { id, result });
            }
            Request::ExportParts { id, items } => {
                let result = job(id, &send, || kernel::export_parts(&items));
                send(&Reply::AsmExported { id, result });
            }
            Request::Project { id, tag, key, doc, views } => {
                let views = kernel::project(&doc, &views);
                send(&Reply::Projected { id, tag, key, views });
            }
            Request::Query { id, doc, query } => {
                let result = crate::agent::query::run(&doc, &query);
                send(&Reply::Queried { id, result });
            }
        }
    }
}

/// Run a request that can be cancelled, telling how far it is every so often meanwhile.
fn job<T>(id: u64, send: &(impl Fn(&Reply) + Sync), f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let (stop, stopped) = channel::<()>();
    std::thread::scope(|s| {
        s.spawn(move || {
            let mut last = ("", 0, 0);
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(std::time::Duration::from_millis(200)) {
                let now = kernel::job::now();
                if now != last {
                    last = now;
                    send(&Reply::JobProgress { id, stage: now.0.to_string(), done: now.1, total: now.2 });
                }
            }
        });
        let r = kernel::job::run(id, f);
        drop(stop);
        r
    })
}

/// Exit at once, without running destructors (other threads may be deep inside OpenCascade).
fn exit_now() -> ! {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn _exit(code: i32) -> !;
        }
        unsafe { _exit(0) }
    }
    #[cfg(not(unix))]
    std::process::exit(0)
}

/// Stop when the process that started the worker is gone, also when it was killed outright. The end of
/// stdin (watched in `worker_main`) covers every platform; on Unix the parent's pid is watched too, in case
/// the pipe outlives it. (Not PR_SET_PDEATHSIG: that fires when the *thread* that started the worker
/// ends, and a script's session can be made on a thread that finishes before the session does.)
fn die_with_parent() {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn getppid() -> i32;
        }
        let parent = unsafe { getppid() };
        std::thread::spawn(move || {
            loop {
                if unsafe { getppid() } != parent {
                    exit_now();
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
    }
}

/// How long one feature may take before the worker is stopped and the feature skipped with an error
/// (`RCAD_FEATURE_TIMEOUT` seconds, 0 for no limit; at least `RCAD_KERNEL_TIMEOUT` when that is set).
pub fn feature_limit() -> Option<std::time::Duration> {
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.trim().parse::<u64>().ok());
    let secs = match env("RCAD_FEATURE_TIMEOUT") {
        Some(0) => return None,
        Some(s) => s,
        None => 300.max(env("RCAD_KERNEL_TIMEOUT").unwrap_or(0)),
    };
    Some(std::time::Duration::from_secs(secs))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelState {
    Loading,
    Ready,
    Busy,
    Error,
}

pub enum Outcome {
    /// (part studio index, result)
    Rebuilt(usize, RebuildResult),
    Exported(Option<String>, String),
    /// An assembly STEP export: Ok(note) or the error, and the path.
    AsmExported(Result<Option<String>, String>, String),
    /// (part studio, request key, projections)
    Projected(usize, String, Vec<kernel::ProjView>),
    /// What an interference check found (indices into the request), or the error ("cancelled" too).
    Interference(Result<kernel::Clashes, String>),
    Queried(Result<serde_json::Value, String>),
}

enum Ev {
    Reply(Reply),
    Exited,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Ev>,
}

/// The interference check or export the worker is on, for showing how far it is and cancelling it.
#[derive(Clone, Debug)]
pub struct Job {
    id: u64,
    /// An interference check (else an export).
    pub check: bool,
    /// What it is doing, and `done` of `total` of that (0: not known).
    pub stage: String,
    pub done: i32,
    pub total: i32,
    pub started: std::time::Instant,
    /// When it was cancelled.
    cancelled: Option<std::time::Instant>,
}

impl Job {
    /// "Checking pairs of parts, 23 of 59"
    pub fn text(&self) -> String {
        if self.cancelled.is_some() {
            return "Cancelling".into();
        }
        let what = if !self.stage.is_empty() { self.stage.as_str() } else if self.check { "Checking" } else { "Exporting" };
        if self.total > 0 { format!("{what}, {} of {}", self.done, self.total) } else { what.to_string() }
    }
    /// Whether it is a check or an export (a rebuild isn't cancelled).
    pub fn can_cancel(&self) -> bool {
        self.id != 0
    }
    pub fn cancelling(&self) -> bool {
        self.cancelled.is_some()
    }
}

/// Told about a job (or the rebuild under way) while a `_blocking` call waits for it; true cancels the job.
pub type OnWait = Box<dyn FnMut(&Job) -> bool>;

/// How long a cancelled job has to stop by itself; then the worker is stopped (a boolean can be somewhere it
/// doesn't look).
const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(4);

pub struct KernelClient {
    proc: Option<Proc>,
    pub state: KernelState,
    next_id: u64,
    /// The rebuild in flight: (id, tag, doc, skip list, feature currently running)
    inflight: Option<(u64, usize, Document, Vec<FeatId>, Option<FeatId>)>,
    /// Waiting rebuilds, newest per tag.
    queued: Vec<(usize, Document)>,
    /// Rebuild requests with smaller ids belong to a document or Part Studio numbering that is
    /// gone (another file opened, a studio deleted, …): their results are dropped.
    stale_before: u64,
    export: Option<(u64, String)>,
    /// The checks and exports not answered yet, in the order the worker takes them.
    jobs: Vec<Job>,
    /// See `OnWait`.
    pub on_wait: Option<OnWait>,
    /// The geometry query in flight.
    querying: Option<u64>,
    pub crashes: u32,
    /// Features that crashed the worker: (part studio, feature, fingerprint of the feature and
    /// everything before it). They stay skipped until that changes, so later rebuilds don't
    /// crash on them again.
    crashed: Vec<(usize, FeatId, u64, bool)>,
    /// Those the worker has been told of (`Request::KnownBad`).
    told_bad: Vec<(FeatId, u64)>,
    /// Crashes since the last rebuild that finished, and those of them after the features were done.
    streak: u32,
    after_features: u32,
    /// The projections not answered yet: (request, part studio, key).
    projecting: Vec<(u64, usize, String)>,
    /// Last Part Studio list sent, re-sent when the worker restarts.
    studios: Vec<Document>,
    studios_json: String,
    /// Each Part Studio's JSON in `studios_json`.
    studio_json: Vec<String>,
    ctx: Option<egui::Context>,
    /// Build-cache key of the rebuild in flight (0 when it skips features).
    inflight_key: u64,
    /// Where built geometry is looked up (`build_cache::dirs_for`); empty turns the cache off.
    pub cache_dirs: Vec<PathBuf>,
    /// Cached results being read: (request id, tag, key, document to rebuild if the entry is bad).
    cache_pending: Vec<(u64, usize, u64, Document)>,
    cache_tx: Sender<(u64, Option<RebuildResult>)>,
    cache_rx: Receiver<(u64, Option<RebuildResult>)>,
    /// Rebuilds in flight whose result a cached one has replaced.
    dropped: Vec<u64>,
    /// The meshes the worker has sent, by serial, with the reply count when last used: the worker
    /// sends a body it sent before as a stub, filled from here.
    meshes: std::collections::HashMap<u64, (kernel::BodyMesh, u64)>,
    replies: u64,
    /// The longest one feature may take (`feature_limit`), and when the worker last showed progress.
    pub limit: Option<std::time::Duration>,
    active_at: std::time::Instant,
    /// A rebuild given up on (see `on_exit`), for whoever waits for it.
    failure: Option<String>,
    /// When the job last showed progress.
    job_at: std::time::Instant,
}

impl KernelClient {
    pub fn new(ctx: egui::Context) -> Self {
        Self::with_ctx(Some(ctx))
    }

    /// A kernel without a window to wake (for the agent interface).
    pub fn new_headless() -> Self {
        Self::with_ctx(None)
    }

    fn with_ctx(ctx: Option<egui::Context>) -> Self {
        let mut k = Self::idle(ctx);
        k.spawn();
        k
    }

    /// A headless client whose worker hasn't been started (it starts on first use, see `spawn`).
    pub fn unstarted() -> Self {
        Self::idle(None)
    }

    /// A client with no worker started yet.
    fn idle(ctx: Option<egui::Context>) -> Self {
        let (cache_tx, cache_rx) = channel();
        KernelClient {
            proc: None,
            state: KernelState::Loading,
            next_id: 1,
            inflight: None,
            queued: vec![],
            stale_before: 0,
            export: None,
            jobs: vec![],
            on_wait: None,
            querying: None,
            crashes: 0,
            crashed: vec![],
            told_bad: vec![],
            streak: 0,
            after_features: 0,
            projecting: vec![],
            ctx,
            studios: vec![],
            studios_json: String::new(),
            studio_json: vec![],
            inflight_key: 0,
            cache_dirs: vec![],
            cache_pending: vec![],
            cache_tx,
            cache_rx,
            dropped: vec![],
            meshes: Default::default(),
            replies: 0,
            limit: feature_limit(),
            active_at: std::time::Instant::now(),
            failure: None,
            job_at: std::time::Instant::now(),
        }
    }

    fn spawn(&mut self) {
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(_) => {
                self.state = KernelState::Error;
                return;
            }
        };
        let child = Command::new(exe).arg("--kernel-worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn();
        let Ok(mut child) = child else {
            self.state = KernelState::Error;
            return;
        };
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(json) = line.strip_prefix(TAG) {
                    if let Ok(r) = serde_json::from_str::<Reply>(json) {
                        if tx.send(Ev::Reply(r)).is_err() {
                            return;
                        }
                        if let Some(c) = &ctx {
                            c.request_repaint();
                        }
                    }
                }
            }
            let _ = tx.send(Ev::Exited);
            if let Some(c) = &ctx {
                c.request_repaint();
            }
        });
        self.proc = Some(Proc { child, stdin, rx });
        self.meshes.clear();
        self.told_bad.clear();
        self.send(&Request::Ping);
        if !self.studios.is_empty() {
            let studios = self.studios.clone();
            self.send(&Request::SetStudios { studios });
        }
    }

    fn send(&mut self, r: &Request) {
        let line = serde_json::to_string(r).unwrap_or_default();
        self.send_line(&line);
    }

    fn send_line(&mut self, line: &str) {
        if let Some(p) = &mut self.proc {
            if writeln!(p.stdin, "{line}").and_then(|_| p.stdin.flush()).is_err() {
                // the reader thread will notice the exit
            }
        }
    }

    /// Tell the worker about every Part Studio (only sends when something changed).
    pub fn set_studios(&mut self, studios: Vec<Document>) {
        let each: Vec<String> = studios.iter().map(|d| serde_json::to_string(d).unwrap_or_default()).collect();
        let json = format!("[{}]", each.join(","));
        self.studio_json = each;
        if json != self.studios_json {
            self.studios_json = json;
            self.studios = studios.clone();
            self.send(&Request::SetStudios { studios });
        }
    }

    /// Forget every rebuild asked for so far: results still on their way are dropped and queued
    /// requests are discarded. Call it when Part Studio indices stop meaning what they meant.
    pub fn invalidate(&mut self) {
        self.stale_before = self.next_id;
        self.queued.clear();
        self.crashed.clear();
        self.cache_pending.clear();
    }

    /// A rebuild reply arrived: finish the request in flight and keep the result unless stale.
    fn on_rebuilt(&mut self, id: u64, tag: usize, result: RebuildResult, out: &mut Vec<Outcome>) {
        if let Some((_, _, doc, ..)) = self.inflight.take_if(|f| f.0 == id) {
            // the document gets the frames and references found stored back in it: the features that
            // crashed are known by it as it is then, too
            if self.crashed.iter().any(|c| c.0 == tag) {
                let d = kernel::stored_back(&doc, &result);
                for (t, f, h, slow) in self.crashed.clone() {
                    let now = fingerprint(&d, f).filter(|n| t == tag && *n != h && fingerprint(&doc, f) == Some(h));
                    if let Some(n) = now.filter(|n| !self.crashed.iter().any(|c| c.0 == t && c.1 == f && c.2 == *n)) {
                        self.crashed.push((t, f, n, slow));
                    }
                }
                self.tell_bad();
            }
            self.state = KernelState::Ready;
            (self.streak, self.after_features) = (0, 0);
            log::info!("Part Studio {tag} built by the kernel");
            let replaced = self.dropped.contains(&id);
            self.dropped.retain(|d| *d != id);
            if id >= self.stale_before && !replaced {
                let mut result = result;
                result.key = self.inflight_key;
                out.push(Outcome::Rebuilt(tag, result));
            }
            self.start_next();
        }
    }

    /// Keep the full meshes of a rebuild reply and fill its stubs from those kept; false when a stub's
    /// mesh isn't here.
    fn fill_meshes(&mut self, r: &mut RebuildResult) -> bool {
        self.replies += 1;
        let now = self.replies;
        for b in r.bodies.iter().filter(|b| !b.stub && b.serial != 0) {
            self.meshes.insert(b.serial, (b.clone(), now));
        }
        let mut ok = true;
        for b in r.bodies.iter_mut().filter(|b| b.stub) {
            match self.meshes.get_mut(&b.serial) {
                Some((full, used)) => {
                    b.fill_from(full);
                    *used = now;
                }
                None => ok = false,
            }
        }
        // meshes of bodies no recent rebuild had (a miss costs one more reply with all of them)
        self.meshes.retain(|_, (_, used)| *used + 16 > now);
        ok
    }

    pub fn busy(&self) -> bool {
        self.inflight.is_some() || self.export.is_some()
    }

    /// The build-cache key of `doc` as a rebuild now would see it.
    pub fn cache_key(&self, doc: &Document) -> u64 {
        crate::build_cache::key(doc, || self.studios_json.clone())
    }

    /// Ask for a rebuild of part studio `tag`; a newer request replaces a queued one for the same tag.
    /// Geometry built before (see `build_cache`) is read back instead when the cache has it.
    pub fn rebuild(&mut self, tag: usize, doc: &Document) {
        // a newer request replaces one still reading the cache
        self.cache_pending.retain(|p| p.1 != tag);
        if !self.cache_dirs.is_empty() {
            let key = self.cache_key(doc);
            if let Some(path) = crate::build_cache::find(&self.cache_dirs, key) {
                self.queued.retain(|q| q.0 != tag);
                if let Some(f) = self.inflight.as_ref().filter(|f| f.1 == tag) {
                    self.dropped.push(f.0);
                }
                let id = self.next_id;
                self.next_id += 1;
                self.cache_pending.push((id, tag, key, doc.clone()));
                let (tx, ctx) = (self.cache_tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let t = std::time::Instant::now();
                    let r = crate::build_cache::load(&path, key);
                    log::info!("Part Studio {tag}: built geometry read from {} in {:?}", path.display(), t.elapsed());
                    if r.is_none() {
                        log::warn!("ignoring a damaged build cache entry {}", path.display());
                        let _ = std::fs::remove_file(&path);
                    }
                    let _ = tx.send((id, r));
                    if let Some(c) = ctx {
                        c.request_repaint();
                    }
                });
                return;
            }
        }
        self.rebuild_now(tag, doc);
    }

    fn rebuild_now(&mut self, tag: usize, doc: &Document) {
        if self.inflight.is_some() || self.state == KernelState::Loading {
            self.queued.retain(|q| q.0 != tag);
            self.queued.push((tag, doc.clone()));
            return;
        }
        self.start(tag, doc.clone(), vec![]);
    }

    /// Tell the worker which features to skip: what builds these parts later (an export, a query, a drawing)
    /// must not run into them again.
    fn tell_bad(&mut self) {
        let bad: Vec<(FeatId, u64)> = self.crashed.iter().map(|c| (c.1, c.2)).collect();
        if bad != self.told_bad {
            self.send(&Request::KnownBad { features: bad.clone() });
            self.told_bad = bad;
        }
    }

    fn start_next(&mut self) {
        if self.inflight.is_none() && !self.queued.is_empty() {
            let (tag, d) = self.queued.remove(0);
            self.start(tag, d, vec![]);
        }
    }

    fn start(&mut self, tag: usize, doc: Document, mut skip: Vec<FeatId>) {
        self.crashed.retain(|(t, f, h, _)| *t != tag || fingerprint(&doc, *f) == Some(*h));
        let mut slow = vec![];
        for (t, f, _, s) in &self.crashed {
            if *t == tag && !skip.contains(f) {
                skip.push(*f);
            }
            if *t == tag && *s {
                slow.push(*f);
            }
        }
        self.tell_bad();
        let id = self.next_id;
        self.next_id += 1;
        self.inflight_key = if skip.is_empty() { self.cache_key(&doc) } else { 0 };
        // the worker has this very document from the Part Studio list: don't send (and parse) it again
        let doc_json = serde_json::to_string(&doc).unwrap_or_default();
        let known = self.studio_json.get(tag) == Some(&doc_json);
        let limit = self.limit.map_or(0, |l| l.as_secs());
        let line = serde_json::to_string(&Request::Rebuild { id, tag, doc: None, skip: skip.clone(), full: false, slow, limit }).unwrap_or_default();
        let line = if known { line } else { line.replacen("\"doc\":null", &format!("\"doc\":{doc_json}"), 1) };
        self.send_line(&line);
        self.inflight = Some((id, tag, doc, skip, None));
        self.state = KernelState::Busy;
        self.active_at = std::time::Instant::now();
    }

    pub fn project<V: Into<kernel::ProjReq>>(&mut self, tag: usize, key: String, doc: &Document, views: Vec<V>) {
        let id = self.next_id;
        self.next_id += 1;
        let views = views.into_iter().map(Into::into).collect();
        self.projecting.push((id, tag, key.clone()));
        self.send(&Request::Project { id, tag, key, doc: doc.clone(), views });
    }

    pub fn interference(&mut self, items: Vec<kernel::ClashItem>) {
        let id = self.start_job(true);
        self.send(&Request::Interference { id, items });
    }

    /// A new check or export: its id.
    fn start_job(&mut self, check: bool) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.jobs.push(Job { id, check, stage: String::new(), done: 0, total: 0, started: std::time::Instant::now(), cancelled: None });
        self.job_at = std::time::Instant::now();
        id
    }

    /// The interference check or export under way.
    pub fn job(&self) -> Option<&Job> {
        self.jobs.first()
    }

    /// Stop the check or export under way. It ends with the error "cancelled"; what was built for it is kept.
    pub fn cancel_job(&mut self) {
        if let Some(id) = self.jobs.first().map(|j| j.id) {
            self.cancel(|j| j.id == id);
        }
    }

    /// The rebuild in flight as a job, for `on_wait` (it can't be cancelled).
    fn building(&self) -> Option<Job> {
        let (_, _, doc, _, now) = self.inflight.as_ref()?;
        let at = now.and_then(|id| doc.index_of(id));
        let stage = match at {
            Some(i) => format!("Building {}", doc.features[i].name),
            None => "Building the parts".into(),
        };
        Some(Job { id: 0, check: false, stage, done: at.map_or(0, |i| i as i32 + 1), total: at.map_or(0, |_| doc.features.len() as i32), started: self.active_at, cancelled: None })
    }

    /// Whether an interference check is under way that hasn't been cancelled.
    pub fn checking(&self) -> bool {
        self.jobs.iter().any(|j| j.check && !j.cancelling())
    }

    /// Stop the interference checks asked for.
    pub fn cancel_checks(&mut self) {
        self.cancel(|j| j.check);
    }

    fn cancel(&mut self, which: impl Fn(&Job) -> bool) {
        let mut ids = vec![];
        for j in self.jobs.iter_mut().filter(|j| j.cancelled.is_none() && which(j)) {
            j.cancelled = Some(std::time::Instant::now());
            ids.push(j.id);
        }
        for id in ids {
            self.send(&Request::Cancel { id });
        }
    }

    fn job_done(&mut self, id: u64) {
        self.jobs.retain(|j| j.id != id);
    }

    pub fn export(&mut self, doc: &Document, format: &str, path: String) {
        let id = self.start_job(false);
        self.send(&Request::Export { id, doc: doc.clone(), format: format.into(), path: path.clone() });
        self.export = Some((id, path));
    }

    pub fn export_assembly(&mut self, items: Vec<kernel::AsmExportItem>, name: &str, path: String, single_body: bool) {
        let id = self.start_job(false);
        self.send(&Request::ExportAssembly { id, items, name: name.into(), path: path.clone(), single_body });
        self.export = Some((id, path));
    }

    /// Write each part to its own STEP file; the outcome is AsmExported with `marker` as the path.
    pub fn export_parts(&mut self, items: Vec<(kernel::AsmExportItem, String)>, marker: String) {
        let id = self.start_job(false);
        self.send(&Request::ExportParts { id, items });
        self.export = Some((id, marker));
    }

    /// Process worker messages; returns finished results.
    pub fn poll(&mut self) -> Vec<Outcome> {
        let mut out = vec![];
        // cached geometry read back
        while let Ok((id, r)) = self.cache_rx.try_recv() {
            let Some(i) = self.cache_pending.iter().position(|p| p.0 == id) else { continue };
            let (_, tag, _, doc) = self.cache_pending.remove(i);
            match r {
                Some(r) => out.push(Outcome::Rebuilt(tag, r)),
                None => self.rebuild_now(tag, &doc),
            }
        }
        loop {
            let ev = match &self.proc {
                Some(p) => match p.rx.try_recv() {
                    Ok(ev) => ev,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => Ev::Exited,
                },
                None => break,
            };
            match ev {
                Ev::Reply(Reply::Ready) => {
                    if self.state == KernelState::Loading {
                        self.state = KernelState::Ready;
                    }
                    self.start_next();
                }
                Ev::Reply(Reply::Progress { id, feature }) => {
                    if let Some(f) = &mut self.inflight {
                        if f.0 == id {
                            // 0: the features are done, the parts are being meshed
                            f.4 = (feature != 0).then_some(feature);
                            self.active_at = std::time::Instant::now();
                        }
                    }
                }
                Ev::Reply(Reply::Rebuilt { id, tag, mut result }) => {
                    if self.fill_meshes(&mut result) {
                        self.on_rebuilt(id, tag, result, &mut out);
                    } else if let Some((_, tag, doc, skip, _)) = self.inflight.as_ref().filter(|f| f.0 == id) {
                        // a mesh this side no longer has: the same rebuild again (resumed, so quick) with all of them
                        log::info!("Part Studio {tag}: asking the kernel for every mesh again");
                        let r = Request::Rebuild { id, tag: *tag, doc: Some(doc.clone()), skip: skip.clone(), full: true, slow: vec![], limit: 0 };
                        self.send(&r);
                    }
                }
                Ev::Reply(Reply::Projected { id, tag, key, views }) => {
                    self.projecting.retain(|p| p.0 != id);
                    out.push(Outcome::Projected(tag, key, views));
                }
                Ev::Reply(Reply::Interference { id, result }) => {
                    self.job_done(id);
                    out.push(Outcome::Interference(result));
                }
                Ev::Reply(Reply::JobProgress { id, stage, done, total }) => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                        (j.stage, j.done, j.total) = (stage, done, total);
                        self.job_at = std::time::Instant::now();
                    }
                }
                Ev::Reply(Reply::Queried { result, .. }) => out.push(Outcome::Queried(result)),
                Ev::Reply(Reply::Exported { id, error }) => {
                    self.job_done(id);
                    if let Some((eid, path)) = self.export.take() {
                        if eid == id {
                            out.push(Outcome::Exported(error, path));
                        }
                    }
                }
                Ev::Reply(Reply::AsmExported { id, result }) => {
                    self.job_done(id);
                    if let Some((eid, path)) = self.export.take() {
                        if eid == id {
                            out.push(Outcome::AsmExported(result, path));
                        }
                    }
                }
                Ev::Exited => {
                    self.on_exit(false, &mut out);
                    break;
                }
            }
        }
        // a cancelled check or export that doesn't stop by itself
        if self.jobs.first().and_then(|j| j.cancelled).is_some_and(|t| t.elapsed() > CANCEL_GRACE) {
            log::info!("the cancelled job didn't stop: restarting the kernel");
            self.on_exit(true, &mut out);
        }
        // a feature that has run longer than the limit: stop the worker and carry on without it
        if let (Some(limit), Some(f)) = (self.limit, &self.inflight) {
            if self.active_at.elapsed() > limit {
                log::warn!("feature {:?} of Part Studio {} took longer than {limit:?}: restarting the kernel", f.4, f.1);
                self.on_exit(true, &mut out);
            }
        }
        out
    }

    /// The worker exited (crashed), or is stopped here (`slow`: the feature running took too long). The
    /// rebuild in flight is tried again without the feature it was on, which stays skipped until it changes.
    fn on_exit(&mut self, slow: bool, out: &mut Vec<Outcome>) {
        if !slow {
            self.crashes += 1;
            self.streak += 1;
        }
        if let Some(mut p) = self.proc.take() {
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
        let secs = self.limit.map_or(0, |l| l.as_secs());
        let jobs = std::mem::take(&mut self.jobs);
        // stopped here for a cancelled job: nothing went wrong, and no feature is to blame
        let cancelled = slow && jobs.first().is_some_and(|j| j.cancelled.is_some());
        let what = if slow { format!("the kernel was stopped after {secs} s without finishing") } else { "the kernel crashed".to_string() };
        if let Some((_, path)) = self.export.take() {
            out.push(Outcome::Exported(Some(if cancelled { kernel::job::CANCELLED.into() } else { format!("{what} while exporting") }), path));
        }
        for _ in jobs.iter().filter(|j| j.check) {
            out.push(Outcome::Interference(Err(if cancelled { kernel::job::CANCELLED.into() } else { format!("{what} while checking for interference") })));
        }
        if self.querying.take().is_some() {
            out.push(Outcome::Queried(Err(format!("{what} during the query"))));
        }
        // (no views: they could not be made)
        for (_, tag, key) in std::mem::take(&mut self.projecting) {
            out.push(Outcome::Projected(tag, key, vec![]));
        }
        // (a stale request is not retried)
        let stale_before = self.stale_before;
        let retry = self.inflight.take().filter(|f| f.0 >= stale_before && !self.dropped.contains(&f.0));
        if self.streak > 50 {
            self.state = KernelState::Error;
            return;
        }
        self.state = KernelState::Loading;
        self.spawn();
        if let Some((_, tag, doc, mut skip, running)) = retry {
            // retry without the feature that crashed, unless a newer request is waiting
            match running {
                Some(f) if !cancelled => {
                    skip.push(f);
                    if let Some(h) = fingerprint(&doc, f) {
                        self.crashed.push((tag, f, h, slow));
                    }
                }
                // stopped after the features, while meshing: trying again would only take as long
                // (crashed there twice: it would again)
                None if !cancelled && (slow || self.after_features > 0) => {
                    self.after_features = 0;
                    let e = format!("{what} while meshing the parts of Part Studio {}", tag + 1);
                    log::error!("{e}");
                    self.failure = Some(e);
                    return;
                }
                None if !cancelled => self.after_features += 1,
                _ => {}
            }
            let newer = self.queued.iter().position(|q| q.0 == tag).map(|i| self.queued.remove(i).1);
            match newer {
                Some(d) => self.start(tag, d, vec![]),
                None => self.start(tag, doc, skip),
            }
        }
    }
}

/// A hash of feature `id` with everything it can depend on: the variables, configurations,
/// units and every feature up to it. `None` when the feature is gone.
pub(crate) fn fingerprint(doc: &Document, id: FeatId) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let i = doc.index_of(id)?;
    let json = serde_json::to_string(&(&doc.variables, &doc.configs, doc.active_config, &doc.units, &doc.features[..=i], &doc.custom_features)).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    json.hash(&mut h);
    Some(h.finish())
}

impl KernelClient {
    fn wait_for<T>(&mut self, mut pick: impl FnMut(Outcome) -> Option<T>) -> Result<T, String> {
        let start = std::time::Instant::now();
        // RCAD_KERNEL_TIMEOUT (seconds): the phone app's background builds allow longer, for a first
        // import of a big STEP file. A rebuild counts from its last progress (each feature has its own
        // limit, `feature_limit`), so a long Part Studio that keeps going is not cut off.
        let limit = std::env::var("RCAD_KERNEL_TIMEOUT").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|&v| v > 0).unwrap_or(600);
        self.failure = None;
        loop {
            for o in self.poll() {
                if let Some(t) = pick(o) {
                    return Ok(t);
                }
            }
            if let Some(e) = self.failure.take() {
                return Err(e);
            }
            if self.state == KernelState::Error {
                return Err("the modelling kernel keeps crashing".into());
            }
            // (an interference check or export, too, counts from when it last got somewhere)
            // (a feature may have been given longer than that, or as long as it takes)
            let limit = match self.limit {
                _ if self.inflight.is_none() => limit,
                Some(l) => limit.max(l.as_secs() + 60),
                None => u64::MAX,
            };
            let since = if self.inflight.is_some() { start.max(self.active_at) } else if !self.jobs.is_empty() { start.max(self.job_at) } else { start };
            if self.on_wait.is_some() {
                let now = self.jobs.first().cloned().or_else(|| self.building());
                if let (Some(j), Some(f)) = (now, self.on_wait.as_mut()) {
                    // (a build can't be cancelled: the document would no longer match what is built)
                    if f(&j) {
                        self.cancel_job();
                    }
                }
            }
            if since.elapsed() > std::time::Duration::from_secs(limit) {
                // stop it, so that the next request doesn't wait behind this one
                let mut out = vec![];
                self.on_exit(true, &mut out);
                self.failure = None;
                return Err(format!("the kernel timed out after {limit} s and was restarted"));
            }
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    }

    /// Rebuild and wait for the result.
    pub fn rebuild_blocking(&mut self, tag: usize, doc: &Document) -> Result<RebuildResult, String> {
        self.rebuild(tag, doc);
        self.wait_for(|o| match o {
            Outcome::Rebuilt(t, r) if t == tag => Some(r),
            _ => None,
        })
    }

    pub fn export_blocking(&mut self, doc: &Document, format: &str, path: String) -> Result<(), String> {
        self.export(doc, format, path);
        self.wait_for(|o| match o {
            Outcome::Exported(err, _) => Some(err),
            _ => None,
        })?
        .map_or(Ok(()), Err)
    }

    pub fn export_assembly_blocking(&mut self, items: Vec<kernel::AsmExportItem>, name: &str, path: String, single_body: bool) -> Result<Option<String>, String> {
        self.export_assembly(items, name, path, single_body);
        self.wait_for(|o| match o {
            Outcome::AsmExported(r, _) => Some(r),
            Outcome::Exported(Some(e), _) => Some(Err(e)),
            _ => None,
        })?
    }

    pub fn interference_blocking(&mut self, items: Vec<kernel::ClashItem>) -> Result<kernel::Clashes, String> {
        self.interference(items);
        self.wait_for(|o| match o {
            Outcome::Interference(r) => Some(r),
            _ => None,
        })?
    }

    /// A geometry query on `doc`'s solids (see `agent::query::run`), waited for.
    pub fn query_blocking(&mut self, doc: &Document, query: serde_json::Value) -> Result<serde_json::Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.querying = Some(id);
        self.send(&Request::Query { id, doc: doc.clone(), query });
        let r = self.wait_for(|o| match o {
            Outcome::Queried(r) => Some(r),
            _ => None,
        });
        self.querying = None;
        r?
    }

    pub fn project_blocking<V: Into<kernel::ProjReq>>(&mut self, tag: usize, key: &str, doc: &Document, views: Vec<V>) -> Result<Vec<kernel::ProjView>, String> {
        let none = views.is_empty();
        self.project(tag, key.to_string(), doc, views);
        self.wait_for(|o| match o {
            Outcome::Projected(t, k, v) if t == tag && k == key => Some(v),
            _ => None,
        })
        .and_then(|v| if v.is_empty() && !none { Err("the kernel crashed while drawing the views".into()) } else { Ok(v) })
    }
}

impl Drop for KernelClient {
    fn drop(&mut self) {
        if let Some(p) = &mut self.proc {
            let _ = p.child.kill();
            // reaped, not left a zombie (`rcad mcp` exec'ing a new build of itself keeps its children)
            let _ = p.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> KernelClient {
        let mut k = KernelClient::idle(None);
        k.state = KernelState::Ready;
        k
    }

    #[test]
    fn stale_rebuilds_are_dropped() {
        let mut k = client();
        let doc = Document::default();
        k.rebuild(2, &doc); // in flight (id 1)
        k.rebuild(1, &doc); // queued
        let id = k.inflight.as_ref().unwrap().0;
        // another document is opened: what was asked for before no longer applies
        k.invalidate();
        assert!(k.queued.is_empty());
        let mut out = vec![];
        k.on_rebuilt(id, 2, RebuildResult::default(), &mut out);
        assert!(out.is_empty(), "a stale result must not be applied");
        assert!(k.inflight.is_none());
        // a request made afterwards comes through
        k.rebuild(0, &doc);
        let id = k.inflight.as_ref().unwrap().0;
        k.on_rebuilt(id, 0, RebuildResult::default(), &mut out);
        assert!(matches!(out.as_slice(), [Outcome::Rebuilt(0, _)]));
    }

    /// Meshes sent before come as stubs and are filled from the copy kept here; a stub of a mesh this side
    /// doesn't have makes the reply incomplete (the rebuild is then asked for again in full).
    #[test]
    fn stubs_are_filled_from_meshes_sent_before() {
        let mut k = client();
        let full = kernel::BodyMesh { serial: 7, positions: vec![1.0, 2.0, 3.0], indices: vec![0, 0, 0], ..Default::default() };
        let mut first = RebuildResult::default();
        first.bodies.push(full.clone());
        assert!(k.fill_meshes(&mut first));
        let mut stub = full.clone();
        stub.to_stub();
        stub.name = "Part 2".into();
        let mut again = RebuildResult::default();
        again.bodies.push(stub.clone());
        assert!(k.fill_meshes(&mut again));
        assert_eq!(again.bodies[0].positions, full.positions);
        assert!(!again.bodies[0].stub);
        assert_eq!(again.bodies[0].name, "Part 2", "the stub's own fields stay");
        let mut unknown = RebuildResult::default();
        stub.serial = 8;
        unknown.bodies.push(stub);
        assert!(!k.fill_meshes(&mut unknown));
    }

    #[test]
    fn cached_geometry_replaces_a_rebuild() {
        let dir = std::env::temp_dir().join(format!("rcad-worker-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut k = client();
        let old = Document::default();
        let mut doc = Document::default();
        doc.variables.push(crate::doc::Variable { name: "w".into(), expr: "5".into() });
        // an older version of studio 0 is being built when the cached one is asked for
        k.rebuild(0, &old);
        let old_id = k.inflight.as_ref().unwrap().0;
        let mut cached = RebuildResult::default();
        cached.bodies.push(kernel::BodyMesh { name: "From the cache".into(), ..Default::default() });
        cached.key = k.cache_key(&doc);
        crate::build_cache::store_now(&dir, &cached).unwrap();
        k.cache_dirs = vec![dir.clone()];
        k.rebuild(0, &doc);
        assert!(k.inflight.is_some() && k.cache_pending.len() == 1, "read from the cache, not queued");
        let mut out = vec![];
        let start = std::time::Instant::now();
        while out.is_empty() && start.elapsed() < std::time::Duration::from_secs(10) {
            out = k.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        match out.as_slice() {
            [Outcome::Rebuilt(0, r)] => {
                assert_eq!(r.bodies[0].name, "From the cache");
                assert_eq!(r.key, cached.key);
            }
            _ => panic!("expected the cached result"),
        }
        // the older build finishing afterwards must not replace it
        let mut late = vec![];
        k.on_rebuilt(old_id, 0, RebuildResult::default(), &mut late);
        assert!(late.is_empty());
        // a document the cache doesn't have goes to the kernel, and its result gets its key
        let mut other = doc.clone();
        other.variables[0].expr = "6".into();
        k.rebuild(0, &other);
        let id = k.inflight.as_ref().unwrap().0;
        k.on_rebuilt(id, 0, RebuildResult::default(), &mut late);
        assert!(matches!(late.as_slice(), [Outcome::Rebuilt(0, r)] if r.key == crate::build_cache::key(&other, String::new)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
