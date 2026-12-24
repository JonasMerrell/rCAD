//! `rcad plugin …`: manage plugins from the command line, scaffold a new one, test one (what the
//! rcad-plugins repository's CI runs), write the plugin index and the API reference.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::agent::Session;
use crate::plugin::{self, Manifest, Plugin, Store};

const USAGE: &str = "usage:
  rcad plugin list [--json]                      the installed plugins
  rcad plugin install SOURCE [--trust]           a folder, a .zip (file or URL), a git URL (repo#folder) or an id from the index
  rcad plugin remove|enable|disable|trust ID
  rcad plugin update ID                          from the index
  rcad plugin new NAME [--dir DIR]               scaffold a plugin (a feature, a command, an exporter and a test)
  rcad plugin test DIR                           load it, build every feature, run its commands, exporters and tests/
  rcad plugin run ID NAME [--doc D] [--studio N] [--inputs JSON] [--out PATH] [--action A]
                                                 run a command (saving the document to --out or back to --doc), an exporter
                                                 (to --out), or with --action a process plugin's panel button (NAME: the panel)
  rcad plugin index DIR [--archive URL]          write DIR/index.json from the plugins in DIR's folders
  rcad plugin docs                               the plugin.toml and script API reference (Markdown)";

pub fn main(args: &[String]) -> i32 {
    // stdout carries results: keep OpenCascade's chatter off it
    opencascade_sys::extra::ex_messages_to_stderr();
    let r = run(args);
    match r {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn flag(args: &[String], f: &str) -> bool {
    args.iter().any(|a| a == f)
}

fn opt(args: &[String], f: &str) -> Option<String> {
    args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned()
}

/// The arguments that aren't options (or option values).
fn positional(args: &[String], with_values: &[&str]) -> Vec<String> {
    let mut out = vec![];
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if with_values.contains(&a.as_str()) {
            skip = true;
            continue;
        }
        if a.starts_with("--") {
            continue;
        }
        out.push(a.clone());
    }
    out
}

fn run(args: &[String]) -> Result<i32, String> {
    let store = Store::user();
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };
    let pos = positional(rest, &["--dir", "--doc", "--studio", "--inputs", "--out", "--archive", "--action"]);
    let need = |i: usize, what: &str| pos.get(i).cloned().ok_or_else(|| format!("give {what}\n{USAGE}"));
    match sub {
        "list" => {
            let (ok, bad) = store.scan();
            if flag(rest, "--json") {
                println!(
                    "{}",
                    json!({"folder": store.dir, "installed": ok.iter().map(Plugin::summary).collect::<Vec<_>>(), "broken": bad.iter().map(|(d, e)| json!({"folder": d, "error": e})).collect::<Vec<_>>()})
                );
            } else {
                if ok.is_empty() && bad.is_empty() {
                    println!("no plugins in {}", store.dir.display());
                }
                for p in &ok {
                    let i = &p.manifest.plugin;
                    let state = if !p.trusted {
                        "not trusted"
                    } else if !p.enabled {
                        "disabled"
                    } else if !p.manifest.fits_rcad() {
                        "needs a newer rCAD"
                    } else {
                        "on"
                    };
                    println!("{} {} ({state}) — {}", i.id, i.version, i.name);
                    for l in p.manifest.provides() {
                        println!("    {l}");
                    }
                }
                for (d, e) in &bad {
                    println!("broken: {}: {e}", d.display());
                }
            }
            Ok(0)
        }
        "install" => {
            let p = store.install(&need(0, "a source")?, flag(rest, "--trust"))?;
            println!("{}", json!({"installed": p.id(), "version": p.manifest.plugin.version, "trusted": p.trusted, "permissions": p.manifest.plugin.permissions}));
            if let Some(m) = p.moved() {
                eprintln!("{m}");
            }
            if !p.trusted {
                eprintln!("{} is not trusted yet, so it provides nothing: `rcad plugin trust {}` (or open rCAD) once you are happy with what it asks for", p.id(), p.id());
            }
            Ok(0)
        }
        "remove" => store.remove(&need(0, "an id")?).map(|_| 0),
        "enable" => store.set_enabled(&need(0, "an id")?, true).map(|_| 0),
        "disable" => store.set_enabled(&need(0, "an id")?, false).map(|_| 0),
        "trust" => store.trust(&need(0, "an id")?).map(|_| 0),
        "update" => {
            let p = store.install_from_index(&need(0, "an id")?, false)?;
            println!("{}", json!({"updated": p.id(), "version": p.manifest.plugin.version, "trusted": p.trusted}));
            if let Some(m) = p.moved() {
                eprintln!("{m}: `rcad plugin trust {}` once you are happy with that", p.id());
            }
            Ok(0)
        }
        "new" => {
            let dir = opt(rest, "--dir").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            let root = plugin::scaffold(&dir, &need(0, "a name")?)?;
            println!("{}", root.display());
            eprintln!("made {}: edit plugin.toml and the scripts, then `rcad plugin test {}`", root.display(), root.display());
            Ok(0)
        }
        "test" => test(Path::new(&need(0, "the plugin's folder")?)),
        "run" => run_one(&store, &need(0, "a plugin id")?, &need(1, "a command or exporter name")?, rest),
        "index" => {
            let dir = PathBuf::from(need(0, "the repository folder")?);
            let ix = make_index(&dir, opt(rest, "--archive"))?;
            let path = dir.join("index.json");
            std::fs::write(&path, serde_json::to_string_pretty(&ix).unwrap_or_default() + "\n").map_err(|e| format!("can't write {}: {e}", path.display()))?;
            println!("{}", path.display());
            Ok(0)
        }
        "docs" => {
            print!("{}", docs());
            Ok(0)
        }
        "" | "--help" | "-h" | "help" => {
            println!("{USAGE}");
            Ok(0)
        }
        o => Err(format!("unknown plugin command {o}\n{USAGE}")),
    }
}

fn run_one(store: &Store, id: &str, name: &str, rest: &[String]) -> Result<i32, String> {
    let p = store.get(id).ok_or_else(|| format!("no plugin {id} is installed"))?;
    if !p.active() {
        return Err(format!("{}{id} is not trusted or is disabled", p.moved().map(|m| format!("{m}. ")).unwrap_or_default()));
    }
    let inputs: serde_json::Map<String, Value> = match opt(rest, "--inputs") {
        Some(t) => serde_json::from_str(&t).map_err(|e| format!("--inputs: {e}"))?,
        None => Default::default(),
    };
    let mut s = Session::new();
    let doc = opt(rest, "--doc");
    if let Some(d) = &doc {
        s.call("open_document", &json!({"path": d}))?;
    } else {
        s.call("new_document", &json!({}))?;
    }
    if let Some(n) = opt(rest, "--studio") {
        let i: u64 = n.parse().map_err(|_| "--studio takes a number")?;
        if i > 0 {
            s.call("switch_part_studio", &json!({"index": i}))?;
        }
    }
    let out = opt(rest, "--out");
    if p.manifest.process.is_some() {
        // a process plugin: a command, or with --action a panel's button
        let caps = store.caps_or_ask(&p)?;
        let r = match opt(rest, "--action") {
            Some(a) => crate::plugin_proc::panel_action(&p, &caps, name, &a, &mut s, &inputs)?,
            None => crate::plugin_proc::run_command(&p, &caps, name, &mut s, &inputs)?,
        };
        let target = out.or(doc);
        if let Some(t) = &target {
            s.call("save_document", &json!({"path": t}))?;
        }
        println!("{}", json!({"result": r.result, "printed": r.log, "saved": target}));
        return Ok(0);
    }
    if let Some(c) = p.manifest.commands.iter().find(|c| c.name == name) {
        let (mut s, r) = plugin::run_command(&p, c, s, &inputs);
        let (v, log) = r?;
        let target = out.or(doc);
        if let Some(t) = &target {
            s.call("save_document", &json!({"path": t}))?;
        }
        println!("{}", json!({"result": v, "printed": log, "saved": target}));
        return Ok(0);
    }
    if let Some(x) = p.manifest.exporters.iter().find(|x| x.name == name) {
        let (_, r) = plugin::run_exporter(&p, x, s, &inputs);
        let (text, log) = r?;
        match out {
            Some(o) => {
                std::fs::write(&o, &text).map_err(|e| format!("can't write {o}: {e}"))?;
                println!("{}", json!({"saved": o, "bytes": text.len(), "printed": log}));
            }
            None => print!("{text}"),
        }
        return Ok(0);
    }
    Err(format!("{id} has no command or exporter {name:?}"))
}

// ---------------------------------------------------------------- test

fn line(v: Value) {
    println!("{v}");
}

/// The parts of a session as (name, volume, bbox) for comparing two builds.
fn parts(s: &mut Session) -> Result<Vec<(String, f64, Vec<f64>)>, String> {
    let (v, _) = s.call("describe", &json!({}))?;
    Ok(v["parts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|p| {
            let bb: Vec<f64> = p["bbox_mm"].as_array().into_iter().flatten().flat_map(|c| c.as_array().cloned().unwrap_or_default()).filter_map(|x| x.as_f64()).collect();
            (p["name"].as_str().unwrap_or("").to_string(), p["volume_mm3"].as_f64().unwrap_or(0.0), bb)
        })
        .collect())
}

fn same_parts(a: &[(String, f64, Vec<f64>)], b: &[(String, f64, Vec<f64>)]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| (x.1 - y.1).abs() <= 1e-6 * x.1.abs().max(1.0) && x.2.len() == y.2.len() && x.2.iter().zip(&y.2).all(|(p, q)| (p - q).abs() < 1e-6))
}

/// `rcad plugin test DIR`: everything a plugin should survive, one JSON line per check.
fn test(dir: &Path) -> Result<i32, String> {
    let dir = &std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let m = Manifest::read(dir)?;
    let probe = Plugin { dir: dir.to_path_buf(), manifest: m.clone(), enabled: true, trusted: true, source: None, trusted_from: None };
    probe.check_scripts()?;
    let id = m.plugin.id.clone();
    // a settings folder of its own, so the user's plugins (and other settings) don't take part;
    // set before anything else runs (the kernel workers inherit it)
    let cfg = std::env::temp_dir().join(format!("rcad-plugin-test-{}-{}", id, std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).map_err(|e| e.to_string())?;
    // SAFETY: no other thread has started yet
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &cfg) };
    let store = Store::user();
    let p = store.install_dir(dir, true)?;
    let mut failed = 0;
    let mut fail = |what: &str, e: String| {
        failed += 1;
        line(json!({"test": what, "ok": false, "error": e}));
    };
    let work = cfg.join("docs");
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let mut saved: Vec<(String, PathBuf, Vec<(String, f64, Vec<f64>)>)> = vec![];
    // every feature, with its defaults
    for f in &m.features {
        let what = format!("feature {}", f.name);
        if !f.selection.is_empty() {
            line(json!({"test": what, "ok": true, "skipped": "it needs a selection; test it in tests/"}));
            continue;
        }
        let mut s = Session::new();
        let r = (|| -> Result<Vec<(String, f64, Vec<f64>)>, String> {
            s.call("new_document", &json!({}))?;
            let (v, _) = s.call("add_feature", &json!({"kind": "custom", "params": {"name": f.name}}))?;
            if v.get("ok") == Some(&json!(false)) {
                return Err(format!("it fails: {}", v["new_errors"]));
            }
            let ps = parts(&mut s)?;
            if ps.is_empty() {
                return Err("it made no parts".into());
            }
            let path = work.join(format!("{}.json", f.name.replace(['/', '\\', ' '], "_")));
            s.call("save_document", &json!({"path": path}))?;
            saved.push((f.name.clone(), path, ps.clone()));
            Ok(ps)
        })();
        match r {
            Ok(ps) => line(json!({"test": what, "ok": true, "parts": ps.len(), "volume_mm3": ps.iter().map(|p| p.1).sum::<f64>()})),
            Err(e) => fail(&what, e),
        }
    }
    // its documents rebuild the same with the plugin removed
    store.remove(&id)?;
    for (name, path, before) in &saved {
        let what = format!("feature {name} without the plugin");
        let mut s = Session::new();
        let r = s.call("open_document", &json!({"path": path})).and_then(|_| parts(&mut s));
        match r {
            Ok(after) if same_parts(before, &after) => line(json!({"test": what, "ok": true})),
            Ok(after) => fail(&what, format!("it rebuilt differently: {after:?} instead of {before:?}")),
            Err(e) => fail(&what, e),
        }
    }
    store.install_dir(dir, true)?;
    let p = store.get(&id).unwrap_or(p);
    // commands on a new document, exporters on the first feature's document
    for c in &m.commands {
        let what = format!("command {}", c.name);
        if p.has("agent") {
            // it asks Claude: that needs a sign-in and costs the user's usage, so not in a test run
            line(json!({"test": what, "ok": true, "skipped": "it asks the agent; run it by hand (rcad plugin run)"}));
            continue;
        }
        let mut s = Session::new();
        if let Err(e) = s.call("new_document", &json!({})) {
            fail(&what, e);
            continue;
        }
        let (_, r) = plugin::run_command(&p, c, s, &Default::default());
        match r {
            Ok((v, _)) => line(json!({"test": what, "ok": true, "result": v})),
            Err(e) => fail(&what, e),
        }
    }
    for x in &m.exporters {
        let what = format!("exporter {}", x.name);
        let mut s = Session::new();
        let opened = match saved.first() {
            Some((_, path, _)) => s.call("open_document", &json!({"path": path})),
            None => s.call("new_document", &json!({})),
        };
        if let Err(e) = opened {
            fail(&what, e);
            continue;
        }
        let (_, r) = plugin::run_exporter(&p, x, s, &Default::default());
        match r {
            Ok((t, _)) if !t.is_empty() => line(json!({"test": what, "ok": true, "bytes": t.len()})),
            Ok(_) => fail(&what, "it wrote an empty file".into()),
            Err(e) => fail(&what, e),
        }
    }
    // a process plugin: the handshake, every command and every form panel's buttons
    if m.process.is_some() {
        match store.caps_or_ask(&p) {
            Err(e) => fail("handshake", e),
            Ok(caps) => {
                line(json!({"test": "handshake", "ok": true, "protocol": crate::plugin_proc::PROTOCOL, "commands": caps.commands.len(), "panels": caps.panels.len()}));
                for c in &caps.commands {
                    let what = format!("command {}", c.name);
                    let mut s = Session::new();
                    let r = s.call("new_document", &json!({})).and_then(|_| crate::plugin_proc::run_command(&p, &caps, &c.name, &mut s, &Default::default()));
                    match r {
                        Ok(o) => line(json!({"test": what, "ok": true, "result": o.result})),
                        Err(e) => fail(&what, e),
                    }
                }
                for pn in caps.panels.iter().filter(|x| x.kind == "form") {
                    for a in &pn.actions {
                        let what = format!("panel {} action {}", pn.id, a.id);
                        let mut s = Session::new();
                        let r = s.call("new_document", &json!({})).and_then(|_| crate::plugin_proc::panel_action(&p, &caps, &pn.id, &a.id, &mut s, &Default::default()));
                        match r {
                            Ok(o) => line(json!({"test": what, "ok": true, "result": o.result})),
                            Err(e) => fail(&what, e),
                        }
                    }
                }
                for pn in caps.panels.iter().filter(|x| x.kind == "web") {
                    let what = format!("panel {}", pn.id);
                    match pn.address(&p) {
                        Some(a) if !a.starts_with("file://") || p.dir.join(&pn.file).is_file() => line(json!({"test": what, "ok": true, "address": a})),
                        _ => fail(&what, "a web panel needs a url or an existing file".into()),
                    }
                }
            }
        }
    }
    // the plugin's own tests
    let mut tests: Vec<PathBuf> = std::fs::read_dir(dir.join("tests"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("rhai") | Some("json")))
        .collect();
    tests.sort();
    for t in tests {
        let what = format!("tests/{}", t.file_name().unwrap_or_default().to_string_lossy());
        // run each in its own process: a test that crashes OCCT fails alone, and scripts start clean
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = std::process::Command::new(exe);
        if t.extension().and_then(|x| x.to_str()) == Some("rhai") {
            // ARGS[0] is the plugin's folder, for tests that install or remove it themselves
            cmd.arg("script").arg(&t).arg(dir);
        } else {
            cmd.args(["run", "--stop-on-error"]).arg(&t);
        }
        let out = cmd.current_dir(&work).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            let last = String::from_utf8_lossy(&out.stdout).lines().last().unwrap_or("").to_string();
            line(json!({"test": what, "ok": true, "result": serde_json::from_str::<Value>(&last).unwrap_or(json!(last))}));
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("failed").to_string();
            fail(&what, err);
        }
    }
    let _ = std::fs::remove_dir_all(&cfg);
    line(json!({"plugin": id, "version": m.plugin.version, "failed": failed}));
    Ok(if failed == 0 { 0 } else { 1 })
}

// ---------------------------------------------------------------- index

/// The index of a repository folder: every subfolder with a plugin.toml.
pub fn make_index(dir: &Path, archive: Option<String>) -> Result<plugin::Index, String> {
    let mut entries = vec![];
    let mut subs: Vec<PathBuf> =
        std::fs::read_dir(dir).map_err(|e| format!("can't read {}: {e}", dir.display()))?.flatten().map(|e| e.path()).filter(|p| p.join("plugin.toml").is_file()).collect();
    subs.sort();
    for s in subs {
        let m = Manifest::read(&s)?;
        let i = &m.plugin;
        entries.push(plugin::IndexEntry {
            id: i.id.clone(),
            name: i.name.clone(),
            version: i.version.clone(),
            description: i.description.clone(),
            author: i.author.clone(),
            license: i.license.clone(),
            min_rcad: i.min_rcad.clone(),
            permissions: i.permissions.clone(),
            provides: m.provides(),
            path: s.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            archive: None,
        });
    }
    Ok(plugin::Index { format: "rcad-plugins/1".into(), archive, plugins: entries })
}

// ---------------------------------------------------------------- reference

/// The function signatures an engine has, sorted, without Rhai's own operators and built-ins.
fn signatures(e: &rhai::Engine) -> Vec<String> {
    let builtin = rhai::Engine::new();
    let skip: std::collections::HashSet<String> = builtin.gen_fn_signatures(false).into_iter().collect();
    let mut v: Vec<String> = e
        .gen_fn_signatures(false)
        .into_iter()
        .filter(|s| !skip.contains(s))
        .filter(|s| s.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false))
        .map(|s| pretty(e, &s))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// A signature with Rust's type paths turned into the names scripts know (Shape, array, map, …).
fn pretty(e: &rhai::Engine, sig: &str) -> String {
    let s = sig.replace(",alloc::boxed::Box<rhai::types::error::EvalAltResult>>", "").replace("core::result::Result<", "");
    // every path token through the engine's names, then the last segment of what is left
    let mut out = String::new();
    let mut tok = String::new();
    let flush = |tok: &mut String, out: &mut String| {
        if !tok.is_empty() {
            let mapped = e.map_type_name(tok);
            let name = if mapped.contains("::") { mapped.rsplit("::").next().unwrap_or(&mapped).to_string() } else { mapped.to_string() };
            out.push_str(match name.as_str() {
                "Vec" => "array",
                "BTreeMap" => "map",
                "Dynamic" => "any",
                "String" | "ImmutableString" | "SmartString" => "string",
                "f64" => "float",
                "i64" => "int",
                "()" => "()",
                n => n,
            });
            tok.clear();
        }
    };
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == ':' {
            tok.push(c);
        } else {
            flush(&mut tok, &mut out);
            out.push(c);
        }
    }
    flush(&mut tok, &mut out);
    // generic arguments of the collections say nothing a script uses
    let mut s = out;
    for (from, to) in [
        ("array<any>", "array"),
        ("<array>", "array"),
        ("<map>", "map"),
        ("<any>", "any"),
        ("<float>", "float"),
        ("<int>", "int"),
        ("<string>", "string"),
        ("<bool>", "bool"),
        ("<()>", "()"),
    ] {
        s = s.replace(from, to);
    }
    while let Some(i) = s.find("map<") {
        let Some(j) = s[i..].find('>') else { break };
        s.replace_range(i..i + j + 1, "map");
    }
    s.replace("<Shape>", "Shape").replace("<Vec3>", "Vec3")
}

/// The reference for plugin authors: plugin.toml, permissions, and the functions each kind of
/// script gets, read from the engines themselves so it can't drift from what rCAD has.
pub fn docs() -> String {
    let log = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let feature = crate::script::engine_with(log.clone(), false);
    let mut command = crate::script::engine_with(log.clone(), false);
    crate::script_doc::register(&mut command);
    let mut files = rhai::Engine::new();
    crate::script_api::register_io(&mut files);
    let mut net = rhai::Engine::new();
    plugin::register_network(&mut net);
    let mut agent = rhai::Engine::new();
    crate::script_doc::register(&mut agent);
    let doc_only = signatures(&agent);
    plugin::register_agent(&mut agent);
    let feat = signatures(&feature);
    let cmd: Vec<String> = signatures(&command).into_iter().filter(|s| !feat.contains(s)).collect();
    let io: Vec<String> = signatures(&files).into_iter().filter(|s| !feat.contains(s) && !cmd.contains(s)).collect();
    let list = |v: &[String]| v.iter().map(|s| format!("- `{s}`\n")).collect::<String>();
    let mut out = String::new();
    out.push_str(&format!(
        "# rCAD plugin reference\n\nGenerated by `rcad plugin docs` from rCAD {} — don't edit by hand.\n\n{MANIFEST_DOC}\n## Permissions\n\n| permission | what it allows |\n|---|---|\n",
        env!("CARGO_PKG_VERSION")
    ));
    for (k, d) in plugin::PERMISSIONS {
        out.push_str(&format!("| `{k}` | {d} |\n"));
    }
    out.push_str(&format!(
        "\nParameter kinds: {}. `text` and `image` (a picture the user picks; the value is its path) are for command and exporter forms only.\n\n",
        plugin::PARAM_KINDS.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", ")
    ));
    out.push_str("## Script API\n\nSee SCRIPTING.md in the rCAD repository for what each function does; these are the signatures rCAD has.\n\n");
    out.push_str(&format!("### Features, commands and exporters ({} functions)\n\nFeature scripts get only these: shapes, booleans, queries, numbers. Their parameters are variables; `points` and `normals` hold the selection.\n\n{}\n", feat.len(), list(&feat)));
    out.push_str(&format!("### Commands and exporters: the document ({} functions)\n\n`doc` is the open document (`Document`); `inputs` is a map of the form's values, each also a variable. `doc.tool(name, args)` runs any MCP tool (see AGENTS.md); tools that read or write files need the `files` permission. An exporter returns the file's text.\n\n{}\n", cmd.len(), list(&cmd)));
    out.push_str(&format!("### With `files` ({} functions)\n\n{}\n", io.len(), list(&io)));
    out.push_str(&format!("### With `network`\n\n{}\n", list(&signatures(&net))));
    let ag: Vec<String> = signatures(&agent).into_iter().filter(|s| !doc_only.contains(s)).collect();
    out.push_str(&format!(
        "### With `agent`\n\n`doc.agent(prompt[, #{{images: [...], effort}}])` asks Claude, with the user's sign-in, to work on the document with rCAD's tools; its changes come back into `doc` and it returns Claude's reply. Pictures must come from the command's `image` inputs (or the plugin has `files`).\n\n{}\n",
        list(&ag)
    ));
    out
}

const MANIFEST_DOC: &str = r#"## plugin.toml

A plugin is a folder with a `plugin.toml` and its scripts. Unknown keys are errors, so a typo says so.

```toml
[plugin]
id = "gridfinity"          # lowercase letters, digits, dashes; the folder name once installed
name = "Gridfinity"
version = "1.0.0"          # major.minor.patch; documents remember which version they copied
author = "Your Name"
description = "One line."
license = "MIT"            # SPDX
min_rcad = "0.19.0"        # the oldest rCAD it works with
homepage = "https://…"     # optional
permissions = []           # files, network, process (see below); features never need any

[[feature]]                # a feature type: in the toolbar and command palette, with its dialog
name = "Gridfinity bin"    # also its name in documents and for add_feature kind custom
script = "bin.rhai"        # returns a shape or an array of shapes
description = "…"
selection = ""             # "", "points" or "faces": what the user picks (points/normals in the script)
include = ["lib.rhai"]     # files put in front of the script (shared functions)
[[feature.param]]
name = "units_x"           # the script variable
label = "Width (units)"    # what the dialog shows
kind = "count"             # length (mm), angle (degrees), number, count, bool
default = 2                # number, expression ("w / 2") or true/false

[[command]]                # a macro on the open document: palette (and toolbar with toolbar = true)
name = "…"
script = "cmd.rhai"
toolbar = true
[[command.input]]          # its form; kinds as for params, plus text
name = "size"
kind = "length"
default = 60

[[exporter]]               # File → Export: the script returns the file's text
name = "…"
script = "export.rhai"
extension = "csv"

[process]                  # an external-process plugin (needs the process permission)
command = ["python3", "main.py"]
```

A document that uses a plugin feature keeps a copy of its script (with the includes) and the
plugin's id and version, so it opens and rebuilds where the plugin isn't installed, in the phone
app too. When the installed plugin's copy differs, rCAD offers to update the document's copy; it
never does so silently.

Tests: `rcad plugin test DIR` installs the plugin in a scratch settings folder, builds every
feature with its defaults, saves each, removes the plugin and checks the saved documents rebuild
the same, runs every command and exporter with defaults, then runs `tests/*.rhai`
(`rcad script`, throw to fail; `ARGS[0]` is the plugin's folder) and `tests/*.json`
(`rcad run --stop-on-error`) with it installed. Each test runs in its own process, in order.
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reference_comes_from_the_engines() {
        let d = docs();
        assert!(d.contains("## plugin.toml") && d.contains("| `files` |"));
        // a shape function for everyone, a document function for commands, file functions apart
        let feat = &d[d.find("### Features").unwrap()..d.find("### Commands").unwrap()];
        assert!(feat.contains("`cube(") && !feat.contains("`extrude(_: &mut Document"));
        let cmd = &d[d.find("### Commands").unwrap()..d.find("### With `files`").unwrap()];
        assert!(cmd.contains("`tool(_: &mut Document"));
        let io = &d[d.find("### With `files`").unwrap()..];
        assert!(io.contains("`read_text(") && !feat.contains("`read_text("));
        assert!(!d.contains("core::result"), "Rust paths are tidied");
    }

    #[test]
    fn the_index_lists_each_plugin_folder() {
        let dir = std::env::temp_dir().join(format!("rcad-plugin-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for id in ["b-one", "a-two"] {
            std::fs::create_dir_all(dir.join(id)).unwrap();
            std::fs::write(
                dir.join(id).join("plugin.toml"),
                format!("[plugin]\nid = \"{id}\"\nname = \"N\"\nversion = \"1.0.0\"\n[[exporter]]\nname = \"E\"\nscript = \"e.rhai\"\nextension = \"txt\"\n"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        let ix = make_index(&dir, Some("https://example.com/a.zip".into())).unwrap();
        assert_eq!(ix.plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a-two", "b-one"]);
        assert_eq!(ix.plugins[0].path, "a-two");
        assert_eq!(ix.plugins[0].provides, ["exporter: E (.txt)"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
