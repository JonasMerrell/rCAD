//! External-process plugins (level 2): a program in any language that rCAD starts and talks
//! JSON-RPC 2.0 to over its stdin and stdout, one message per line, like an MCP server.
//!
//! ```text
//! rCAD → plugin   initialize {protocol: "rcad-plugin/1", rcad: {version}, capabilities: {tools: true, panels: ["form", "web"]}}
//! plugin → rCAD   result {protocol: "rcad-plugin/1", plugin: {name, version},
//!                         capabilities: {commands: [{name, description, inputs: [...], toolbar}],
//!                                        panels: [{id, title, kind: "form", fields: [...], actions: [{id, label}]}
//!                                                 | {id, title, kind: "web", url | file}]}}
//! rCAD → plugin   notifications/initialized
//! rCAD → plugin   command/run {name, inputs}           → result {message?}
//! rCAD → plugin   panel/action {panel, action, values} → result {message?, panel?}
//!   while it works the plugin may ask rCAD:
//! plugin → rCAD   tools/list                           → {tools: [...]} (the MCP tools)
//! plugin → rCAD   tools/call {name, arguments}         → the tool's result, on the open document
//! plugin → rCAD   log {message}                        (a notification; shown with the result)
//! rCAD → plugin   exit                                 (a notification; then stdin closes)
//! ```
//!
//! The protocol's major version must match: a plugin answering `rcad-plugin/2` is refused with a
//! message saying which this rCAD speaks. Each command or panel action starts the program, runs the
//! one request and stops it; what it offers is asked once when it is trusted and kept in
//! plugins.json (`Store::capabilities`). A program can do anything the user can, so such a plugin
//! needs the `process` permission, and rCAD never starts one before the user trusted it.

use std::io::{BufRead, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::plugin::{ParamDecl, Plugin};

pub const PROTOCOL: &str = "rcad-plugin/1";

/// What a process plugin offers, from its `initialize` answer.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Caps {
    #[serde(default)]
    pub commands: Vec<ProcCommand>,
    #[serde(default)]
    pub panels: Vec<Panel>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ProcCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub inputs: Vec<ParamDecl>,
    #[serde(default)]
    pub toolbar: bool,
}

/// A panel: a form of fields with action buttons, or a web page shown in rCAD's web viewer.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Panel {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// "form" or "web"
    #[serde(default = "form")]
    pub kind: String,
    /// A line of text above the fields.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub fields: Vec<ParamDecl>,
    #[serde(default)]
    pub actions: Vec<PanelAction>,
    /// web: an address, or a file in the plugin's folder.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub file: String,
}

fn form() -> String {
    "form".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PanelAction {
    pub id: String,
    #[serde(default)]
    pub label: String,
}

impl Panel {
    pub fn shown(&self) -> &str {
        if self.title.is_empty() { &self.id } else { &self.title }
    }

    /// A web panel's address (a file in the plugin's folder as a file:// URL).
    pub fn address(&self, p: &Plugin) -> Option<String> {
        if !self.url.is_empty() {
            return Some(self.url.clone());
        }
        (!self.file.is_empty()).then(|| format!("file://{}", p.dir.join(&self.file).display()))
    }
}

/// A running plugin program.
pub struct Conn {
    child: Child,
    /// Lines for its stdin, written by a thread: a program that doesn't read them can't hold rCAD up.
    /// None once it was told to stop.
    tx: Option<Sender<String>>,
    rx: Receiver<String>,
    next: u64,
    /// `log` notifications so far.
    pub log: Vec<String>,
    pub info: Value,
    pub caps: Caps,
}

/// How long one request may take (a command can be long: a minute by default).
pub fn timeout() -> Duration {
    Duration::from_secs(std::env::var("RCAD_PLUGIN_TIMEOUT").ok().and_then(|v| v.parse().ok()).unwrap_or(120))
}

impl Conn {
    /// Start the program and shake hands.
    pub fn start(p: &Plugin) -> Result<Conn, String> {
        let decl = p.manifest.process.as_ref().ok_or_else(|| format!("{} isn't a process plugin", p.id()))?;
        let mut argv = decl.command.clone();
        // a program given relative to the plugin's folder
        let local = p.dir.join(&argv[0]);
        if (argv[0].contains('/') || argv[0].contains('\\')) && local.exists() {
            argv[0] = local.display().to_string();
        }
        let mut cmd = Command::new(&argv[0]);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd
            .args(&argv[1..])
            .current_dir(&p.dir)
            .env("RCAD_PLUGIN_PROTOCOL", PROTOCOL)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("{}: can't start {}: {e}", p.id(), argv.join(" ")))?;
        let mut stdin = child.stdin.take().ok_or("no pipe to the plugin")?;
        let stdout = child.stdout.take().ok_or("no pipe from the plugin")?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(l) = line else { break };
                if !l.trim().is_empty() && tx.send(l).is_err() {
                    break;
                }
            }
        });
        let (lines, to_write) = channel::<String>();
        std::thread::spawn(move || {
            for l in to_write {
                if stdin.write_all(l.as_bytes()).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let mut c = Conn { child, tx: Some(lines), rx, next: 1, log: vec![], info: Value::Null, caps: Caps::default() };
        let init = json!({"protocol": PROTOCOL, "rcad": {"version": env!("CARGO_PKG_VERSION")}, "capabilities": {"tools": true, "panels": ["form", "web"]}});
        let r = c.request("initialize", init, &mut |m, _| Err(format!("{m} before initialize")), Duration::from_secs(20)).map_err(|e| format!("{}: {e}", p.id()))?;
        let theirs = r.get("protocol").and_then(|v| v.as_str()).unwrap_or("");
        if major(theirs) != major(PROTOCOL) {
            c.close();
            return Err(format!("{} speaks {}, this rCAD speaks {PROTOCOL}", p.id(), if theirs.is_empty() { "no protocol version" } else { theirs }));
        }
        c.caps = serde_json::from_value(r.get("capabilities").cloned().unwrap_or(json!({}))).map_err(|e| format!("{}: capabilities: {e}", p.id()))?;
        c.info = r.get("plugin").cloned().unwrap_or(Value::Null);
        c.notify("notifications/initialized", json!({}));
        Ok(c)
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(v).unwrap_or_default();
        line.push('\n');
        self.tx.as_ref().and_then(|t| t.send(line).ok()).ok_or_else(|| "the plugin stopped".to_string())
    }

    fn notify(&mut self, method: &str, params: Value) {
        let _ = self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Send a request and wait for its answer, answering the plugin's own requests (`handle`) meanwhile.
    pub fn request(&mut self, method: &str, params: Value, handle: &mut dyn FnMut(&str, &Value) -> Result<Value, String>, limit: Duration) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        // the time rCAD takes to answer the plugin's own requests doesn't count
        let mut until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("{method}: no answer within {} s", limit.as_secs()));
            }
            let line = match self.rx.recv_timeout(left) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => return Err(format!("{method}: no answer within {} s", limit.as_secs())),
                Err(RecvTimeoutError::Disconnected) => {
                    let status = self.child.try_wait().ok().flatten().map(|s| format!(" ({s})")).unwrap_or_default();
                    return Err(format!("{method}: the plugin stopped{status}"));
                }
            };
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                // stray output (a print to stdout): keep it as a log line
                self.log.push(line);
                continue;
            };
            match (msg.get("method").and_then(|m| m.as_str()), msg.get("id")) {
                (Some(m), Some(rid)) => {
                    let asked = Instant::now();
                    let r = handle(m, msg.get("params").unwrap_or(&Value::Null));
                    until += asked.elapsed();
                    let reply = match r {
                        Ok(v) => json!({"jsonrpc": "2.0", "id": rid, "result": v}),
                        Err(e) => json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32000, "message": e}}),
                    };
                    self.send(&reply)?;
                }
                (Some(m), None) => {
                    if m == "log" {
                        let text = msg["params"]["message"].as_str().map(String::from).unwrap_or_else(|| msg["params"].to_string());
                        self.log.push(text);
                    }
                }
                (None, Some(rid)) if rid == &json!(id) => {
                    if let Some(e) = msg.get("error") {
                        return Err(format!("{method}: {}", e.get("message").and_then(|m| m.as_str()).unwrap_or("failed")));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
                _ => {}
            }
        }
    }

    /// Say goodbye and stop the program (killing it if it doesn't stop by itself).
    pub fn close(mut self) {
        self.notify("exit", json!({}));
        self.tx = None;
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // (dropping it kills it)
    }
}

/// However a run ends (a failed handshake, a timeout), the program doesn't stay behind.
impl Drop for Conn {
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        // what it started itself (a shell's command) goes with it: it leads its own process group
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe { kill(-(self.child.id() as i32), 9 /* SIGKILL */) };
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn major(p: &str) -> &str {
    p.rsplit('/').next().and_then(|v| v.split('.').next()).unwrap_or("")
}

/// The plugin's requests to rCAD, answered from the document session.
fn serve(s: &mut crate::agent::Session, method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "tools/list" => Ok(json!({"tools": crate::agent::tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).ok_or("tools/call needs name")?;
            if name.starts_with("plugin") {
                return Err(format!("{name}: plugins can't manage plugins"));
            }
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (v, img) = s.call(name, &args)?;
            let mut v = v;
            if let Some(png) = img {
                use base64::Engine;
                v["image_png_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(png));
            }
            Ok(v)
        }
        m => Err(format!("rCAD has no method {m}")),
    }
}

/// Values for inputs, as JSON (defaults filled in).
fn values(decls: &[ParamDecl], given: &serde_json::Map<String, Value>) -> Result<Value, String> {
    let m = crate::plugin::input_values(decls, given)?;
    Ok(Value::Object(m.into_iter().map(|(k, v)| (k.to_string(), crate::script_api::to_json(&v))).collect()))
}

/// What a run of a command or panel action gives back.
pub struct Outcome {
    pub result: Value,
    pub log: Vec<String>,
}

/// Run one of its commands on the document session.
pub fn run_command(p: &Plugin, caps: &Caps, name: &str, s: &mut crate::agent::Session, inputs: &serde_json::Map<String, Value>) -> Result<Outcome, String> {
    let c = caps.commands.iter().find(|c| c.name == name).ok_or_else(|| format!("{} has no command {name:?}", p.id()))?;
    let vals = values(&c.inputs, inputs)?;
    let mut conn = Conn::start(p)?;
    let r = conn.request("command/run", json!({"name": name, "inputs": vals}), &mut |m, a| serve(s, m, a), timeout());
    let log = std::mem::take(&mut conn.log);
    conn.close();
    Ok(Outcome { result: r?, log })
}

/// Press a panel's button: the plugin may change the document and send the panel back changed.
pub fn panel_action(p: &Plugin, caps: &Caps, panel: &str, action: &str, s: &mut crate::agent::Session, values_in: &serde_json::Map<String, Value>) -> Result<Outcome, String> {
    let pn = caps.panels.iter().find(|x| x.id == panel).ok_or_else(|| format!("{} has no panel {panel:?}", p.id()))?;
    if !pn.actions.iter().any(|a| a.id == action) {
        return Err(format!("panel {panel} has no action {action:?}; it has {}", pn.actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(", ")));
    }
    let vals = values(&pn.fields, values_in)?;
    let mut conn = Conn::start(p)?;
    let r = conn.request("panel/action", json!({"panel": panel, "action": action, "values": vals}), &mut |m, a| serve(s, m, a), timeout());
    let log = std::mem::take(&mut conn.log);
    conn.close();
    Ok(Outcome { result: r?, log })
}

/// Start the program, ask what it offers, stop it.
pub fn describe(p: &Plugin) -> Result<Caps, String> {
    let c = Conn::start(p)?;
    let caps = c.caps.clone();
    c.close();
    for x in &caps.panels {
        if !["form", "web"].contains(&x.kind.as_str()) {
            return Err(format!("panel {}: kind must be form or web", x.id));
        }
    }
    Ok(caps)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin program written as a shell script: answers initialize, and a command by calling
    /// one rCAD tool and passing its result back.
    fn fake(dir: &std::path::Path, protocol: &str) -> Plugin {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let script = format!(
            r#"#!/bin/sh
read init
echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocol":"{protocol}","plugin":{{"name":"Fake","version":"1.0.0"}},"capabilities":{{"commands":[{{"name":"Ask","inputs":[{{"name":"n","kind":"count","default":2}}]}}],"panels":[{{"id":"p","kind":"form","fields":[],"actions":[{{"id":"go"}}]}}]}}}}}}'
read initialized
read run
echo '{{"jsonrpc":"2.0","method":"log","params":{{"message":"working"}}}}'
echo '{{"jsonrpc":"2.0","id":"q1","method":"tools/call","params":{{"name":"echo","arguments":{{"x":1}}}}}}'
read answer
echo "{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"got\":$answer}}}}"
read bye
"#
        );
        std::fs::write(dir.join("main.sh"), script).unwrap();
        let toml = "[plugin]\nid = \"fake\"\nname = \"Fake\"\nversion = \"1.0.0\"\npermissions = [\"process\"]\n[process]\ncommand = [\"sh\", \"main.sh\"]\n";
        std::fs::write(dir.join("plugin.toml"), toml).unwrap();
        Plugin { dir: dir.to_path_buf(), manifest: crate::plugin::Manifest::read(dir).unwrap(), enabled: true, trusted: true, source: None, trusted_from: None }
    }

    #[test]
    fn handshake_requests_and_tool_calls() {
        let dir = std::env::temp_dir().join(format!("rcad-proc-test-{}", std::process::id()));
        let p = fake(&dir, PROTOCOL);
        let mut c = Conn::start(&p).unwrap();
        assert_eq!(c.caps.commands[0].name, "Ask");
        assert_eq!(c.caps.commands[0].inputs[0].default_text(), "2");
        assert_eq!(c.caps.panels[0].actions[0].id, "go");
        let mut asked = vec![];
        let r = c
            .request(
                "command/run",
                json!({"name": "Ask"}),
                &mut |m, a| {
                    asked.push((m.to_string(), a.clone()));
                    Ok(json!({"echoed": a["arguments"]["x"]}))
                },
                Duration::from_secs(10),
            )
            .unwrap();
        assert_eq!(asked[0].0, "tools/call");
        // the plugin got our answer to its tools/call and sent it back inside its result
        assert_eq!(r["got"]["result"]["echoed"], json!(1));
        assert_eq!(c.log, ["working"]);
        c.close();
        // another major version is refused, saying which this rCAD speaks
        let p = fake(&dir, "rcad-plugin/2");
        let e = Conn::start(&p).err().unwrap();
        assert!(e.contains("rcad-plugin/2") && e.contains(PROTOCOL), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_that_dies_or_hangs_is_an_error() {
        let dir = std::env::temp_dir().join(format!("rcad-proc-dead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            "[plugin]\nid = \"dead\"\nname = \"D\"\nversion = \"1.0.0\"\npermissions = [\"process\"]\n[process]\ncommand = [\"sh\", \"-c\", \"read x; exit 3\"]\n",
        )
        .unwrap();
        let p = Plugin { dir: dir.clone(), manifest: crate::plugin::Manifest::read(&dir).unwrap(), enabled: true, trusted: true, source: None, trusted_from: None };
        let e = Conn::start(&p).err().unwrap();
        assert!(e.contains("stopped"), "{e}");
        std::fs::write(
            dir.join("plugin.toml"),
            "[plugin]\nid = \"dead\"\nname = \"D\"\nversion = \"1.0.0\"\npermissions = [\"process\"]\n[process]\ncommand = [\"no-such-program-rcad\"]\n",
        )
        .unwrap();
        let p = Plugin { dir: dir.clone(), manifest: crate::plugin::Manifest::read(&dir).unwrap(), enabled: true, trusted: true, source: None, trusted_from: None };
        assert!(Conn::start(&p).err().unwrap().contains("can't start"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
