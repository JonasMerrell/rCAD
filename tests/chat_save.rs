//! `rcad chat` saving its document while something else changes it, end to end: the real program
//! against a stand-in for the Messages API on this computer.
#![cfg(feature = "claude")]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

fn exe() -> String {
    // (another build, to see what it did)
    std::env::var("RCAD_TEST_EXE").unwrap_or_else(|_| env!("CARGO_BIN_EXE_rcad").into())
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rcad-chat-save-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("projects/Bracket")).unwrap();
    std::fs::canonicalize(d).unwrap()
}

/// An API that has the model set a variable, then, after `meanwhile`, say it is done. Its address
/// and the requests it got.
fn api(var: &'static str, meanwhile: impl Fn() + Send + 'static) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let (mut buf, mut chunk) = (vec![], [0u8; 65536]);
            // (null for a request without a body: the list of models)
            let body: Value = loop {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let Some(h) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&buf[..h]).to_lowercase();
                if head.starts_with("get ") {
                    break Value::Null;
                }
                let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok()).unwrap();
                if buf.len() >= h + 4 + len {
                    break serde_json::from_slice(&buf[h + 4..h + 4 + len]).unwrap();
                }
            };
            if body.is_null() {
                let _ = write!(conn, "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                continue;
            }
            let answered = body["messages"].as_array().unwrap().last().unwrap().to_string().contains("tool_result");
            log.lock().unwrap().push(body);
            let mut ev = vec![json!({"type": "message_start", "message": {"role": "assistant", "content": [], "usage": {}}})];
            if answered {
                meanwhile();
                ev.push(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
                ev.push(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Done."}}));
            } else {
                let id = format!("t{}", log.lock().unwrap().len());
                ev.push(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": id, "name": "set_variable", "input": {}}}));
                ev.push(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": json!({"name": var, "expr": "40"}).to_string()}}));
            }
            ev.push(json!({"type": "content_block_stop", "index": 0}));
            ev.push(json!({"type": "message_delta", "delta": {"stop_reason": if answered { "end_turn" } else { "tool_use" }}, "usage": {}}));
            ev.push(json!({"type": "message_stop"}));
            let sse: String = ev.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect();
            let _ = write!(conn, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{sse}");
        }
    });
    (base, seen)
}

/// `rcad` with nothing of this user's: its own settings, cache and git identity, and no sign-ins.
fn rcad(dir: &Path) -> Command {
    let mut c = Command::new(exe());
    c.current_dir(dir).env("HOME", dir).env("USERPROFILE", dir).env("XDG_CONFIG_HOME", dir.join("config")).env("XDG_CACHE_HOME", dir.join("cache"));
    c.env("GIT_CONFIG_GLOBAL", dir.join("gitconfig")).env("GIT_CONFIG_NOSYSTEM", "1");
    for k in ["RCAD_BUILD_CACHE", "GITHUB_TOKEN", "GH_TOKEN", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        c.env_remove(k);
    }
    c
}

fn chat_command(dir: &Path, doc: &Path, api: &str, more: &[&str]) -> Command {
    let mut c = rcad(dir);
    c.env("ANTHROPIC_BASE_URL", api).env("ANTHROPIC_API_KEY", "test");
    c.args(["chat", "--auth", "api-key", "--no-delegate", "--prompt", "add a width", "--doc"]).arg(doc).args(more);
    c.stdin(Stdio::null());
    c
}

fn events(out: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(out).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn chat(dir: &Path, doc: &Path, api: &str, more: &[&str]) -> Vec<Value> {
    let o = chat_command(dir, doc, api, more).output().unwrap();
    let ev = events(&o.stdout);
    assert_eq!(ev.last().map(|e| &e["type"]), Some(&json!("done")), "{ev:?} {}", String::from_utf8_lossy(&o.stderr));
    // what the phone app (1.1) knows
    for e in &ev {
        assert!(["chat", "text", "thinking", "tool_start", "tool_done", "notice", "rewind", "attempt", "saved", "done"].contains(&e["type"].as_str().unwrap()), "{e}");
    }
    ev
}

fn of<'a>(ev: &'a [Value], kind: &str) -> Vec<&'a Value> {
    ev.iter().filter(|e| e["type"] == kind).collect()
}

/// The document's variables.
fn vars(doc: &Path) -> Vec<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(doc).unwrap_or_else(|e| panic!("{}: {e}", doc.display()))).unwrap();
    v["studios"][0]["doc"]["variables"].as_array().map(|a| a.iter().map(|x| x["name"].as_str().unwrap().into()).collect()).unwrap_or_default()
}

/// A document with one variable, `old`.
fn document(dir: &Path) -> PathBuf {
    let p = dir.join("projects/Bracket/Bracket.json");
    let script = dir.join("make.json");
    let steps = json!([{"tool": "new_document", "args": {}}, {"tool": "set_variable", "args": {"name": "old", "expr": "1"}}, {"tool": "save_document", "args": {"path": p}}]);
    std::fs::write(&script, steps.to_string()).unwrap();
    assert!(rcad(dir).arg("run").arg(&script).output().unwrap().status.success());
    assert_eq!(vars(&p), ["old"]);
    p
}

/// What a save from a computer leaves in the file: `old` is called `pc` there.
fn edit(doc: &Path) {
    let t = std::fs::read_to_string(doc).unwrap();
    let tmp = doc.with_extension("tmp");
    std::fs::write(&tmp, t.replace("\"old\"", "\"pc\"")).unwrap();
    std::fs::rename(&tmp, doc).unwrap();
}

/// The files in a folder, without rCAD's own (hidden) ones.
fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n != ".rcad-chats" && n != ".rcad-cache" && n != ".git").collect();
    v.sort();
    v
}

fn saved_chat(doc: &Path, ev: &[Value]) -> String {
    std::fs::read_to_string(doc.with_file_name(".rcad-chats").join(format!("{}.json", ev[0]["id"].as_str().unwrap()))).unwrap()
}

#[test]
fn a_save_from_elsewhere_meanwhile_is_kept_and_so_is_claudes_version() {
    let dir = scratch("changed");
    let doc = document(&dir);
    let d = doc.clone();
    let (base, seen) = api("w", move || edit(&d));
    let ev = chat(&dir, &doc, &base, &[]);
    let theirs = std::fs::read(&doc).unwrap();
    assert_eq!(vars(&doc), ["pc"]);
    let copy = doc.with_file_name("Bracket (Claude).json");
    assert_eq!(vars(&copy), ["old", "w"]);
    let saved = of(&ev, "saved");
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0]["path"].as_str(), &saved[0]["copy"]), (copy.to_str(), &json!(true)));
    let note = of(&ev, "notice").last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(note.contains("“Bracket”") && note.contains("“Bracket (Claude)”") && note.contains("that version was kept"), "{note}");
    // the chat has it too, for when it is opened again
    let kept = saved_chat(&doc, &ev);
    assert!(kept.contains("“Bracket (Claude)”") && kept.contains("Done."), "{kept}");

    // going on in that chat: Claude hears that its change isn't there; that request saves as ever
    seen.lock().unwrap().clear();
    let id = ev[0]["id"].as_str().unwrap();
    let (base2, seen2) = api("w2", || ());
    let ev = chat(&dir, &doc, &base2, &["--chat", id]);
    assert_eq!(vars(&doc), ["pc", "w2"]);
    assert_ne!(std::fs::read(&doc).unwrap(), theirs);
    assert!(of(&ev, "notice").is_empty(), "{ev:?}");
    let told = |r: &Value| r["messages"].as_array().unwrap().last().unwrap().to_string().contains("are not in this document");
    assert!(told(&seen2.lock().unwrap()[0]));
    let (base3, seen3) = api("w3", || ());
    chat(&dir, &doc, &base3, &["--chat", id]);
    assert!(!told(&seen3.lock().unwrap()[0]), "said once");

    // again: the copies don't replace each other
    let d = doc.clone();
    std::fs::write(&doc, std::fs::read_to_string(&doc).unwrap().replace("\"pc\"", "\"old\"")).unwrap();
    let (base, _) = api("w4", move || edit(&d));
    chat(&dir, &doc, &base, &[]);
    assert_eq!(files(doc.parent().unwrap()), ["Bracket (Claude 2).json", "Bracket (Claude).json", "Bracket.json"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_document_nobody_changed_is_saved_as_before() {
    let dir = scratch("plain");
    let doc = document(&dir);
    let d = doc.clone();
    // (touched, and its line ends rewritten: not a change)
    let (base, _) = api("w", move || std::fs::write(&d, std::fs::read_to_string(&d).unwrap().replace('\n', "\r\n")).unwrap());
    let ev = chat(&dir, &doc, &base, &[]);
    assert_eq!(vars(&doc), ["old", "w"]);
    assert_eq!(of(&ev, "saved"), [&json!({"type": "saved", "path": doc.to_str().unwrap()})]);
    assert!(of(&ev, "notice").is_empty(), "{ev:?}");
    assert_eq!(files(doc.parent().unwrap()), ["Bracket.json"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_deleted_or_moved_document_does_not_take_claudes_work_with_it() {
    let dir = scratch("gone");
    let doc = document(&dir);
    let d = doc.clone();
    let (base, _) = api("w", move || std::fs::remove_file(&d).unwrap());
    let ev = chat(&dir, &doc, &base, &[]);
    assert_eq!(vars(&doc), ["old", "w"]);
    assert!(of(&ev, "notice")[0]["text"].as_str().unwrap().contains("was deleted, renamed or moved"), "{ev:?}");

    // its whole folder
    let d = doc.clone();
    let (base, _) = api("w2", move || std::fs::remove_dir_all(d.parent().unwrap()).unwrap());
    let ev = chat(&dir, &doc, &base, &[]);
    assert_eq!(vars(&doc), ["old", "w", "w2"]);
    saved_chat(&doc, &ev);

    // the project was moved into a folder by rcad serve, which writes down where it went
    let root = dir.join("projects");
    let (r, now) = (root.clone(), root.join("Shop/Bracket/Bracket.json"));
    let (base, _) = api("w3", move || {
        std::fs::create_dir_all(r.join("Shop")).unwrap();
        std::fs::rename(r.join("Bracket"), r.join("Shop/Bracket")).unwrap();
        std::fs::write(r.join(".rcad-moves.json"), r#"{"Bracket/Bracket.json": "Shop/Bracket/Bracket.json"}"#).unwrap();
    });
    let ev = chat(&dir, &doc, &base, &[]);
    assert_eq!(vars(&now), ["old", "w", "w2", "w3"]);
    assert_eq!(of(&ev, "saved")[0]["path"].as_str(), now.to_str());
    assert!(!root.join("Bracket").exists(), "nothing is made at the old place");
    saved_chat(&now, &ev);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stopped_request_keeps_both_versions() {
    let dir = scratch("stop");
    let doc = document(&dir);
    let d = doc.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let (base, _) = api("w", move || {
        edit(&d);
        tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
    });
    let mut p = chat_command(&dir, &doc, &base, &[]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
    let mut stdin = p.stdin.take().unwrap();
    stdin.write_all(b"stop\n").unwrap();
    stdin.flush().unwrap();
    let ev = events(&p.wait_with_output().unwrap().stdout);
    assert_eq!(ev.last().unwrap()["error"], "Stopped");
    assert_eq!(vars(&doc), ["pc"]);
    assert_eq!(vars(&doc.with_file_name("Bracket (Claude).json")), ["old", "w"]);
    assert!(saved_chat(&doc, &ev).contains("“Bracket (Claude)”"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_chats_at_once_both_keep_their_work() {
    let dir = scratch("two");
    let doc = document(&dir);
    let (di, d) = (dir.clone(), doc.clone());
    let (inner, _) = api("second", || ());
    // the second chat starts and finishes while the first one works
    let (base, _) = api("first", move || {
        chat(&di, &d, &inner, &[]);
    });
    let ev = chat(&dir, &doc, &base, &[]);
    assert_eq!(vars(&doc), ["old", "second"]);
    assert_eq!(vars(&doc.with_file_name("Bracket (Claude).json")), ["old", "first"]);
    saved_chat(&doc, &ev);
    assert_eq!(std::fs::read_dir(doc.with_file_name(".rcad-chats")).unwrap().filter(|e| e.as_ref().unwrap().path().to_str().unwrap().ends_with(".context.json")).count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_copy_is_committed_and_the_other_version_left_alone() {
    let dir = scratch("git");
    let doc = document(&dir);
    let folder = doc.parent().unwrap().to_path_buf();
    let git = |args: &[&str]| {
        let o = Command::new("git").args(args).current_dir(&folder).env("GIT_CONFIG_GLOBAL", dir.join("gitconfig")).output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    for (k, v) in [("user.name", "Test"), ("user.email", "test@example.com"), ("rcad.autocommit", "true")] {
        git(&["config", k, v]);
    }
    git(&["add", "Bracket.json"]);
    git(&["commit", "-qm", "first"]);
    let d = doc.clone();
    let (base, _) = api("w", move || edit(&d));
    let ev = chat(&dir, &doc, &base, &[]);
    assert!(of(&ev, "notice").iter().any(|n| n["git"]["committed"].is_string()), "{ev:?}");
    assert_eq!(git(&["show", "--name-only", "--format=", "HEAD"]), "Bracket (Claude).json");
    // what the other save left isn't committed in Claude's name
    assert_eq!(git(&["status", "--porcelain", "Bracket.json"]), "M Bracket.json");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_working_copy_of_a_remote_document_is_checked_too() {
    let dir = scratch("link");
    let doc = document(&dir);
    std::fs::write(doc.with_file_name(".Bracket.json.rcad-remote"), r#"{"host":"h","id":"0-x","remote_path":"Bracket/Bracket.json","etag":"e","synced":"s"}"#).unwrap();
    let d = doc.clone();
    let (base, _) = api("w", move || edit(&d));
    chat(&dir, &doc, &base, &[]);
    assert_eq!(vars(&doc), ["pc"]);
    assert_eq!(vars(&doc.with_file_name("Bracket (Claude).json")), ["old", "w"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The folder can't be written any more: the changes go to the user's own folder.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_does_not_lose_the_changes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("readonly");
    let doc = document(&dir);
    let folder = doc.parent().unwrap().to_path_buf();
    let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    if std::fs::write(folder.join("x"), "").is_ok() {
        mode(0o755); // (root writes anywhere)
        return;
    }
    let (base, _) = api("w", || ());
    let ev = chat(&dir, &doc, &base, &[]);
    mode(0o755);
    assert_eq!(vars(&doc), ["old"]);
    let kept = dir.join("cache/cad-rust-app/kept/Bracket (Claude).json");
    assert_eq!(vars(&kept), ["old", "w"]);
    assert!(of(&ev, "notice")[0]["text"].as_str().unwrap().contains(kept.to_str().unwrap()), "{ev:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
