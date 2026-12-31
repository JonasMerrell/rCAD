//! `rcad chat`: one request to Claude about a saved document, with no window. The rCAD phone app
//! uses it through the netdash service (capture/receiver): the phone sends a request, netdash runs
//! this, and the answer streams back as it arrives.
//!
//! It is the editor's chat panel without the panel: the same worker, tools, instructions and
//! sign-ins (`claude.json`, normally Claude Code with the user's own login), and the chat is saved
//! in the document's `.rcad-chats/` exactly as the panel saves it, so a conversation started on
//! the phone continues in the editor and the other way round.
//!
//! Output is one JSON object per line on stdout:
//!
//! ```text
//! {"type":"chat","id":"…"}                       the chat this request belongs to (first line)
//! {"type":"text","text":"…"}                      Claude's reply, in pieces
//! {"type":"thinking","text":"…"}
//! {"type":"tool_start","name":"…","detail":"…"}
//! {"type":"tool_done","ok":true,"summary":"…","image":"<base64 png>"}   image only for renders
//! {"type":"notice","text":"…"}
//! {"type":"rewind"}                               drop the text since the last "attempt": it is sent again
//! {"type":"attempt"}
//! {"type":"saved","path":"…"}                     the document was written with Claude's changes
//!                                                  (then, in a git project, a notice with what was committed and synced)
//! {"type":"saved","path":"…","copy":true}         they went to a new document at `path` instead, see below; a notice says so
//! {"type":"done","error":null}                    always last
//! ```
//!
//! A line `stop` on stdin stops the request (what it changed so far is still saved).
//!
//! When something else wrote the document while Claude worked (a save from a computer, a git sync,
//! another chat), that version stays and Claude's goes to a new document beside it, `<name> (Claude).json`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Value};

use crate::claude::{self, Auth, FromWorker, ToWorker};
use crate::claude_chats::{self, Line};
use crate::disk_files::{DiskFiles, Replace, SaveError};

const USAGE: &str =
    "usage: rcad chat --doc part.json [--chat ID] [--studio N] [--auth claude-code|api-key|console|gemini|codex|antigravity] [--model M] [--effort E] [--no-delegate] [--image picture.png|photo.jpg]… [--context-file F] (--prompt TEXT | --prompt-file F)";

struct Args {
    doc: PathBuf,
    chat: Option<String>,
    studio: usize,
    prompt: String,
    auth: Option<Auth>,
    model: Option<String>,
    effort: Option<String>,
    no_delegate: bool,
    /// A picture sent with the request (a pencil drawing, a photo), PNG.
    /// Pictures for the request (repeat --image): photos from the phone, a drawing.
    images: Vec<Vec<u8>>,
    /// What Claude is told about where the request comes from, instead of the phone app's note.
    context: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut doc, mut chat, mut studio, mut prompt, mut auth, mut model, mut effort, mut no_delegate) = (None, None, 0, None, None, None, None, false);
    let mut images = vec![];
    let mut context_text = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--doc" => doc = Some(PathBuf::from(val()?)),
            "--chat" => chat = Some(val()?).filter(|c| !c.is_empty()),
            "--studio" => studio = val()?.parse().map_err(|_| "--studio takes a number")?,
            "--prompt" => prompt = Some(val()?),
            "--prompt-file" => {
                let p = val()?;
                prompt = Some(std::fs::read_to_string(&p).map_err(|e| format!("can't read {p}: {e}"))?);
            }
            "--auth" => {
                auth = Some(match val()?.as_str() {
                    "claude-code" | "claude_code" => Auth::ClaudeCode,
                    "api-key" | "api_key" | "api" => Auth::ApiKey,
                    "console" => Auth::Console,
                    // the Gemini or Codex CLI on this computer, with its own sign-in
                    "gemini" => Auth::Gemini,
                    "codex" => Auth::Codex,
                    "antigravity" | "agy" => Auth::Antigravity,
                    o => return Err(format!("unknown --auth {o}")),
                })
            }
            "--model" => model = Some(val()?),
            "--effort" => effort = Some(val()?),
            "--no-delegate" => no_delegate = true,
            "--context-file" => {
                let p = val()?;
                context_text = Some(std::fs::read_to_string(&p).map_err(|e| format!("can't read {p}: {e}"))?);
            }
            "--image" => {
                let p = val()?;
                images.push(std::fs::read(&p).map_err(|e| format!("can't read {p}: {e}"))?);
            }
            o => return Err(format!("unknown option {o}")),
        }
    }
    let doc = doc.ok_or("give --doc")?;
    let prompt = prompt.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).ok_or("give --prompt or --prompt-file")?;
    Ok(Args { doc, chat, studio, prompt, auth, model, effort, no_delegate, images, context: context_text })
}

fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// What Claude is told about where the request comes from (the panel sends the open tab and the selection).
fn context(doc: &std::path::Path, ws: &crate::workspace::Workspace, studio: usize) -> String {
    let name = ws.studios.get(studio).map(|s| s.name.as_str()).unwrap_or("");
    let units = ws.studios.get(studio).map(|s| s.doc.units.label()).unwrap_or("mm");
    format!(
        "Open tab: Part Studio {studio} \"{name}\"\nUnits: {units}\nDocument file: {}\nSelected: nothing\nThe user is on the rCAD phone app: they read your reply on a small screen and see the model in its 3D viewer once you finish, so keep replies short. They can't pick geometry or see renders larger than a thumbnail.",
        doc.display()
    )
}

/// Where Claude's changes went.
struct Put {
    path: PathBuf,
    /// Not the document: a new one.
    copy: bool,
    note: Option<String>,
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Write `json` to the document, unless it isn't what `disk` has of it any more: then to a new
/// document beside it. `doc` follows a project that was moved meanwhile. `who` made the changes.
fn put(doc: &mut PathBuf, disk: &mut DiskFiles, json: &[u8], who: &str) -> Result<Put, String> {
    let mut tries = 0;
    let again = |tries: &mut i32| {
        *tries += 1;
        std::thread::sleep(Duration::from_millis(100));
        *tries <= 10
    };
    let mut note = None;
    let failed = loop {
        if !doc.exists() {
            let folder = doc.parent().unwrap_or(Path::new(".")).to_path_buf();
            if let Some(now) = crate::serve::moved_to(doc) {
                disk.moved(doc, &now);
                *doc = now;
            } else if again(&mut tries) {
                continue; // being replaced, or moved: where a project went is written down right after
            } else {
                let _ = std::fs::create_dir_all(&folder);
                note = Some(format!("“{}” was deleted, renamed or moved while {who} was working. It was saved again, with {who}'s changes, as {}.", stem(doc), doc.display()));
            }
        }
        match disk.save(doc, json, &Replace::KnownAnywhere) {
            Ok(()) => return Ok(Put { path: doc.clone(), copy: false, note }),
            Err(SaveError::Changed(_)) => break None,
            // moved just now
            Err(SaveError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound && again(&mut tries) => {}
            Err(SaveError::Io(e)) => break Some(e),
        }
    };
    let name = stem(doc);
    let (path, beside) = keep_copy(doc, json, who).map_err(|e| match &failed {
        Some(f) => format!("{}“{name}”: it could not be written ({f}). {who}'s changes are lost: they could not be saved elsewhere either ({e}).", claude_chats::LEFT_OUT),
        None => format!("{}“{name}”: something else changed it while {who} was working, and that version was kept. {who}'s changes are lost: they could not be saved as a copy ({e}).", claude_chats::LEFT_OUT),
    })?;
    let place = if beside { format!("a new document beside it, “{}”", stem(&path)) } else { format!("{} on the computer rCAD ran on", path.display()) };
    let note = match failed {
        Some(e) => format!("{}“{name}”: it could not be written ({e}). {who}'s version is in {place}.", claude_chats::LEFT_OUT),
        None => format!(
            "{}“{name}”: something else changed it while {who} was working (a save from a computer, for example), and that version was kept. {who}'s version is in {place}. To have these changes in “{name}” too, ask for them again.",
            claude_chats::LEFT_OUT
        ),
    };
    Ok(Put { path, copy: true, note: Some(note) })
}

/// Keep `json` in a new file: `<name> (Claude).json`, `(Claude 2)`, … beside `doc`, or, where that
/// can't be written, in the user's own folder. The file, and whether it is beside.
fn keep_copy(doc: &Path, json: &[u8], who: &str) -> Result<(PathBuf, bool), String> {
    let new_in = |dir: &Path| -> std::io::Result<PathBuf> {
        // (a file name has at most 255 bytes)
        let mut name = stem(doc);
        while name.len() > 220 {
            name.pop();
        }
        let mut n = 1;
        let to = loop {
            let to = dir.join(if n == 1 { format!("{name} ({who}).json") } else { format!("{name} ({who} {n}).json") });
            // taken at once: another chat may be looking for a name too
            match std::fs::File::options().write(true).create_new(true).open(&to) {
                Ok(_) => break to,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e),
            }
        };
        if let Ok(m) = std::fs::metadata(doc) {
            let _ = std::fs::set_permissions(&to, m.permissions());
        }
        crate::session::write_atomic(&to, json).inspect_err(|_| {
            let _ = std::fs::remove_file(&to);
        })?;
        Ok(to)
    };
    let e = match new_in(doc.parent().unwrap_or(Path::new("."))) {
        Ok(p) => return Ok((p, true)),
        Err(e) => e,
    };
    let own = crate::build_cache::user_dir().and_then(|d| Some(d.parent()?.join("kept"))).ok_or_else(|| e.to_string())?;
    std::fs::create_dir_all(&own).and_then(|_| new_in(&own)).map(|p| (p, false)).map_err(|e2| format!("{e}; {}: {e2}", own.display()))
}

pub fn main(args: &[String]) -> i32 {
    let a = match parse(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let mut doc = std::fs::canonicalize(&a.doc).unwrap_or(a.doc.clone());
    // a project on GitHub: bring in what was pushed from elsewhere before Claude starts
    let pulled = crate::github_cli::pull_first(&doc);
    let ws_text = match std::fs::read_to_string(&doc) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("can't open {}: {e}", doc.display());
            return 1;
        }
    };
    let mut disk = DiskFiles::default();
    disk.had(&doc, ws_text.as_bytes());
    let ws = match crate::workspace::Workspace::from_json(&ws_text) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("can't open {}: {e}", doc.display());
            return 1;
        }
    };
    let studio = a.studio.min(ws.studios.len().saturating_sub(1));
    let mut settings = claude::load_settings();
    // the phone has no sign-in of its own: by default the computer's Claude Code login does the work
    settings.auth = a.auth.unwrap_or(Auth::ClaudeCode);
    if let Some(m) = &a.model {
        // --model is the model of the backend in use (empty: the CLI's own default)
        match settings.auth {
            Auth::Gemini => settings.gemini_model = m.clone(),
            Auth::Codex => settings.codex_model = m.clone(),
            Auth::Antigravity => settings.antigravity_model = m.clone(),
            _ => settings.model = m.clone(),
        }
    }
    if let Some(e) = &a.effort {
        settings.effort = e.clone();
    }
    if a.no_delegate {
        settings.delegate = false;
    }

    // the chat to continue, or a new one
    let (mut meta, mut ctx) = match &a.chat {
        Some(id) => match claude_chats::load(&doc, id) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("can't open chat {id}: {e}");
                return 1;
            }
        },
        None => {
            let t = claude_chats::now();
            let m = claude_chats::Meta {
                format: 0,
                id: claude_chats::new_id(),
                document: String::new(),
                title: String::new(),
                created: t,
                updated: t,
                model: settings.model.clone(),
                lines: vec![],
            };
            (m, claude_chats::Context::default())
        }
    };
    meta.model = settings.model.clone();
    let asked = settings.model.clone();
    emit(json!({"type": "chat", "id": meta.id}));
    if let Some(t) = pulled {
        emit(json!({"type": "notice", "text": t}));
    }

    let worker = claude::Worker::start(egui::Context::default());
    if a.chat.is_some() {
        let recap = Some(claude_chats::recap(&meta.lines)).filter(|r| !r.is_empty());
        let _ = worker.tx.send(ToWorker::Load { messages: ctx.messages.clone(), cc_session: ctx.claude_code_session.clone(), planned: ctx.planned, recap });
    }
    // `stop` on stdin stops the request
    let stop = worker.stop.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.trim() == "stop" {
                stop.store(true, Ordering::Relaxed);
            }
        }
    });
    // the saved chat (and the editor's panel) says photos came with the request
    let left_out = claude_chats::left_out(&meta.lines);
    let n = a.images.len();
    let shown = if n == 0 { a.prompt.clone() } else { format!("{}\n[{n} photo{} attached]", a.prompt, if n == 1 { "" } else { "s" }) };
    meta.lines.push(Line::User { text: shown });
    let mut ctx_text = match &a.context {
        // a plugin's request (`plugin` agent): it says where it comes from itself
        Some(c) => format!("Open tab: Part Studio {studio}\nDocument file: {}\n{c}", doc.display()),
        None => context(&doc, &ws, studio),
    };
    if let Some(t) = left_out {
        ctx_text.push('\n');
        ctx_text.push_str(&t);
    }
    if n > 0 && a.context.is_none() {
        ctx_text.push_str(&format!(
            "\nThe user attached {n} photo{} from their phone (shown with the request) as reference: use them for shapes, proportions and features. Sizes in a photo are only a guide unless the user gives dimensions or a known reference is in the shot.",
            if n == 1 { "" } else { "s" }
        ));
    }
    let who = settings.assistant();
    let _ = worker.tx.send(ToWorker::Turn { text: a.prompt.clone(), context: ctx_text, ws: ws_text.clone(), studio, settings, images: a.images.clone() });

    let mut changed: Option<String> = None;
    // where the request now being sent started, to drop its text when it is sent again
    let mut attempt = (meta.lines.len(), None::<usize>);
    let error = loop {
        let Ok(ev) = worker.rx.recv() else { break Some("the chat worker stopped".to_string()) };
        match ev {
            FromWorker::Text(t) => {
                emit(json!({"type": "text", "text": t}));
                match meta.lines.last_mut() {
                    Some(Line::Assistant { text }) => text.push_str(&t),
                    _ => meta.lines.push(Line::Assistant { text: t }),
                }
            }
            FromWorker::Thinking(t) => {
                emit(json!({"type": "thinking", "text": t}));
                match meta.lines.last_mut() {
                    Some(Line::Thinking { text }) => text.push_str(&t),
                    _ => meta.lines.push(Line::Thinking { text: t }),
                }
            }
            FromWorker::ToolStart { name, detail } => {
                emit(json!({"type": "tool_start", "name": name, "detail": detail}));
                meta.lines.push(Line::Tool { name, detail, ok: None, summary: String::new() });
            }
            FromWorker::ToolDone { ok, summary, image } => {
                let mut v = json!({"type": "tool_done", "ok": ok, "summary": summary});
                if let Some(png) = image {
                    v["image"] = json!(base64::engine::general_purpose::STANDARD.encode(png));
                }
                emit(v);
                if let Some(Line::Tool { ok: o, summary: s, .. }) = meta.lines.iter_mut().rev().find(|l| matches!(l, Line::Tool { ok: None, .. })) {
                    *o = Some(ok);
                    *s = summary;
                }
            }
            FromWorker::Workspace { json, .. } => changed = Some(json),
            FromWorker::Notice(t) => {
                emit(json!({"type": "notice", "text": t}));
                meta.lines.push(Line::Notice { text: t, error: false });
            }
            FromWorker::Attempt => {
                emit(json!({"type": "attempt"}));
                let last = match meta.lines.last() {
                    Some(Line::Assistant { text } | Line::Thinking { text }) => Some(text.len()),
                    _ => None,
                };
                attempt = (meta.lines.len(), last);
            }
            FromWorker::Rewind => {
                emit(json!({"type": "rewind"}));
                let (n, last) = attempt;
                meta.lines.truncate(n);
                if let (Some(len), Some(Line::Assistant { text } | Line::Thinking { text })) = (last, meta.lines.last_mut()) {
                    text.truncate(len);
                }
            }
            FromWorker::State { messages, cc_session, planned } => {
                ctx.messages = messages;
                ctx.claude_code_session = cc_session;
                ctx.planned = planned;
            }
            FromWorker::Done { error } => break error,
        }
    };
    // the version the request went to
    meta.model = claude::models::used(&asked);
    if let Some(e) = &error {
        meta.lines.push(Line::Notice { text: e.clone(), error: true });
    }
    // Claude's changes go into the document file (also those made before a stop or an error)
    let mut code = if error.is_some() { 1 } else { 0 };
    let mut saved = None;
    if let Some(json) = changed.filter(|j| *j != ws_text) {
        let note = match put(&mut doc, &mut disk, json.as_bytes(), who) {
            Ok(p) => {
                let mut v = json!({"type": "saved", "path": p.path.display().to_string()});
                if p.copy {
                    v["copy"] = json!(true);
                    code = 1;
                }
                emit(v);
                saved = Some(p.path);
                p.note
            }
            Err(e) => {
                code = 1;
                Some(e)
            }
        };
        if let Some(t) = note {
            emit(json!({"type": "notice", "text": t, "error": true}));
            meta.lines.push(Line::Notice { text: t, error: true });
        }
    }
    if let Err(e) = claude_chats::save(&doc, &mut meta, &ctx) {
        emit(json!({"type": "notice", "text": format!("Could not save this chat: {e}")}));
    }
    if let Some(saved) = saved {
        // as the editor does after a save: commit (when the project commits on save), then sync
        let ask: String = a.prompt.lines().next().unwrap_or("").chars().take(100).collect();
        let r = crate::github_cli::commit_and_sync(&saved, Some(&format!("From a Claude chat on the rCAD phone app: {ask}")));
        let mut parts = vec![];
        if let Some(c) = r["committed"].as_str() {
            parts.push(format!("Committed “{c}”"));
        }
        if let Some(s) = r["synced"].as_str() {
            parts.push(s.to_string());
        }
        if !r["diverged"].is_null() {
            parts.push("GitHub has other changes to this project that can't be combined with these: sync it from the menu to pick one".into());
        }
        if let Some(e) = r["error"].as_str() {
            parts.push(format!("Could not {}", e.trim_start_matches("could not ")));
        }
        if !parts.is_empty() {
            emit(json!({"type": "notice", "text": parts.join(" · "), "git": r}));
        }
    }
    emit(json!({"type": "done", "error": error}));
    code
}
