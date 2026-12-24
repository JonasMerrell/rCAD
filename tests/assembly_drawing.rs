//! Assemblies and drawings end to end, as agents run them: mates that keep to their parts, exports of
//! the assembly as it stands, and dimensions that say what the model measures.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

/// An empty folder to run in.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cad-asm-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run the steps in `dir`; one JSON result for each.
fn run(dir: &Path, steps: &[Value]) -> Vec<Value> {
    let calls: Vec<Value> = steps.iter().map(|s| json!({"tool": s[0], "args": s[1]})).collect();
    let script = dir.join("script.json");
    std::fs::write(&script, serde_json::to_string(&calls).unwrap()).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_rcad")).arg("run").arg(&script).current_dir(dir).output().unwrap();
    let out: Vec<Value> = String::from_utf8_lossy(&o.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(out.len(), steps.len(), "{}", String::from_utf8_lossy(&o.stderr));
    out
}

fn error(r: &Value) -> &str {
    r["error"].as_str().unwrap_or("")
}

/// A box from the origin, `d` high, with circular holes (x, y, radius).
fn plate(w: f64, h: f64, d: &str, holes: &[[f64; 3]]) -> Vec<Value> {
    let mut items = vec![json!({"type": "rect", "corner1": [0, 0], "corner2": [w, h], "dims": true})];
    items.extend(holes.iter().map(|c| json!({"type": "circle", "center": [c[0], c[1]], "radius": c[2]})));
    vec![
        json!(["create_sketch", {"plane": "top"}]),
        json!(["sketch_add", {"sketch_id": 1, "items": items}]),
        json!(["add_feature", {"kind": "extrude", "params": {"profiles": [{"sketch": 1}], "depth": d}}]),
    ]
}

/// A document with one box in each Part Studio.
fn boxes(sizes: &[(f64, &str)]) -> Vec<Value> {
    let mut s = vec![json!(["new_document", {}])];
    for (k, (w, d)) in sizes.iter().enumerate() {
        if k > 0 {
            s.push(json!(["new_part_studio", {"name": format!("Box {k}")}]));
        }
        s.extend(plate(*w, *w, d, &[]));
    }
    s
}

/// Where an instance stands, from an assembly's info.
fn position(r: &Value, id: u64) -> [f64; 3] {
    let x = r["result"]["instances"].as_array().unwrap_or_else(|| panic!("{r}")).iter().find(|x| x["id"] == json!(id)).unwrap();
    [0, 1, 2].map(|k| x["position"][k].as_f64().unwrap())
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
}

fn dims(r: &Value) -> Vec<(String, bool)> {
    let list = r["result"]["dimensions"].as_array().unwrap_or_else(|| panic!("{r}"));
    list.iter().map(|d| (d["text"].as_str().unwrap_or("").to_string(), d["dangling"] == json!(true))).collect()
}

/// The scene of a web page exported with its files beside it.
fn scene(dir: &Path, name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{name}.json"))).unwrap()).unwrap()
}

/// The texts of an exported SVG.
fn texts(path: &Path) -> Vec<String> {
    let s = std::fs::read_to_string(path).unwrap();
    s.split("</text>").filter_map(|t| t.rsplit_once('>').map(|t| t.1.to_string())).collect()
}

/// A connector whose axis has no direction made the pose NaN, and the saved document couldn't be opened.
#[test]
fn a_connector_needs_a_direction() {
    let dir = scratch("direction");
    let mut s = boxes(&[(10.0, "5"), (12.0, "15")]);
    s.push(json!(["create_assembly", {}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 0}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 1, "position": [50, 0, 0]}]));
    let b = json!({"instance": 2, "face": [6, 6, 0]});
    s.push(json!(["assembly_mate", {"assembly": 0, "kind": "revolute", "a": {"instance": 1, "origin": [0, 0, 0], "z": [0, 0, 0]}, "b": b}]));
    s.push(json!(["assembly_mate", {"assembly": 0, "kind": "fastened", "a": {"instance": 1, "origin": [0, 0, 0], "z": [0, 0, 1], "x": [0, 0, 2]}, "b": b}]));
    // an x that leans is put square to z
    s.push(json!(["assembly_mate", {"assembly": 0, "kind": "fastened", "a": {"instance": 1, "origin": [0, 0, 5], "z": [0, 0, 1], "x": [1, 0, 1]}, "b": b}]));
    s.push(json!(["save_document", {"path": "a.json"}]));
    s.push(json!(["open_document", {"path": "a.json"}]));
    let o = run(&dir, &s);
    let n = o.len();
    assert!(error(&o[n - 5]).contains("z can't be"), "{}", o[n - 5]);
    assert!(error(&o[n - 4]).contains("across z"), "{}", o[n - 4]);
    assert_eq!(o[n - 3]["result"]["failed_mates"], json!([]), "{}", o[n - 3]);
    assert_eq!(error(&o[n - 1]), "");
}

/// A part changed after the assembly was last looked at: the exports have the parts where the mates put them.
#[test]
fn exports_follow_a_changed_part() {
    let dir = scratch("stale");
    let mut s = vec![json!(["new_document", {}]), json!(["set_variable", {"name": "t", "expr": "10"}])];
    s.extend(plate(40.0, 40.0, "t", &[]));
    s.push(json!(["new_part_studio", {"name": "Block"}]));
    s.extend(plate(10.0, 10.0, "5", &[]));
    s.push(json!(["create_assembly", {}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 0}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 1, "position": [60, 0, 0]}]));
    s.push(json!(["assembly_mate", {"assembly": 0, "kind": "fastened", "a": {"instance": 1, "face": [20, 20, 10]}, "b": {"instance": 2, "face": [5, 5, 0]}}]));
    s.push(json!(["switch_part_studio", {"index": 0}]));
    s.push(json!(["set_variable", {"name": "t", "expr": "30"}]));
    s.push(json!(["export", {"format": "step", "path": "a.step", "assembly": 0}]));
    s.push(json!(["set_variable", {"name": "t", "expr": "50"}]));
    s.push(json!(["export_web", {"path": "a.html", "assembly": 0, "inline": false}]));
    s.push(json!(["set_variable", {"name": "t", "expr": "70"}]));
    s.push(json!(["render_assembly", {"assembly": 0, "view": "front", "path": "a.png"}]));
    s.push(json!(["assembly_info", {"assembly": 0}]));
    s.push(json!(["render_assembly", {"assembly": 0, "view": "front", "path": "b.png"}]));
    let o = run(&dir, &s);
    assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
    // the block's top, on the plate
    let step = std::fs::read_to_string(dir.join("a.step")).unwrap();
    let top = step.split("CARTESIAN_POINT").filter_map(|p| p.split_once(",(")?.1.split_once(')')?.0.split(',').nth(2)?.trim().parse::<f64>().ok()).fold(0.0, f64::max);
    assert!((top - 35.0).abs() < 1e-3, "{top}");
    let height = scene(&dir, "a")["nodes"][1]["base"][11].as_f64().unwrap();
    assert!((height - 50.0).abs() < 1e-3, "on the web page the block is at {height}");
    assert!(std::fs::read(dir.join("a.png")).unwrap() == std::fs::read(dir.join("b.png")).unwrap(), "the picture has the block where it was before");
}

/// A sub-assembly of three boxes in a row, and in a second assembly a box on the middle one.
fn nested() -> Vec<Value> {
    let mut s = boxes(&[(10.0, "5"), (12.0, "15"), (14.0, "25")]);
    s.push(json!(["create_assembly", {"name": "Sub"}]));
    for k in 0..3 {
        s.push(json!(["assembly_insert", {"assembly": 0, "studio": k, "position": [30 * k, 0, 0], "fixed": true}]));
    }
    s.push(json!(["create_assembly", {"name": "Top"}]));
    s.push(json!(["assembly_insert", {"assembly": 1, "sub_assembly": 0}]));
    s.push(json!(["assembly_insert", {"assembly": 1, "studio": 0, "position": [0, 100, 0]}]));
    s.push(json!(["assembly_mate", {"assembly": 1, "kind": "fastened", "a": {"instance": 1, "face": [36, 6, 15]}, "b": {"instance": 2, "face": [5, 5, 0]}}]));
    s
}

#[test]
fn a_mate_into_a_sub_assembly_keeps_to_its_part() {
    let dir = scratch("nested");
    let info = json!(["assembly_info", {"assembly": 1}]);
    let after = |change: Value| {
        let mut s = nested();
        s.push(change);
        s.push(info.clone());
        let o = run(&dir, &s);
        assert!(close(position(&o[o.len() - 3], 2), [31.0, 1.0, 15.0]), "{}", o[o.len() - 3]);
        o[o.len() - 1].clone()
    };
    // the part before it is deleted: it isn't put on the one behind
    let r = after(json!(["assembly_move", {"assembly": 0, "instance": 1, "delete": true}]));
    assert!(close(position(&r, 2), [31.0, 1.0, 15.0]), "{r}");
    assert_eq!(r["result"]["failed_mates"], json!([]));
    // its part is moved: it goes along
    let r = after(json!(["assembly_move", {"assembly": 0, "instance": 2, "position": [100, 0, 0]}]));
    assert!(close(position(&r, 2), [101.0, 1.0, 15.0]), "{r}");
    assert_eq!(r["result"]["failed_mates"], json!([]));
    // its part is hidden: it still holds
    let r = after(json!(["assembly_move", {"assembly": 0, "instance": 2, "hidden": true}]));
    assert!(close(position(&r, 2), [31.0, 1.0, 15.0]), "{r}");
    assert_eq!(r["result"]["failed_mates"], json!([]));
    // its part is deleted: the mate says so
    let r = after(json!(["assembly_move", {"assembly": 0, "instance": 2, "delete": true}]));
    assert_eq!(r["result"]["failed_mates"].as_array().map(|f| f.len()), Some(1), "{r}");
}

/// A sub-assembly whose own mates have to be solved again is, when only the assembly above is looked at.
#[test]
fn a_sub_assembly_settles_with_the_one_above() {
    let dir = scratch("settle");
    let mut s = vec![json!(["new_document", {}]), json!(["set_variable", {"name": "t", "expr": "10"}])];
    s.extend(plate(40.0, 40.0, "t", &[]));
    s.push(json!(["new_part_studio", {"name": "Block"}]));
    s.extend(plate(10.0, 10.0, "5", &[]));
    let on = |asm: u64, a: Value| json!(["assembly_mate", {"assembly": asm, "kind": "fastened", "a": a, "b": {"instance": 2, "face": [5, 5, 0]}}]);
    s.push(json!(["create_assembly", {"name": "Sub"}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 0}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 1}]));
    s.push(on(0, json!({"instance": 1, "face": [20, 20, 10]})));
    s.push(json!(["create_assembly", {"name": "Top"}]));
    s.push(json!(["assembly_insert", {"assembly": 1, "sub_assembly": 0}]));
    s.push(json!(["assembly_insert", {"assembly": 1, "studio": 1}]));
    // on top of the block in the sub-assembly
    s.push(on(1, json!({"instance": 1, "face": [20, 20, 15]})));
    s.push(json!(["switch_part_studio", {"index": 0}]));
    s.push(json!(["set_variable", {"name": "t", "expr": "30"}]));
    s.push(json!(["assembly_info", {"assembly": 1}]));
    let o = run(&dir, &s);
    let r = &o[o.len() - 1];
    assert!((position(r, 2)[2] - 35.0).abs() < 1e-3, "{r}");
    assert_eq!(r["result"]["failed_mates"], json!([]));
}

#[test]
fn mates_beyond_their_limits_and_dead_relations_are_reported() {
    let dir = scratch("limits");
    let mut s = boxes(&[(10.0, "5"), (12.0, "15")]);
    let at = |i: u64| json!({"instance": i, "origin": [0, 0, 0], "z": [0, 0, 1]});
    let mate = |kind: &str, more: Value| {
        let mut m = json!({"assembly": 0, "kind": kind, "a": at(1), "b": at(2), "flip": true});
        m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!(["assembly_mate", m])
    };
    s.push(json!(["create_assembly", {}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 0}]));
    s.push(json!(["assembly_insert", {"assembly": 0, "studio": 1}]));
    s.push(mate("slider", json!({"limits": [0, 10]})));
    s.push(json!(["assembly_relation", {"assembly": 0, "kind": "gear", "mate_a": 3, "mate_b": 3}]));
    s.push(json!(["assembly_relation", {"assembly": 0, "kind": "screw", "mate_a": 3}]));
    s.push(json!(["assembly_relation", {"assembly": 0, "kind": "rack", "mate_a": 3}]));
    s.push(json!(["assembly_move", {"assembly": 0, "instance": 2, "position": [0, 0, 40], "fixed": true}]));
    let o = run(&dir, &s);
    let n = o.len();
    assert_eq!(o[n - 5]["result"]["failed_mates"], json!([]));
    for r in &o[n - 4..n - 1] {
        assert!(!error(r).is_empty(), "a relation that does nothing: {r}");
    }
    assert_eq!(o[n - 1]["result"]["failed_mates"], json!([3]), "{}", o[n - 1]);
}

/// On the page a hinge past half a turn stands within its limits, and an exploded part takes no other along.
#[test]
fn the_web_page_agrees_with_the_editor() {
    let dir = scratch("web");
    let mut s = boxes(&[(10.0, "5"), (12.0, "15")]);
    let at = |i: u64| json!({"instance": i, "origin": [0, 0, 0], "z": [0, 0, 1]});
    s.push(json!(["create_assembly", {}]));
    for _ in 0..3 {
        s.push(json!(["assembly_insert", {"assembly": 0, "studio": 1}]));
    }
    s.push(json!(["assembly_mate", {"assembly": 0, "kind": "revolute", "a": at(1), "b": at(2), "flip": true, "limits": [0, 300]}]));
    s.push(json!(["assembly_mate", {"assembly": 0, "kind": "fastened", "a": at(2), "b": at(3), "flip": true, "offset": 20}]));
    for _ in 0..4 {
        s.push(json!(["assembly_move", {"assembly": 0, "instance": 2, "rotate": {"axis": [0, 0, 1], "angle": 60}}]));
    }
    s.push(json!(["assembly_explode", {"assembly": 0, "steps": [{"instances": [2], "direction": [1, 0, 0], "distance": 50}]}]));
    s.push(json!(["export_web", {"path": "a.html", "assembly": 0, "inline": false}]));
    let o = run(&dir, &s);
    assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
    let scene = scene(&dir, "a");
    let nodes = scene["nodes"].as_array().unwrap();
    let home = nodes.iter().find_map(|n| n["joint"]["home"].as_f64()).unwrap();
    assert!((home - 240.0).abs() < 0.1, "{home}");
    // the third part rides on the second: on the page it has to go back as far as the second goes out
    let way = |n: &Value| (0..3).map(|k| n["explode"][k].as_f64().unwrap_or(0.0).powi(2)).sum::<f64>().sqrt();
    assert!((way(&nodes[1]) - 50.0).abs() < 1e-6 && (way(&nodes[2]) - 50.0).abs() < 1e-6, "{nodes:?}");
}

/// Features that add edges to a part renumber the others; dimensions stay on the edges they were on.
#[test]
fn dimensions_keep_to_their_edges() {
    let dir = scratch("edges");
    let after = |change: Value| {
        let mut s = vec![json!(["new_document", {}]), json!(["set_variable", {"name": "t", "expr": "8"}])];
        s.extend(plate(60.0, 40.0, "t", &[[15.0, 20.0, 4.0], [45.0, 20.0, 6.0]]));
        s.push(json!(["create_drawing", {}]));
        let dim = |kind: &str, more: Value| {
            let mut m = json!({"type": "dimension", "view": 2, "kind": kind});
            m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            m
        };
        s.push(json!(["drawing_add", {"drawing": 0, "items": [
            dim("diameter", json!({"a": [15, 20], "radius": 4})),
            dim("diameter", json!({"a": [45, 20], "radius": 6})),
            dim("horizontal", json!({"a": [0, 0], "b": [60, 0]})),
            dim("vertical", json!({"a": [60, 0], "b": [60, 40]})),
            dim("horizontal", json!({"a": [0, 0], "b": [15, 20]})),
        ]}]));
        s.push(change);
        s.push(json!(["drawing_info", {"drawing": 0}]));
        let o = run(&dir, &s);
        assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
        dims(&o[o.len() - 1])
    };
    let want = |lost: &[usize]| -> Vec<(String, bool)> { ["Ø8", "Ø12", "60", "40", "15"].iter().enumerate().map(|(i, t)| (t.to_string(), lost.contains(&i))).collect() };
    let edge = |kind: &str, param: &str, at: [f64; 3]| json!(["add_feature", {"kind": kind, "params": {"edges": [{"kind": "edge", "point": at}], param: 5}}]);
    // a corner none of them is on
    assert_eq!(after(edge("fillet", "radius", [60.0, 40.0, 4.0]))[..3], want(&[])[..3]);
    // the corner at the origin: the two that measure from it have lost it, and say so
    assert_eq!(after(edge("chamfer", "distance", [0.0, 0.0, 4.0])), want(&[2, 4]));
    // a size that changes is followed as before
    assert_eq!(after(json!(["set_variable", {"name": "t", "expr": "20"}])), want(&[]));
    assert_eq!(after(json!(["sketch_constrain", {"sketch_id": 1, "constraints": [{"type": "diameter", "c": 10, "value": 10}]}])).len(), 5);
}

/// The dimensions of a saved document's first drawing.
fn saved_dims(dir: &Path, file: &str) -> Vec<Value> {
    let d: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap();
    d["drawings"][0]["dims"].as_array().unwrap().clone()
}

/// A plate as wide as variable `w` with two holes, dimensioned in its top view, saved as d.json.
fn dimensioned_plate() -> Vec<Value> {
    let mut s = vec![json!(["new_document", {}]), json!(["set_variable", {"name": "w", "expr": "60"}])];
    s.extend([
        json!(["create_sketch", {"plane": "top"}]),
        json!(["sketch_add", {"sketch_id": 1, "items": [
            {"type": "rect", "corner1": [0, 0], "corner2": [60, 40], "dims": {"width": "w", "height": "40"}},
            {"type": "circle", "center": [15, 20], "radius": 4},
            {"type": "circle", "center": [45, 20], "radius": 6},
        ]}]),
        json!(["add_feature", {"kind": "extrude", "params": {"profiles": [{"sketch": 1}], "depth": "8"}}]),
        json!(["create_drawing", {}]),
        json!(["drawing_add", {"drawing": 0, "items": [
            {"type": "dimension", "view": 2, "kind": "diameter", "a": [15, 20], "radius": 4},
            {"type": "dimension", "view": 2, "kind": "diameter", "a": [45, 20], "radius": 6},
            {"type": "dimension", "view": 2, "kind": "horizontal", "a": [0, 0], "b": [60, 0]},
            {"type": "dimension", "view": 1, "kind": "vertical", "a": [0, 0], "b": [0, 8]},
        ]}]),
        json!(["save_document", {"path": "d.json"}]),
    ]);
    s
}

/// A dimension knows its edge by name: it stays on it when the part's edges are renumbered and move at the
/// same time, and is lost with it.
#[test]
fn dimensions_know_their_edges_by_name() {
    let dir = scratch("names");
    let fillet = |at: [f64; 3]| json!(["add_feature", {"kind": "fillet", "params": {"edges": [{"kind": "edge", "point": at}], "radius": 5}}]);
    let o = run(&dir, &dimensioned_plate());
    assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
    for d in saved_dims(&dir, "d.json") {
        for a in d["anchors"].as_array().unwrap() {
            assert_eq!(a["name"]["faces"].as_array().map(|f| f.len()), Some(2), "{d}");
        }
    }
    let after = |change: &[Value]| {
        let mut s = vec![json!(["open_document", {"path": "d.json"}])];
        s.extend(change.iter().cloned());
        s.push(json!(["drawing_info", {"drawing": 0}]));
        let o = run(&dir, &s);
        assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
        dims(&o[o.len() - 1])
    };
    let is = |t: &[(&str, bool)]| t.iter().map(|(t, l)| (t.to_string(), *l)).collect::<Vec<_>>();
    let wider = json!(["set_variable", {"name": "w", "expr": "80"}]);
    assert_eq!(after(&[]), is(&[("Ø8", false), ("Ø12", false), ("60", false), ("8", false)]));
    // corners none of them is on are rounded, and the plate gets wider, all at once
    let both = [fillet([60.0, 40.0, 4.0]), fillet([0.0, 40.0, 4.0]), wider.clone()];
    assert_eq!(after(&both), is(&[("Ø8", false), ("Ø12", false), ("80", false), ("8", false)]));
    // the corner at the origin goes, and with it one end of the width and the edge the height is on
    assert_eq!(after(&[fillet([0.0, 0.0, 4.0]), wider]), is(&[("Ø8", false), ("Ø12", false), ("60", true), ("8", true)]));
    // the first hole goes: its dimension doesn't move on to the other
    let gone = json!(["add_feature", {"kind": "deleteFace", "params": {"faces": [{"kind": "face", "point": [19, 20, 4], "normal": [-1, 0, 0]}]}}]);
    assert_eq!(after(&[gone]), is(&[("Ø8", true), ("Ø12", false), ("60", false), ("8", false)]));
    // and is back on its own edge with it
    let mut s = vec![json!(["open_document", {"path": "d.json"}]), fillet([0.0, 0.0, 4.0]), json!(["drawing_info", {"drawing": 0}])];
    s.extend([json!(["delete_feature", {"id": 3}]), json!(["drawing_info", {"drawing": 0}])]);
    let o = run(&dir, &s);
    assert_eq!(dims(&o[o.len() - 1]), is(&[("Ø8", false), ("Ø12", false), ("60", false), ("8", false)]), "{o:?}");
}

/// A drawing from before edges had names: opening and saving it changes nothing on it, and it follows the
/// numbers as it did.
#[test]
fn drawings_without_edge_names_stay_as_they_are() {
    let dir = scratch("old");
    run(&dir, &dimensioned_plate());
    let mut d: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("d.json")).unwrap()).unwrap();
    for x in d["drawings"][0]["dims"].as_array_mut().unwrap() {
        for a in x["anchors"].as_array_mut().unwrap() {
            a.as_object_mut().unwrap().remove("name");
        }
    }
    std::fs::write(dir.join("old.json"), serde_json::to_string(&d).unwrap()).unwrap();
    let o = run(&dir, &[
        json!(["open_document", {"path": "old.json"}]),
        json!(["drawing_info", {"drawing": 0}]),
        json!(["save_document", {"path": "again.json"}]),
        json!(["set_variable", {"name": "w", "expr": "80"}]),
        json!(["drawing_info", {"drawing": 0}]),
    ]);
    assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
    // (several edges come to every one of these places, so none can be named for certain)
    assert_eq!(json!(saved_dims(&dir, "again.json")), d["drawings"][0]["dims"]);
    let t: Vec<String> = dims(&o[4]).into_iter().map(|d| d.0).collect();
    assert_eq!(t, ["Ø8", "Ø12", "80", "8"]);
}

/// In a drawing of an assembly a dimension stays on its own part when another comes or goes before it.
#[test]
fn dimensions_keep_to_their_part_of_an_assembly() {
    let dir = scratch("asm-names");
    let mut s = boxes(&[(20.0, "5")]);
    s.push(json!(["create_assembly", {}]));
    for x in [0, 100, 200] {
        s.push(json!(["assembly_insert", {"assembly": 0, "studio": 0, "position": [x, 0, 0]}]));
    }
    s.push(json!(["create_drawing", {"standard_views": false}]));
    s.push(json!(["drawing_add", {"drawing": 0, "items": [
        {"type": "view", "assembly": 0, "dir": "top"},
        {"type": "dimension", "view": 1, "kind": "horizontal", "a": [200, 0], "b": [220, 0]},
    ]}]));
    // the first part goes (the third is now number 2), and the third moves on
    s.push(json!(["assembly_move", {"assembly": 0, "instance": 1, "hidden": true}]));
    s.push(json!(["assembly_move", {"assembly": 0, "instance": 3, "position": [250, 0, 0]}]));
    s.push(json!(["drawing_info", {"drawing": 0}]));
    let o = run(&dir, &s);
    assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
    let d = &o[o.len() - 1]["result"]["dimensions"][0];
    assert!(d["dangling"].is_null() && d["a"][0] == json!(250.0) && d["b"][0] == json!(270.0), "{d}");
}

#[test]
fn callouts_and_tolerances_say_what_they_mean() {
    let dir = scratch("text");
    // a counterbored hole in an inch document
    let mut s = vec![json!(["new_document", {"units": "in"}])];
    s.extend(plate(76.2, 50.8, "0.5", &[]));
    s.push(json!(["create_sketch", {"plane": {"kind": "face", "point": [5, 5, 12.7], "normal": [0, 0, 1]}}]));
    s.push(json!(["sketch_add", {"sketch_id": 3, "items": [{"type": "point", "at": [25.4, 25.4]}]}]));
    s.push(json!(["add_feature", {"kind": "hole", "params": {"points": [{"kind": "sketch_point", "sketch": 3, "point": 1}], "diameter": "0.25", "hole_type": "counterbore", "cb_diameter": "0.5", "cb_depth": "0.25", "through": false, "depth": "0.4"}}]));
    s.push(json!(["create_drawing", {}]));
    s.push(json!(["drawing_add", {"drawing": 0, "items": [{"type": "auto_dimensions", "view": 2}]}]));
    s.push(json!(["drawing_info", {"drawing": 0}]));
    let o = run(&dir, &s);
    let d = dims(&o[o.len() - 1]);
    assert!(d.iter().any(|t| t.0 == "Ø0.25 ↧0.4\n⌴Ø0.5 ↧0.25"), "{d:?}");

    // tolerances finer than the drawing's decimals, limits with a prefix, an angle with a tolerance
    let mut s = vec![json!(["new_document", {}])];
    s.extend(plate(60.0, 40.0, "8", &[]));
    s.push(json!(["create_drawing", {}]));
    s.push(json!(["drawing_add", {"drawing": 0, "items": [
        {"type": "title", "decimals": 1},
        {"type": "dimension", "view": 2, "kind": "horizontal", "a": [0, 0], "b": [60, 0], "tolerance": 0.05},
        {"type": "dimension", "view": 2, "kind": "vertical", "a": [0, 0], "b": [0, 40], "tolerance": {"plus": 0.02, "minus": 0}},
        {"type": "dimension", "view": 2, "kind": "horizontal", "a": [0, 40], "b": [60, 40], "tolerance": {"plus": 0.02, "minus": 0.01, "limits": true}, "prefix": "2× "},
        {"type": "dimension", "view": 2, "kind": "angle", "a": [0, 0], "b": [60, 0], "line2": [[0, 0], [0, 40]], "tolerance": 0.5, "suffix": " TYP"},
    ]}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "t.svg"}]));
    let o = run(&dir, &s);
    assert!(o.iter().all(|r| error(r).is_empty()), "{o:?}");
    let t = texts(&dir.join("t.svg"));
    for want in ["60.0 ±0.05", "+0.02", "+0.00", "2× ", "60.02", "59.99", "90° ±0.5° TYP"] {
        assert!(t.iter().any(|x| x.trim() == want.trim()), "{want}: {t:?}");
    }
}

/// Both limits of a tolerance can be on one side of the size; one the wrong way round is refused.
#[test]
fn tolerances_with_both_limits_on_one_side() {
    let dir = scratch("one-side");
    let mut s = vec![json!(["new_document", {}])];
    s.extend(plate(60.0, 40.0, "8", &[]));
    s.push(json!(["create_drawing", {}]));
    let dim = |tol: Value| json!(["drawing_add", {"drawing": 0, "items": [{"type": "dimension", "view": 2, "kind": "horizontal", "a": [0, 0], "b": [60, 0], "tolerance": tol}]}]);
    for t in [
        json!({"deviations": [0.03, 0.01]}),
        json!({"deviations": [-0.01, -0.03]}),
        json!({"deviations": [0.03, 0.01], "limits": true}),
        // as it always was: how far below, whichever sign it is written with
        json!({"plus": 0.1, "minus": 0.05}),
        json!({"plus": 0.1, "minus": -0.05}),
    ] {
        s.push(dim(t));
    }
    let good = s.len();
    for t in [json!({"deviations": [0.01, 0.03]}), json!({"plus": -0.05, "minus": 0.02}), json!({"deviations": [0.03, 0.01], "plus": 0.1})] {
        s.push(dim(t));
    }
    s.push(json!(["save_document", {"path": "t.json"}]));
    s.push(json!(["open_document", {"path": "t.json"}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "t.svg"}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "t.dxf"}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "t.pdf"}]));
    s.push(json!(["drawing_info", {"drawing": 0}]));
    let o = run(&dir, &s);
    assert!(o[..good].iter().all(|r| error(r).is_empty()), "{o:?}");
    assert!(error(&o[good]).contains("upper limit (+0.01) is below its lower limit (+0.03)"), "{}", o[good]);
    assert!(error(&o[good + 1]).contains("upper limit (−0.05) is below its lower limit (−0.02)"), "{}", o[good + 1]);
    assert!(error(&o[good + 2]).contains("without plus and minus"), "{}", o[good + 2]);
    let list = o[o.len() - 1]["result"]["dimensions"].as_array().unwrap();
    let texts_now: Vec<&str> = list.iter().map(|d| d["tolerance_text"].as_str().unwrap()).collect();
    let want = ["+0.03/+0.01", "−0.01/−0.03", "60.03/60.01", "+0.1/−0.05", "+0.1/−0.05"];
    assert_eq!(texts_now, want);
    assert_eq!(list[0]["deviations"], json!([0.03, 0.01]));
    let t = texts(&dir.join("t.svg"));
    for w in ["+0.03", "+0.01", "−0.01", "−0.03", "60.03", "60.01", "−0.05"] {
        assert!(t.iter().any(|x| x.trim() == w), "{w}: {t:?}");
    }
    let dxf = std::fs::read_to_string(dir.join("t.dxf")).unwrap();
    assert!(dxf.contains("+0.03/+0.01") && dxf.contains("60.03/60.01"));
    // (as the PDF writes a minus)
    let pdf = String::from_utf8_lossy(&std::fs::read(dir.join("t.pdf")).unwrap()).into_owned();
    assert!(pdf.contains("(+0.03)") && pdf.contains("(+0.01)"));
}

/// On an isometric view dimensions say what the model measures, or are refused; never a foreshortened size.
#[test]
fn isometric_dimensions_show_the_true_size() {
    let dir = scratch("iso");
    let mut s = vec![json!(["new_document", {}]), json!(["set_variable", {"name": "t", "expr": "30"}])];
    s.extend(plate(60.0, 40.0, "t", &[[30.0, 20.0, 8.0]]));
    s.push(json!(["create_drawing", {"standard_views": false}]));
    s.push(json!(["drawing_add", {"drawing": 0, "items": [{"type": "view", "dir": "iso", "position": [150, 150], "scale": 1}]}]));
    // where a model point is in the view: x along (1, 1, 0), z up
    let at = |p: [f64; 3]| {
        let (r2, r6) = (2f64.sqrt(), 6f64.sqrt());
        json!([(p[0] + p[1]) / r2, (p[1] - p[0] + 2.0 * p[2]) / r6])
    };
    let dim = |kind: &str, a: [f64; 3], b: [f64; 3], more: Value| {
        let mut m = json!({"type": "dimension", "view": 1, "kind": kind, "a": at(a), "b": at(b)});
        m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!(["drawing_add", {"drawing": 0, "items": [m]}])
    };
    // the corner nearest the viewer
    let near = [60.0, 0.0, 30.0];
    let good = [
        dim("aligned", near, [0.0, 0.0, 30.0], json!({})),
        dim("aligned", near, [60.0, 40.0, 30.0], json!({"tolerance": 0.1})),
        dim("aligned", near, [60.0, 0.0, 0.0], json!({})),
        // not along one edge: the straight distance between the corners
        dim("aligned", [0.0, 0.0, 30.0], [60.0, 40.0, 30.0], json!({})),
        dim("angle", near, [0.0, 0.0, 30.0], json!({"line2": [at(near), at([60.0, 40.0, 30.0])]})),
        dim("diameter", [30.0, 20.0, 30.0], [38.0, 20.0, 30.0], json!({})),
        dim("radius", [30.0, 20.0, 30.0], [30.0, 12.0, 30.0], json!({})),
    ];
    let bad = [
        (dim("horizontal", near, [0.0, 0.0, 30.0], json!({})), "horizontal length"),
        (dim("vertical", near, [0.0, 0.0, 30.0], json!({})), "vertical length"),
        (dim("aligned", near, [200.0, 0.0, 0.0], json!({})), "true length"),
        (dim("radius", near, [60.0, 40.0, 30.0], json!({})), "centre of one of the model's circles"),
        // the top's front edge and the upright edge at (60, 40), which don't meet
        (dim("angle", near, [0.0, 0.0, 30.0], json!({"line2": [at([60.0, 40.0, 30.0]), at([60.0, 40.0, 0.0])]})), "don't meet"),
    ];
    let n = s.len();
    s.extend(good.iter().cloned().chain(bad.iter().map(|b| b.0.clone())));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "i.svg"}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "i.dxf"}]));
    s.push(json!(["drawing_info", {"drawing": 0}]));
    s.push(json!(["set_variable", {"name": "t", "expr": "45"}]));
    s.push(json!(["drawing_info", {"drawing": 0}]));
    s.push(json!(["save_document", {"path": "i.json"}]));
    let o = run(&dir, &s);
    for r in &o[n..n + good.len()] {
        assert!(error(r).is_empty(), "{r}");
    }
    for (r, (_, why)) in o[n + good.len()..].iter().zip(&bad) {
        assert!(error(r).contains(why), "{why}: {r}");
    }
    let got = |r: &Value| dims(r).into_iter().map(|d| d.0).collect::<Vec<_>>();
    assert_eq!(got(&o[o.len() - 4]), ["60", "40", "30", "72.111", "90°", "Ø16", "R8"]);
    let t = texts(&dir.join("i.svg"));
    for w in ["60", "40 ±0.1", "30", "72.111", "90°", "Ø16", "R8"] {
        assert!(t.iter().any(|x| x.trim() == w), "{w}: {t:?}");
    }
    assert!(std::fs::read_to_string(dir.join("i.dxf")).unwrap().contains("72.111"));
    // and they follow the model
    assert_eq!(got(&o[o.len() - 2]), ["60", "40", "45", "72.111", "90°", "Ø16", "R8"]);

    // a drawing from before, with a horizontal dimension on the view: no number, and it says why
    let mut d: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("i.json")).unwrap()).unwrap();
    for x in d["drawings"][0]["dims"].as_array_mut().unwrap() {
        x.as_object_mut().unwrap().remove("anchors");
    }
    d["drawings"][0]["dims"][0]["kind"] = json!(1);
    std::fs::write(dir.join("old.json"), serde_json::to_string(&d).unwrap()).unwrap();
    let o = run(&dir, &[json!(["open_document", {"path": "old.json"}]), json!(["drawing_info", {"drawing": 0}])]);
    assert_eq!(got(&o[1]), ["?", "40", "45", "72.111", "90°", "Ø16", "R8"]);
    assert!(o[1]["result"]["warnings"].to_string().contains("shows no size"), "{}", o[1]["result"]["warnings"]);
}

/// A dimension on a detail view lies on the detail's lines, and follows the model.
#[test]
fn dimensions_on_a_detail_view() {
    let dir = scratch("detail");
    let mut s = vec![json!(["new_document", {}]), json!(["set_variable", {"name": "r", "expr": "4"}])];
    s.extend(plate(60.0, 40.0, "8", &[[45.0, 20.0, 4.0]]));
    s.push(json!(["create_drawing", {}]));
    s.push(json!(["drawing_add", {"drawing": 0, "items": [
        {"type": "detail", "view": 2, "center": [45, 20], "radius": 10, "position": [300, 60], "scale": 4},
        {"type": "dimension", "view": 5, "kind": "horizontal", "a": [45, 20], "b": [49, 20], "offset": 20},
    ]}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "d.svg"}]));
    s.push(json!(["export_drawing", {"drawing": 0, "path": "d.dxf"}]));
    s.push(json!(["sketch_constrain", {"sketch_id": 1, "constraints": [{"type": "diameter", "c": 10, "value": 12}]}]));
    s.push(json!(["drawing_info", {"drawing": 0}]));
    s.push(json!(["drawing_add", {"drawing": 0, "items": [{"type": "view", "dir": "front", "scale": 0}]}]));
    let o = run(&dir, &s);
    // the dimension's own points in the DXF: the hole's centre at the detail's position, and 4 mm on at 4:1
    let dxf = std::fs::read_to_string(dir.join("d.dxf")).unwrap();
    let dim = dxf.split("\nDIMENSION\n").nth(1).expect("a dimension");
    let l: Vec<&str> = dim.lines().map(|l| l.trim()).collect();
    let code = |c: &str| l.chunks(2).find(|p| p[0] == c).and_then(|p| p[1].parse::<f64>().ok()).unwrap_or_else(|| panic!("{c}: {dim}"));
    let mut xs = [code("13"), code("14")];
    xs.sort_by(f64::total_cmp);
    assert!((xs[0] - 300.0).abs() < 1e-3 && (xs[1] - 316.0).abs() < 1e-3, "{xs:?}");
    let n = o.len();
    assert_eq!(error(&o[n - 3]), "");
    assert_eq!(dims(&o[n - 2]), vec![("6".to_string(), false)]);
    assert!(error(&o[n - 1]).contains("scale"), "{}", o[n - 1]);
}
