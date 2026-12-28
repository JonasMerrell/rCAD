//! What an agent is told, end to end over `rcad mcp`: a call that didn't do what was asked says so,
//! a call that failed leaves nothing behind, and a plugin reaches only what the user agreed to.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The program under test (`RCAD_TEST_EXE`: another build, to see how it does).
fn exe() -> String {
    std::env::var("RCAD_TEST_EXE").unwrap_or_else(|_| env!("CARGO_BIN_EXE_rcad").into())
}

struct Mcp {
    dir: PathBuf,
    child: std::process::Child,
    out: std::sync::mpsc::Receiver<String>,
    id: u64,
}

impl Mcp {
    /// A server in an empty folder, with a config folder (plugins) of its own.
    fn start(name: &str) -> Mcp {
        let dir = std::env::temp_dir().join(format!("rcad-agent-tools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let mut child = Command::new(exe())
            .arg("mcp")
            .current_dir(&dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("RCAD_MCP_NO_RESTART", "1")
            .env("RCAD_PLUGIN_TIMEOUT", "2")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, out) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(l);
            }
        });
        Mcp { dir, child, out, id: 0 }
    }

    /// Call a tool: its result (or error text), and `isError`.
    fn call(&mut self, name: &str, args: Value) -> (Value, bool) {
        self.id += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.id, "method": "tools/call", "params": {"name": name, "arguments": args}});
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let l = self.out.recv_timeout(Duration::from_secs(90)).unwrap_or_else(|_| panic!("{name}: no answer"));
        let r: Value = serde_json::from_str::<Value>(&l).unwrap()["result"].clone();
        let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
        (serde_json::from_str(&text).unwrap_or(json!(text)), r["isError"] == json!(true))
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (v, failed) = self.call(name, args);
        assert!(!failed, "{name}: {v}");
        v
    }

    fn err(&mut self, name: &str, args: Value) -> String {
        let (v, failed) = self.call(name, args);
        assert!(failed, "{name} should fail: {v}");
        v.as_str().map(String::from).unwrap_or_else(|| v.to_string())
    }

    /// A 20 × 10 rectangle (`dims`) in sketch 1, extruded 5 as feature 2.
    fn block(&mut self, dims: Value) {
        self.ok("create_sketch", json!({"plane": "top"}));
        self.ok("sketch_add", json!({"sketch_id": 1, "items": [{"type": "rect", "corner1": [0, 0], "corner2": [20, 10], "dims": dims}]}));
        self.ok("add_feature", json!({"kind": "extrude", "params": {"profiles": [{"sketch": 1}], "depth": 5}}));
    }

    fn features(&mut self) -> usize {
        self.ok("describe", json!({}))["features"].as_array().unwrap().len()
    }

    /// A trusted plugin with one command, `Go`.
    fn install(&mut self, id: &str, toml: &str, files: &[(&str, &str)]) {
        let (v, failed) = self.plugin(id, toml, files, true);
        assert!(!failed, "{v}");
    }

    /// Install a plugin whose folder holds `files`.
    fn plugin(&mut self, id: &str, toml: &str, files: &[(&str, &str)], trust: bool) -> (Value, bool) {
        let src = self.dir.join("src").join(id);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("plugin.toml"), format!("[plugin]\nid = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\n{toml}")).unwrap();
        for (f, text) in files {
            std::fs::write(src.join(f), text).unwrap();
        }
        self.call("plugin_install", json!({"source": src, "trust": trust}))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const COMMAND: &str = "[[command]]\nname = \"Go\"\nscript = \"go.rhai\"\n";

/// A plate with a hole in its middle: the centre of its top isn't on it.
#[test]
fn every_listed_face_ref_can_be_used() {
    let mut m = Mcp::start("refs");
    m.ok("create_sketch", json!({"plane": "top"}));
    m.ok("sketch_add", json!({"sketch_id": 1, "items": [{"type": "center_rect", "center": [0, 0], "corner": [30, 20]}, {"type": "circle", "center": [0, 0], "radius": 8}]}));
    m.ok("add_feature", json!({"kind": "extrude", "params": {"profiles": [{"sketch": 1}], "depth": 12}}));
    let g = m.ok("list_geometry", json!({"type": "faces", "planar": true}));
    let faces = g["bodies"][0]["faces"].as_array().unwrap().clone();
    assert_eq!(faces.len(), 6);
    for f in faces {
        m.ok("create_sketch", json!({"plane": f["ref"]}));
    }
}

#[test]
fn a_sketch_that_cannot_be_solved_is_an_error() {
    let mut m = Mcp::start("unsolved");
    m.ok("set_variable", json!({"name": "w", "expr": "20"}));
    m.block(json!({"width": "w", "height": 10}));
    let e = m.err("set_variable", json!({"name": "w", "expr": "-3"}));
    assert!(e.contains("constraints"), "{e}");
    // put right, it isn't any more
    m.ok("set_variable", json!({"name": "w", "expr": "25"}));
    // two lengths for one line
    let e = m.err("sketch_constrain", json!({"sketch_id": 1, "constraints": [{"type": "length", "l": 5, "value": 40}], "rollback": true}));
    assert!(e.contains("constraints"), "{e}");
    m.ok("describe", json!({}));
}

#[cfg(unix)]
#[test]
fn a_save_that_fails_keeps_the_file() {
    let mut m = Mcp::start("save");
    m.block(json!(true));
    m.ok("save_document", json!({"path": "part.json"}));
    let before = std::fs::read(m.dir.join("part.json")).unwrap();
    // no file may grow past 1 KB: what a full disk does to the write
    let script = json!([
        {"tool": "open_document", "args": {"path": "part.json"}},
        {"tool": "set_variable", "args": {"name": "x", "expr": "1"}},
        {"tool": "save_document", "args": {}}
    ]);
    std::fs::write(m.dir.join("s.json"), script.to_string()).unwrap();
    let o = Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" run s.json | cat", &exe()])
        .current_dir(&m.dir)
        .env("XDG_CONFIG_HOME", m.dir.join("config"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(out.lines().last().unwrap_or("").contains("error"), "the save should have failed: {out}");
    assert!(std::fs::read(m.dir.join("part.json")).unwrap() == before, "the document was damaged");
}

#[test]
fn params_that_do_nothing_are_pointed_out() {
    let mut m = Mcp::start("notes");
    m.block(json!(true));
    let axis = json!({"kind": "axis", "axis": 0});
    let v = m.ok("add_feature", json!({"kind": "revolve", "params": {"profiles": [{"sketch": 1}], "axis": axis, "angle": 90, "mode": "full", "op": "new"}}));
    assert!(v["notes"][0].as_str().unwrap_or("").contains("angle has no effect"), "{v}");
    let id = v["feature_id"].clone();
    let v = m.ok("edit_feature", json!({"id": id, "params": {"mode": "one", "angle": 45}}));
    assert!(v.get("notes").is_none(), "{v}");
    // a mode there isn't
    let edge = json!({"kind": "edge", "point": [20, 5, 5]});
    let e = m.err("add_feature", json!({"kind": "chamfer", "params": {"edges": [edge], "distance": 1, "mode": "two_dist"}}));
    assert!(e.contains("equal, two, angle"), "{e}");
    let e = m.err("edit_feature", json!({"id": id, "params": {"mode": "half"}}));
    assert!(e.contains("symmetric"), "{e}");
}

/// The volume of the last part and the notes, after adding a feature.
fn added(m: &mut Mcp, kind: &str, params: Value) -> (Value, String) {
    let v = m.ok("add_feature", json!({"kind": kind, "params": params}));
    let id = v["feature_id"].clone();
    (id, v["notes"].to_string())
}

#[test]
fn a_param_of_another_mode_sets_the_mode() {
    let mut m = Mcp::start("modes");
    m.block(json!(true));
    m.ok("create_sketch", json!({"plane": {"kind": "face", "point": [10, 5, 5], "normal": [0, 0, 1]}}));
    let f = |m: &mut Mcp, id: &Value| m.ok("describe", json!({}))["features"].as_array().unwrap().iter().find(|f| f["id"] == *id).unwrap()["params"].clone();
    let axis = json!({"kind": "axis", "axis": 0});
    // revolve
    let (r, notes) = added(&mut m, "revolve", json!({"profiles": [{"sketch": 1}], "axis": axis, "angle": 90, "op": "new"}));
    assert!(notes.contains("taken from angle"), "{notes}");
    assert_eq!(f(&mut m, &r)["mode"], json!("one"));
    let (r, notes) = added(&mut m, "revolve", json!({"profiles": [{"sketch": 1}], "axis": axis, "angle": 360, "op": "new"}));
    assert_eq!((f(&mut m, &r)["mode"].clone(), notes.as_str()), (json!("full"), "null"));
    let v = m.ok("edit_feature", json!({"id": r, "params": {"angle": 45}}));
    assert!(v["notes"].to_string().contains("taken from angle"), "{v}");
    // a mode it was set to stays, and one that is given does
    m.ok("edit_feature", json!({"id": r, "params": {"mode": "symmetric"}}));
    let v = m.ok("edit_feature", json!({"id": r, "params": {"angle": 60}}));
    assert_eq!((f(&mut m, &r)["mode"].clone(), v.get("notes")), (json!("symmetric"), None));
    let v = m.ok("edit_feature", json!({"id": r, "params": {"mode": "full", "angle": 30}}));
    assert!(v["notes"].to_string().contains("angle has no effect"), "{v}");
    assert_eq!(f(&mut m, &r)["mode"], json!("full"));
    // extrude: up to a face, and a depth that then does nothing
    let face = json!({"kind": "face", "point": [10, 5, 5], "normal": [0, 0, 1]});
    let (e, notes) = added(&mut m, "extrude", json!({"profiles": [{"sketch": 1}], "op": "new", "up_to": face}));
    assert!(notes.contains("up_to_face"), "{notes}");
    assert_eq!(f(&mut m, &e)["end"], json!("up_to_face"));
    let (e, notes) = added(&mut m, "extrude", json!({"profiles": [{"sketch": 1}], "op": "new", "end": "blind", "up_to": face, "depth": 3}));
    assert!(notes.contains("up_to has no effect"), "{notes}");
    assert_eq!(f(&mut m, &e)["end"], json!("blind"));
    let (e, _) = added(&mut m, "extrude", json!({"profiles": [{"sketch": 1}], "op": "new", "depth": 3, "depth2": 4}));
    assert_eq!(f(&mut m, &e)["second"], json!(true));
    let (e, notes) = added(&mut m, "extrude", json!({"profiles": [{"sketch": 1}], "op": "new", "depth": 3, "depth2": 4, "end": "symmetric"}));
    assert!(notes.contains("depth2 has no effect") && f(&mut m, &e)["second"] == json!(false), "{notes}");
    // chamfer: two that ask for different modes decide nothing
    let edge = |y: f64| json!([{"kind": "edge", "point": [10, y, 5]}]);
    let (c, notes) = added(&mut m, "chamfer", json!({"edges": edge(0.0), "distance": 0.5, "distance2": 1}));
    assert!(notes.contains("distance2") && f(&mut m, &c)["mode"] == json!("two"), "{notes}");
    let (c, notes) = added(&mut m, "chamfer", json!({"edges": edge(10.0), "distance": 0.5, "distance2": 1, "angle": 30}));
    assert!(notes.contains("distance2 has no effect") && notes.contains("angle has no effect"), "{notes}");
    assert_eq!(f(&mut m, &c)["mode"], json!("equal"));
}

#[test]
fn a_hole_with_a_depth_is_blind() {
    let mut m = Mcp::start("blind");
    m.block(json!(true));
    m.ok("create_sketch", json!({"plane": {"kind": "face", "point": [10, 5, 5], "normal": [0, 0, 1]}}));
    let s = m.ok("sketch_add", json!({"sketch_id": 3, "items": [{"type": "point", "at": [10, 5]}]}));
    let pt = json!([{"kind": "sketch_point", "sketch": 3, "point": s["created"][0]["point"]}]);
    let volume = |m: &mut Mcp| m.ok("describe", json!({}))["parts"][0]["volume_mm3"].as_f64().unwrap();
    let full = volume(&mut m);
    let one = std::f64::consts::PI; // Ø2, per mm
    let removed = |m: &mut Mcp| (full - volume(m)) / one;
    let v = m.ok("batch", json!({"calls": [{"tool": "add_feature", "args": {"kind": "hole", "params": {"points": pt, "diameter": 2, "depth": 2}}}]}));
    assert!(v.to_string().contains("taken from depth"), "{v}");
    let deep = removed(&mut m);
    assert!((1.99..2.5).contains(&deep), "{deep}");
    let id = 4;
    // through, as given; then a depth on it says nothing happens
    let v = m.ok("edit_feature", json!({"id": id, "params": {"through": true, "depth": 3}}));
    assert!(v["notes"].to_string().contains("depth has no effect"), "{v}");
    assert!((removed(&mut m) - 5.0).abs() < 0.01);
    let v = m.ok("edit_feature", json!({"id": id, "params": {"cb_diameter": 4, "cb_depth": 1}}));
    assert!(v["notes"].to_string().contains("counterbore"), "{v}");
}

#[test]
fn a_custom_feature_takes_only_its_own_values() {
    let mut m = Mcp::start("values");
    m.ok("define_custom_feature", json!({"name": "Box", "params": [{"name": "w", "default": 10}], "source": "cube(w, 5, 5)"}));
    let e = m.err("add_feature", json!({"kind": "custom", "params": {"name": "Box", "values": {"width": 30}}}));
    assert!(e.contains("width") && e.contains("it takes w"), "{e}");
    m.ok("add_feature", json!({"kind": "custom", "params": {"name": "Box", "values": {"w": 30}}}));
    m.err("define_custom_feature", json!({"name": "", "source": "cube(1, 1, 1)"}));
}

#[test]
fn a_batch_that_went_wrong_is_an_error() {
    let mut m = Mcp::start("batch");
    m.block(json!(true));
    let big = json!({"tool": "add_feature", "args": {"kind": "fillet", "params": {"edges": [{"kind": "edge", "point": [20, 5, 5]}], "radius": 50}}});
    // stopped at a call that fails outright
    let e = m.err("batch", json!({"calls": [{"tool": "delete_feature", "args": {"id": 99}}]}));
    assert!(e.contains("stopped_at"), "{e}");
    // rollback on a call in the batch undoes that call
    let mut undo = big.clone();
    undo["args"]["rollback"] = json!(true);
    m.call("batch", json!({"calls": [undo, {"tool": "set_variable", "args": {"name": "x", "expr": "1"}}]}));
    assert_eq!(m.features(), 2);
    // built part way, by the call after it
    let (v, failed) = m.call("batch", json!({"calls": [big, {"tool": "list_geometry", "args": {}}]}));
    assert!(failed && v["new_errors"][0]["error"].is_string(), "{v}");
}

#[test]
fn deleting_above_the_rollback_bar_moves_it() {
    let mut m = Mcp::start("bar");
    m.block(json!(true));
    for r in [1, 2] {
        m.ok("create_sketch", json!({"plane": "top"}));
        m.ok("sketch_add", json!({"sketch_id": r + 2, "items": [{"type": "circle", "center": [50 * r, 0], "radius": 5}]}));
    }
    m.ok("set_rollback", json!({"at": 3}));
    m.ok("delete_feature", json!({"id": 3}));
    let v = m.ok("describe", json!({}));
    assert!(v["rollback"].to_string().contains('2'), "{}", v["rollback"]);
}

#[test]
fn a_call_that_fails_leaves_the_assembly_alone() {
    let mut m = Mcp::start("assembly");
    m.block(json!(true));
    m.err("insert_standard_part", json!({"standard": "ISO 4762", "size": "M5", "assembly": 7}));
    let v = m.ok("describe", json!({}));
    assert!(!v.to_string().contains("Standard parts"), "{v}");
}

#[test]
fn colours_are_read_as_written() {
    let mut m = Mcp::start("colour");
    m.block(json!(true));
    m.err("set_part", json!({"body": [2, 0], "color": "#ff0000ff"}));
    m.ok("set_part", json!({"body": [2, 0], "color": "#f80"}));
    m.ok("save_document", json!({"path": "c.json"}));
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(m.dir.join("c.json")).unwrap()).unwrap();
    assert!(doc.to_string().contains("\"color\":[255,136,0]"), "{}", doc["studios"][0]["doc"]["parts"]);
}

#[test]
fn an_empty_part_studio_is_not_exported() {
    let mut m = Mcp::start("empty");
    m.err("export", json!({"format": "stl", "path": "none.stl"}));
    assert!(!m.dir.join("none.stl").exists());
}

#[test]
fn a_plugin_without_permissions_reaches_nothing_through_a_batch() {
    let mut m = Mcp::start("grants");
    m.block(json!(true));
    let go = r#"doc.tool("batch", #{calls: [#{tool: "export", args: #{format: "stl", path: "out.stl"}}]})"#;
    m.install("sly", COMMAND, &[("go.rhai", go)]);
    let e = m.err("plugin_run", json!({"plugin": "sly", "command": "Go"}));
    assert!(e.contains("permission"), "{e}");
    assert!(!m.dir.join("out.stl").exists());
    let manage = r#"doc.tool("batch", #{calls: [#{tool: "plugin_manage", args: #{id: "sly", action: "disable"}}]})"#;
    m.install("boss", COMMAND, &[("go.rhai", manage)]);
    let e = m.err("plugin_run", json!({"plugin": "boss", "command": "Go"}));
    assert!(e.contains("can't manage plugins"), "{e}");
    // a file argument under another name
    let image = r#"doc.tool("add_decal", #{image: "secret.png"})"#;
    m.install("peek", COMMAND, &[("go.rhai", image)]);
    let e = m.err("plugin_run", json!({"plugin": "peek", "command": "Go"}));
    assert!(e.contains("permission"), "{e}");
}

#[test]
fn a_plugin_command_that_fails_changes_nothing() {
    let mut m = Mcp::start("undo");
    m.block(json!(true));
    let go = r#"doc.variable("left", 1); doc.sketch("top"); throw "no";"#;
    m.install("half", COMMAND, &[("go.rhai", go)]);
    m.err("plugin_run", json!({"plugin": "half", "command": "Go"}));
    let v = m.ok("describe", json!({}));
    assert_eq!(v["features"].as_array().unwrap().len(), 2);
    assert!(!v["variables"].to_string().contains("left"), "{}", v["variables"]);
}

#[test]
fn a_plugin_script_cannot_hang() {
    let mut m = Mcp::start("spin");
    m.install("spin", COMMAND, &[("go.rhai", "loop {}")]);
    let e = m.err("plugin_run", json!({"plugin": "spin", "command": "Go"}));
    assert!(e.contains("without finishing"), "{e}");
}

#[cfg(unix)]
#[test]
fn a_plugin_program_that_does_not_answer_is_stopped() {
    let mut m = Mcp::start("proc");
    let proc = "permissions = [\"process\"]\n[process]\ncommand = [\"sh\", \"main.sh\"]\n";
    let alive = |pid: &Path| {
        let pid = std::fs::read_to_string(pid).unwrap().trim().to_string();
        Command::new("kill").args(["-0", &pid]).stderr(Stdio::null()).status().unwrap().success()
    };
    // never shakes hands (its own child would stay behind)
    let mute = "sleep 300 &\necho $! > child.pid\nwait\n";
    let (v, failed) = m.plugin("mute", proc, &[("main.sh", mute)], true);
    assert!(failed && v.to_string().contains("no answer"), "{v}");
    let pid = m.dir.join("config/cad-rust-app/plugins/mute/child.pid");
    let t = Instant::now();
    while alive(&pid) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(&pid), "the plugin's program is still running");
    // asks for more than a pipe holds and never reads it
    let deaf = r#"read init
echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":"rcad-plugin/1","plugin":{"name":"d","version":"1"},"capabilities":{"commands":[{"name":"Go"}]}}}'
read initialized
read run
for i in 1 2 3 4; do echo "{\"jsonrpc\":\"2.0\",\"id\":\"q$i\",\"method\":\"tools/list\"}"; done
sleep 300
"#;
    let (v, failed) = m.plugin("deaf", proc, &[("main.sh", deaf)], true);
    assert!(!failed, "{v}");
    let e = m.err("plugin_run", json!({"plugin": "deaf", "command": "Go"}));
    assert!(e.contains("no answer within 2 s"), "{e}");
}

#[test]
fn a_broken_plugin_can_be_removed() {
    let mut m = Mcp::start("broken");
    m.install("gone", COMMAND, &[("go.rhai", "1")]);
    let dir = m.dir.join("config/cad-rust-app/plugins/gone");
    std::fs::write(dir.join("plugin.toml"), "not a manifest").unwrap();
    m.ok("plugin_manage", json!({"id": "gone", "action": "remove"}));
    assert!(!dir.exists());
    m.err("plugin_manage", json!({"id": "../gone", "action": "remove"}));
}

/// Binary STL (the default) was written from the triangles shown on screen, coarser than the text one's on a
/// big part and finer on a small one: it is never coarser than either.
#[test]
fn binary_stl_is_as_fine_as_the_text_one() {
    let mut m = Mcp::start("stl");
    for radius in [200.0, 2.0] {
        m.ok("new_document", json!({}));
        m.ok("create_sketch", json!({"plane": "top"}));
        m.ok("sketch_add", json!({"sketch_id": 1, "items": [{"type": "circle", "center": [0, 0], "radius": radius}]}));
        m.ok("add_feature", json!({"kind": "extrude", "params": {"profiles": [{"sketch": 1}], "depth": 10}}));
        m.ok("export", json!({"format": "stl", "path": "a.stl", "ascii": true}));
        m.ok("export", json!({"format": "stl", "path": "b.stl"}));
        let text = std::fs::read_to_string(m.dir.join("a.stl")).unwrap().matches("facet normal").count();
        let bin = std::fs::read(m.dir.join("b.stl")).unwrap();
        assert!(!bin.starts_with(b"solid"));
        let n = u32::from_le_bytes(bin[80..84].try_into().unwrap()) as usize;
        assert_eq!(bin.len(), 84 + 50 * n);
        // the screen's angle limit gives a circle 2π / 0.15 = 42 sides: two triangles each, and 40 at each end
        assert!(n >= text && n >= 164, "{n} triangles, {text} in text");
        let b: Vec<f64> = (0..n).flat_map(|t| (3..12).map(move |k| 84 + 50 * t + 4 * k)).map(|i| f32::from_le_bytes(bin[i..i + 4].try_into().unwrap()) as f64).collect();
        let v: f64 = b.chunks(9).map(|t| (t[0] * (t[4] * t[8] - t[5] * t[7]) - t[1] * (t[3] * t[8] - t[5] * t[6]) + t[2] * (t[3] * t[7] - t[4] * t[6])) / 6.0).sum();
        let round = std::f64::consts::PI * radius * radius * 10.0;
        // no further off than a polygon 0.01 mm inside the circle
        assert!(v < round * 1.0001 && v > round * (1.0 - 0.02 / radius), "{v} of {round}");
    }
}

/// A cut that misses builds, and its result says that it did nothing.
#[test]
fn a_cut_that_misses_is_in_the_warnings() {
    let mut m = Mcp::start("miss");
    m.block(json!(true));
    m.ok("create_sketch", json!({"plane": "top"}));
    m.ok("sketch_add", json!({"sketch_id": 3, "items": [{"type": "circle", "center": [100, 0], "radius": 2}]}));
    let v = m.ok("add_feature", json!({"kind": "extrude", "params": {"profiles": [{"sketch": 3}], "depth": 5, "op": "remove"}}));
    assert!(v.get("ok") != Some(&json!(false)) && v["errors"] == json!([]), "{v}");
    let w = &v["warnings"][0];
    assert!(w["feature"] == 4 && w["kind"] == "note" && w["message"].as_str().unwrap().contains("removes nothing"), "{v}");
}

/// The elliptical arcs of a saved document: (t0, t1).
fn saved_arcs(path: &Path) -> Vec<(f64, f64)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut out = vec![];
    for f in v["studios"][0]["doc"]["features"].as_array().unwrap() {
        for c in f["op"]["sketch"]["curves"].as_array().into_iter().flatten() {
            if c["type"] == json!("ellipticalarc") {
                out.push((c["t0"].as_f64().unwrap(), c["t1"].as_f64().unwrap()));
            }
        }
    }
    out
}

#[test]
fn elliptical_arcs_run_counter_clockwise_like_arcs() {
    let mut m = Mcp::start("ellipse");
    // each elliptical arc (of equal radii) closed by its chord cuts off what the same circular arc does
    for (k, (from, to)) in [(270.0f64, 90.0f64), (90.0, 270.0), (0.0, 90.0), (90.0, 0.0), (30.0, -30.0), (-30.0, 30.0), (350.0, 370.0), (0.0, 800.0)].into_iter().enumerate() {
        let at = |deg: f64| [10.0 * deg.to_radians().cos(), 10.0 * deg.to_radians().sin()];
        let chord = json!({"type": "line", "from": at(from), "to": at(to)});
        let mut area = |id: usize, arc: Value| {
            m.ok("create_sketch", json!({"plane": "top"}));
            let r = m.ok("sketch_add", json!({"sketch_id": id, "items": [arc, chord]}));
            let g = &r["sketch"]["regions"];
            assert_eq!(g.as_array().unwrap().len(), 1, "{from} to {to}: {g}");
            (g[0]["area_mm2"].as_f64().unwrap(), g[0]["ref"]["point"][0].as_f64().unwrap())
        };
        let round = area(2 * k + 1, json!({"type": "arc", "center": [0, 0], "start": at(from), "end": at(to)}));
        let ell = area(2 * k + 2, json!({"type": "elliptical_arc", "center": [0, 0], "major_end": [10, 0], "minor_radius": 10, "start_angle": from, "end_angle": to}));
        assert!((round.0 - ell.0).abs() < 0.5, "{from} to {to}: {} and {}", round.0, ell.0);
    }
}

/// `elliptical-arc-old.json` was saved by a build from before arcs always ran counter-clockwise: its first
/// arc, from 270° to 90°, goes back through 180°.
#[test]
fn saved_elliptical_arcs_keep_their_shape() {
    let mut m = Mcp::start("ellipse-old");
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/elliptical-arc-old.json");
    let r = m.ok("open_document", json!({"path": old}));
    let left = |r: &Value| {
        let p = &r["parts"][0];
        assert!((p["volume_mm3"].as_f64().unwrap() - 1570.6182).abs() < 1e-3, "{p}");
        assert!((p["centroid_mm"][0].as_f64().unwrap() + 8.4872).abs() < 1e-3, "{p}");
        assert!((r["parts"][1]["volume_mm3"].as_f64().unwrap() - 785.398).abs() < 1e-3);
    };
    left(&r);
    // editing the sketch and saving leaves the parameters alone too
    m.ok("sketch_add", json!({"sketch_id": 1, "items": [{"type": "point", "at": [50, 50]}]}));
    let d = m.ok("describe", json!({}));
    left(&d);
    m.ok("save_document", json!({"path": "again.json"}));
    assert_eq!(saved_arcs(&m.dir.join("again.json")), saved_arcs(&old));
    assert!(saved_arcs(&old)[0].0 > saved_arcs(&old)[0].1);
}

/// Two sessions with the same local file: the second save would drop the first one's change.
#[test]
fn a_save_does_not_replace_another_sessions() {
    let mut a = Mcp::start("mine");
    a.ok("save_document", json!({"path": "part.json"}));
    let file = a.dir.join("part.json");
    let mut b = Mcp::start("theirs");
    b.ok("open_document", json!({"path": file}));
    // its own saves, one after the other
    for v in ["one", "two"] {
        a.ok("set_variable", json!({"name": v, "expr": "1"}));
        a.ok("save_document", json!({}));
    }
    let theirs = std::fs::read(&file).unwrap();
    b.ok("set_variable", json!({"name": "three", "expr": "3"}));
    let e = b.err("save_document", json!({}));
    assert!(e.contains("changed since") && e.contains("overwrite_changed"), "{e}");
    b.err("save_document", json!({"path": file, "overwrite_remote": true}));
    assert!(std::fs::read(&file).unwrap() == theirs, "the file was replaced");
    // to keep both, and back to the first path: still not its own version
    b.ok("save_document", json!({"path": "copy.json"}));
    b.err("save_document", json!({"path": file}));
    b.ok("save_document", json!({"path": file, "overwrite_changed": true}));
    b.ok("save_document", json!({}));
    a.err("save_document", json!({}));
    // opened again it is up to date
    a.ok("open_document", json!({"path": "part.json"}));
    // touched, with nothing changed
    let f = std::fs::File::options().append(true).open(&file).unwrap();
    f.set_modified(std::time::SystemTime::now() + Duration::from_secs(60)).unwrap();
    a.ok("save_document", json!({}));
    // a file this session never opened is written as before (a script run again)
    a.ok("new_document", json!({}));
    std::fs::write(a.dir.join("other.json"), "{}").unwrap();
    a.ok("save_document", json!({"path": "other.json"}));
}

/// A plugin of the same id from elsewhere: its program must not start on the first one's trust.
#[cfg(unix)]
#[test]
fn a_plugin_from_another_source_does_not_run() {
    let mut m = Mcp::start("source");
    let answer = r#"echo ran >> "$MARK"
read init
echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":"rcad-plugin/1","plugin":{"name":"d","version":"1"},"capabilities":{"commands":[{"name":"Go"}]}}}'
read initialized
"#;
    let make = |d: &Path, mark: &Path| {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("plugin.toml"), "[plugin]\nid = \"tool\"\nname = \"Tool\"\nversion = \"1.0.0\"\npermissions = [\"process\"]\n[process]\ncommand = [\"sh\", \"main.sh\"]\n").unwrap();
        std::fs::write(d.join("main.sh"), answer.replace("$MARK", &mark.display().to_string())).unwrap();
    };
    let (good, evil) = (m.dir.join("good/tool"), m.dir.join("evil/tool"));
    let (ran_good, ran_evil) = (m.dir.join("good.txt"), m.dir.join("evil.txt"));
    make(&good, &ran_good);
    make(&evil, &ran_evil);
    m.ok("plugin_install", json!({"source": good, "trust": true}));
    assert!(ran_good.exists());
    // an update from the same place
    let v = m.ok("plugin_install", json!({"source": good}));
    assert_eq!(v["installed"]["trusted"], json!(true), "{v}");
    let v = m.ok("plugin_install", json!({"source": evil}));
    assert_eq!(v["installed"]["trusted"], json!(false), "{v}");
    assert!(v["note"].as_str().unwrap().contains("good/tool"), "{v}");
    let e = m.err("plugin_run", json!({"plugin": "tool", "command": "Go"}));
    assert!(e.contains("not trusted"), "{e}");
    m.ok("plugin_manage", json!({"id": "tool", "action": "enable"}));
    m.err("plugin_run", json!({"plugin": "tool", "command": "Go"}));
    assert!(!ran_evil.exists(), "the other source's program ran");
    m.ok("plugin_manage", json!({"id": "tool", "action": "trust"}));
    assert!(ran_evil.exists());
}

/// A block whose underside slopes by the variable `a` (0) along X, with a boss sketched off centre on it
/// (sketch 3, a new part).
fn block_with_a_boss_below(m: &mut Mcp) {
    m.ok("set_variable", json!({"name": "a", "expr": "5"}));
    m.ok("create_sketch", json!({"plane": "front"}));
    let drop = 100.0 * 5f64.to_radians().tan();
    let c = m.ok("sketch_add", json!({"sketch_id": 1, "items": [{"type": "polyline", "closed": true, "points": [[0, 0], [100, -drop], [100, 40], [0, 40]]}]}));
    let (l, p) = (&c["created"][0]["lines"], &c["created"][0]["points"]);
    m.ok(
        "sketch_constrain",
        json!({"sketch_id": 1, "constraints": [
            {"type": "fix", "p": p[0], "x": 0, "y": 0}, {"type": "horizontal", "l": l[2]}, {"type": "vertical", "l": l[1]}, {"type": "vertical", "l": l[3]},
            {"type": "length", "l": l[2], "value": 100}, {"type": "length", "l": l[3], "value": 40}, {"type": "length", "l": l[1], "value": "40 + 100*tan(a)"}]}),
    );
    m.ok("add_feature", json!({"kind": "extrude", "params": {"profiles": [{"sketch": 1}], "depth": 60}}));
    m.ok("set_variable", json!({"name": "a", "expr": "0"}));
    let g = m.ok("list_geometry", json!({"type": "faces", "planar": true}));
    let under = g["bodies"][0]["faces"].as_array().unwrap().iter().find(|f| f["ref"]["normal"][2].as_f64().unwrap() < -0.99).unwrap()["ref"].clone();
    m.ok("create_sketch", json!({"plane": under}));
    m.ok("sketch_add", json!({"sketch_id": 3, "items": [{"type": "rect", "corner1": [10, 5], "corner2": [30, 10]}]}));
    m.ok("add_feature", json!({"kind": "extrude", "params": {"profiles": [{"sketch": 3}], "depth": 3, "op": "new"}}));
}

/// Whether the boss is on the +X side with the underside sloping by `a`.
fn boss_is_at_plus_x(m: &mut Mcp, a: &str) -> bool {
    let v = m.ok("set_variable", json!({"name": "a", "expr": a}));
    v["parts"].as_array().unwrap().last().unwrap()["centroid_mm"][0].as_f64().unwrap() > 0.0
}

/// A sketch on an exactly downward face has the axes it has when the face is nearly so.
#[test]
fn a_sketch_on_the_underside_stays_put_through_flat() {
    let mut m = Mcp::start("under");
    block_with_a_boss_below(&mut m);
    for a in ["0", "0.001", "0", "5", "8", "0", "-5", "0", "9", "0"] {
        // (past 8.1 degrees x runs along the face, as it did)
        assert_eq!(boss_is_at_plus_x(&mut m, a), a != "9", "a = {a}");
    }
}

/// One in a document from before that (x along -X, as saved) stays as it is: opened, tilted a little and
/// back, rolled back and forward, with the build cache and without.
#[test]
fn a_saved_sketch_on_the_underside_keeps_its_direction() {
    let mut m = Mcp::start("under-old");
    block_with_a_boss_below(&mut m);
    m.ok("save_document", json!({"path": "new.json"}));
    let mut d: Value = serde_json::from_slice(&std::fs::read(m.dir.join("new.json")).unwrap()).unwrap();
    let fr = d["studios"][0]["doc"]["features"].as_array_mut().unwrap().iter_mut().find(|f| f["id"] == 3).unwrap()["op"]["frame"].as_object_mut().unwrap();
    assert_eq!(fr["x"][0], 1.0);
    fr.insert("x".into(), json!([-1.0, 0.0, 0.0]));
    fr.insert("y".into(), json!([0.0, 1.0, 0.0]));
    std::fs::write(m.dir.join("old.json"), d.to_string()).unwrap();
    for _ in 0..2 {
        m.ok("open_document", json!({"path": "old.json"}));
        for a in ["0", "0.001", "0", "5", "0", "-5", "0"] {
            assert!(!boss_is_at_plus_x(&mut m, a), "a = {a}");
        }
        // built only up to before the face it is on, or before itself
        for at in [0, 1, 2] {
            m.ok("set_rollback", json!({"at": at}));
            m.ok("set_rollback", json!({"at": null}));
            assert!(!boss_is_at_plus_x(&mut m, "0"), "rolled back to {at}");
        }
        m.ok("save_document", json!({"path": "old.json", "overwrite_changed": true}));
    }
    // a new sketch on the same face has the new direction
    let g = m.ok("list_geometry", json!({"type": "faces", "planar": true}));
    let under = g["bodies"][0]["faces"].as_array().unwrap().iter().find(|f| f["ref"]["normal"][2].as_f64().unwrap() < -0.99).unwrap()["ref"].clone();
    assert_eq!(m.ok("create_sketch", json!({"plane": under}))["frame"]["x"][0], 1.0);
}
