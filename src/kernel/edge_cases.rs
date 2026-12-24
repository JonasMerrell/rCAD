//! Features at the edges of what they take: zero, negative and too large values, surfaces next to solids, and
//! references after something before them changed.

use super::*;
use crate::doc::{Document, Op, OriginPlane, Ref};
use crate::sketch::{Geom, Sketch};
use serde_json::{json, Value};

fn top() -> Value {
    json!({"kind": "origin_plane", "plane": OriginPlane::Top})
}

/// A sketch of rectangles (corner, corner) and circles (centre, radius).
fn sketch(doc: &mut Document, plane: Value, rects: &[[f64; 4]], circles: &[[f64; 3]]) -> FeatId {
    let mut s = Sketch::default();
    for r in rects {
        let p: Vec<_> = [(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])].iter().map(|&(x, y)| s.add_point(DVec2::new(x, y))).collect();
        for i in 0..4 {
            s.add_curve(Geom::Line { a: p[i], b: p[(i + 1) % 4] }, false);
        }
    }
    for c in circles {
        let p = s.add_point(DVec2::new(c[0], c[1]));
        s.add_curve(Geom::Circle { c: p, r: c[2] }, false);
    }
    doc.insert("Sketch".into(), Op::Sketch { plane: serde_json::from_value(plane).unwrap(), sketch: s, frame: Frame::TOP })
}

/// A sketch of an open chain of lines, and references to them.
fn chain(doc: &mut Document, pts: &[[f64; 2]]) -> (FeatId, Vec<Value>) {
    let mut s = Sketch::default();
    let p: Vec<_> = pts.iter().map(|p| s.add_point(DVec2::from(*p))).collect();
    let ids: Vec<_> = p.windows(2).map(|w| s.add_curve(Geom::Line { a: w[0], b: w[1] }, false)).collect();
    let id = doc.insert("Sketch".into(), Op::Sketch { plane: serde_json::from_value(top()).unwrap(), sketch: s, frame: Frame::TOP });
    (id, ids.iter().map(|c| json!({"kind": "sketch_curve", "sketch": id, "curve": c})).collect())
}

fn add(doc: &mut Document, kind: &str, params: Value) -> FeatId {
    let mut v = serde_json::to_value(Op::new_default(kind).unwrap()).unwrap();
    for (k, x) in params.as_object().unwrap() {
        assert!(v.get(k).is_some(), "{kind} has no {k}");
        v[k] = x.clone();
    }
    doc.insert(kind.into(), serde_json::from_value(v).unwrap())
}

fn region(sketch: FeatId, x: f64, y: f64) -> Value {
    json!({"kind": "region", "sketch": sketch, "point": [x, y]})
}

fn face(p: [f64; 3], n: [f64; 3]) -> Value {
    json!({"kind": "face", "point": p, "normal": n})
}

/// A 20 mm cube standing on the top plane at the origin (features 1 and 2).
fn cube() -> Document {
    let mut doc = Document::default();
    let s = sketch(&mut doc, top(), &[[0.0, 0.0, 20.0, 20.0]], &[]);
    add(&mut doc, "extrude", json!({"profiles": [region(s, 10.0, 10.0)], "depth": "20", "op": "new"}));
    doc
}

fn build(doc: &Document) -> RebuildResult {
    rebuild(doc, &[], |_| {})
}

fn last_error(r: &RebuildResult) -> Option<String> {
    r.features.last().unwrap().error.clone()
}

fn volumes(r: &RebuildResult) -> Vec<f64> {
    r.bodies.iter().map(|b| b.volume).collect()
}

#[track_caller]
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6 * b.abs().max(1.0), "{a} is not {b}");
}

/// A surface body beside (or in) what is cut stays: it used to vanish, with no error.
#[test]
fn cuts_and_splits_keep_surface_bodies() {
    let mut doc = cube();
    let (_, c) = chain(&mut doc, &[[-5.0, 10.0], [30.0, 10.0]]);
    add(&mut doc, "surfaceExtrude", json!({"curves": c, "depth": "30"}));
    let with_surface = doc.clone();
    let s = sketch(&mut doc, top(), &[], &[[10.0, 10.0, 3.0]]);
    add(&mut doc, "extrude", json!({"profiles": [region(s, 10.0, 10.0)], "depth": "10", "end": "through_all", "op": "remove"}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    assert_eq!(r.bodies.len(), 2);
    assert_eq!(r.bodies.iter().filter(|b| b.surface).count(), 1);
    assert!(volumes(&r).iter().any(|v| (v - (8000.0 - std::f64::consts::PI * 180.0)).abs() < 0.1), "{:?}", volumes(&r));

    // a surface split by a plane is a surface on each side
    let mut doc = with_surface;
    let id = build(&doc).bodies.iter().find(|b| b.surface).unwrap().id;
    let p = add(&mut doc, "plane", json!({"base": top(), "offset": "12"}));
    add(&mut doc, "split", json!({"target": {"kind": "body", "body": id}, "plane": {"kind": "feature_plane", "feature": p}}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    let mut areas: Vec<f64> = r.bodies.iter().filter(|b| b.surface).map(|b| b.area).collect();
    areas.sort_by(f64::total_cmp);
    assert_eq!(areas.len(), 2);
    near(areas[0], 35.0 * 12.0);
    near(areas[1], 35.0 * 18.0);
}

/// Moving a face by nothing never finished; moving it through the whole part left an empty one, on which
/// meshing crashed the kernel again and again.
#[test]
fn moving_a_face_nowhere_or_through_the_part() {
    let moved = |d: &str| {
        let mut doc = cube();
        add(&mut doc, "moveFace", json!({"faces": [face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0])], "distance": d}));
        build(&doc)
    };
    for d in ["0", "0.0000001"] {
        let r = moved(d);
        assert_eq!(last_error(&r), None);
        near(volumes(&r)[0], 8000.0);
    }
    near(volumes(&moved("-5"))[0], 6000.0);
    for d in ["-20", "-30"] {
        let r = moved(d);
        assert!(last_error(&r).unwrap().contains("nothing of the part"), "{:?}", last_error(&r));
        assert_eq!(volumes(&r).len(), 1);
        near(volumes(&r)[0], 8000.0);
    }
}

/// An intersect whose profile faces away from the part goes into it, as a cut does (it deleted every part).
#[test]
fn an_intersect_pointing_away_goes_into_the_part() {
    let mut doc = cube();
    let s = sketch(&mut doc, face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0]), &[[5.0, 5.0, 15.0, 15.0]], &[]);
    // (whichever way the sketch's axes lie, the middle is in the profile)
    add(&mut doc, "extrude", json!({"profiles": [region(s, 10.0, 10.0)], "depth": "4", "op": "intersect"}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    assert_eq!(r.bodies.len(), 1);
    near(volumes(&r)[0], 400.0);
}

/// Whole turns the other way round, or more than one, don't put a copy on the original.
#[test]
fn circular_patterns_of_whole_turns() {
    for angle in ["360", "-360", "720"] {
        let mut doc = Document::default();
        let s = sketch(&mut doc, top(), &[], &[[20.0, 0.0, 3.0]]);
        let e = add(&mut doc, "extrude", json!({"profiles": [region(s, 20.0, 0.0)], "depth": "5", "op": "new"}));
        add(&mut doc, "circularPattern", json!({"bodies": [{"kind": "body", "body": [e, 0]}], "axis": {"kind": "axis", "axis": 2}, "count": "4", "angle": angle}));
        let r = build(&doc);
        assert_eq!(last_error(&r), None);
        assert_eq!(r.bodies.len(), 4, "{angle}");
        for (i, a) in r.bodies.iter().enumerate() {
            for b in &r.bodies[..i] {
                assert!((DVec3::from(a.centroid) - DVec3::from(b.centroid)).length() > 1.0, "two copies in one place at {angle}");
            }
        }
    }
}

/// A symmetric revolve of more than a turn is a ring, not the wedge the angle wraps round to.
#[test]
fn a_revolve_of_more_than_a_turn_is_a_full_one() {
    for angle in ["360", "400", "450"] {
        let mut doc = Document::default();
        let s = sketch(&mut doc, top(), &[[10.0, 0.0, 12.0, 4.0]], &[]);
        add(&mut doc, "revolve", json!({"profiles": [region(s, 11.0, 2.0)], "axis": {"kind": "axis", "axis": 1}, "mode": "symmetric", "angle": angle, "op": "new"}));
        let r = build(&doc);
        assert_eq!(last_error(&r), None);
        near(volumes(&r)[0], std::f64::consts::PI * 44.0 * 4.0);
    }
}

fn plate(doc: &mut Document, x: f64, t: &str) -> FeatId {
    let s = sketch(doc, top(), &[[x, 0.0, x + 40.0, 20.0]], &[]);
    add(doc, "sheetMetal", json!({"profile": [region(s, x + 20.0, 10.0)], "thickness": t, "op": "new"}))
}

/// A tab is as thick as the sheet metal part it touches (it was as thick as any one of them).
#[test]
fn a_tab_takes_the_thickness_of_its_own_part() {
    // several times: which part it took changed from run to run
    for _ in 0..6 {
        let mut doc = Document::default();
        plate(&mut doc, 0.0, "1");
        plate(&mut doc, 100.0, "4");
        let s = sketch(&mut doc, top(), &[[140.0, 5.0, 150.0, 15.0]], &[]);
        add(&mut doc, "tab", json!({"profiles": [region(s, 145.0, 10.0)]}));
        let r = build(&doc);
        assert_eq!(last_error(&r), None);
        near(volumes(&r).iter().sum(), 800.0 + 3200.0 + 400.0);
    }
}

/// A segment has to hold the bends at both its ends; the part came out invalid with no volume.
#[test]
fn a_sheet_metal_segment_too_short_for_two_bends() {
    let u = |w: f64| {
        let mut doc = Document::default();
        let (_, c) = chain(&mut doc, &[[0.0, 20.0], [0.0, 0.0], [w, 0.0], [w, 20.0]]);
        add(&mut doc, "sheetMetal", json!({"profile": c, "thickness": "1", "radius": "3", "depth": "10", "op": "new"}));
        build(&doc)
    };
    assert_eq!(last_error(&u(12.0)), None);
    // just long enough: one half turn, inside radius 3, and 16 mm straight on each side
    let r = u(8.0);
    assert_eq!(last_error(&r), None);
    near(volumes(&r)[0], (2.0 * 16.0 + std::f64::consts::PI * 3.5) * 10.0);
    let r = u(6.0);
    assert!(last_error(&r).unwrap().contains("too short for the bends at both its ends"), "{:?}", last_error(&r));
}

/// Two plates in one feature: the flat pattern has both outlines (it had the first one twice).
#[test]
fn the_flat_pattern_of_two_plates() {
    let mut doc = Document::default();
    let s = sketch(&mut doc, top(), &[[0.0, 0.0, 40.0, 20.0], [50.0, 0.0, 60.0, 20.0]], &[]);
    add(&mut doc, "sheetMetal", json!({"profile": [region(s, 20.0, 10.0), region(s, 55.0, 10.0)], "thickness": "1", "op": "new"}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    assert_eq!(r.flats[0].outline.len(), 2);
    near(r.flats[0].size[0], 60.0);
}

/// What refers to a face of a moved part follows it when it is moved somewhere else.
#[test]
fn references_follow_a_moved_part() {
    let mut doc = cube();
    let t = add(&mut doc, "transform", json!({"bodies": [{"kind": "body", "body": [2, 0]}], "mode": "translate", "direction": {"kind": "axis", "axis": 2}, "distance": "5"}));
    let s = sketch(&mut doc, face([10.0, 10.0, 25.0], [0.0, 0.0, 1.0]), &[], &[[10.0, 10.0, 3.0]]);
    add(&mut doc, "extrude", json!({"profiles": [region(s, 10.0, 10.0)], "depth": "4", "op": "add"}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    let v = volumes(&r)[0];
    let mut doc = stored_back(&doc, &r);
    let i = doc.index_of(t).unwrap();
    if let Op::Transform { distance, .. } = &mut doc.features[i].op {
        *distance = "300".into();
    }
    let r = build(&doc);
    for f in &r.features {
        assert_eq!(f.error, None, "feature {}", f.id);
    }
    near(volumes(&r)[0], v);
    near(r.bodies[0].bbox[1][2], 324.0);
}

/// Features that change nothing say so instead of looking as if they had worked.
#[test]
fn a_shell_or_deleted_face_that_does_nothing_is_an_error() {
    let mut doc = cube();
    add(&mut doc, "shell", json!({"faces": [face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0])], "thickness": "25"}));
    let r = build(&doc);
    assert!(last_error(&r).is_some_and(|e| e.contains("changed nothing")), "{:?}", last_error(&r));
    near(volumes(&r)[0], 8000.0);
    let mut doc = cube();
    add(&mut doc, "deleteFace", json!({"faces": [face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0])]}));
    let r = build(&doc);
    assert!(last_error(&r).is_some_and(|e| e.contains("could not be deleted")), "{:?}", last_error(&r));
    near(volumes(&r)[0], 8000.0);
}

/// An IGES file holds the parts' faces: closed ones come in as solids, a hollow inside one as a hollow.
#[test]
fn iges_faces_that_close_are_solids() {
    let outer = Shape::box_from_corners(DVec3::ZERO, DVec3::splat(20.0));
    let hollow = occ::cut(&outer, &Shape::box_from_corners(DVec3::splat(5.0), DVec3::splat(10.0))).unwrap();
    let beside = Shape::box_from_corners(DVec3::new(30.0, 0.0, 0.0), DVec3::new(40.0, 10.0, 10.0));
    let both = occ::compound(&[&hollow, &beside]).unwrap();
    let path = std::env::temp_dir().join(format!("rcad-iges-solids-{}.igs", std::process::id()));
    both.write_iges(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let mut doc = Document::default();
    let op = json!({"type": "import", "name": "both.igs", "step": text, "format": "iges", "data": "", "scale": "1", "merge": false});
    doc.insert("Import".into(), serde_json::from_value(op).unwrap());
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    let mut v = volumes(&r);
    v.sort_by(f64::total_cmp);
    assert_eq!(v.len(), 2, "{v:?}");
    near(v[0], 1000.0);
    near(v[1], 8000.0 - 125.0);
    assert!(r.bodies.iter().all(|b| !b.surface));
}

/// A part of many flat faces (an imported mesh) has its moments of inertia too: they were all zero.
#[test]
fn faceted_parts_have_inertia() {
    // a fine-sided prism of radius 10 and height 6, off the origin
    let (n, r, h, at) = (900usize, 10.0f64, 6.0, DVec3::new(50.0, -20.0, 7.0));
    let mut pts = vec![at.x, at.y, at.z, at.x, at.y, at.z + h];
    for z in [0.0, h] {
        for i in 0..n {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            pts.extend([at.x + r * a.cos(), at.y + r * a.sin(), at.z + z]);
        }
    }
    let (lo, hi) = (|i: usize| (2 + i % n) as u32, |i: usize| (2 + n + i % n) as u32);
    let tris: Vec<u32> = (0..n).flat_map(|i| [0, lo(i + 1), lo(i), 1, hi(i), hi(i + 1), lo(i), lo(i + 1), hi(i + 1), lo(i), hi(i + 1), hi(i)]).collect();
    let s = occ::mesh_solid(&pts, &tris, false).unwrap();
    assert!(unique_faces(&s).len() >= 1500);
    let b = mesh_body(&s).unwrap();
    let v = std::f64::consts::PI * r * r * h;
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-3 * v * r * r, "{a} is not {b}");
    let i = DMat3::from_cols_array(&b.inertia);
    close(i.z_axis.z, v * r * r / 2.0);
    close(i.x_axis.x, v * (3.0 * r * r + h * h) / 12.0);
    close(i.y_axis.y, v * (3.0 * r * r + h * h) / 12.0);
    close(i.x_axis.y, 0.0);
    close(i.x_axis.z, 0.0);
}

/// Ids and volumes of the parts, in the order of the parts list.
fn ids(r: &RebuildResult) -> Vec<(u32, f64)> {
    r.bodies.iter().map(|b| (b.id.1, (b.volume * 1e3).round() / 1e3)).collect()
}

/// A part cut in several: the largest piece keeps its id (so its name, colour, ...). It was whichever piece
/// OpenCascade happened to list first.
#[test]
fn the_largest_piece_of_a_cut_part_keeps_its_id() {
    // a 100 x 20 x 10 bar with a 2 mm slot across it, from `at`
    let bar = |at: f64, along_y: bool| {
        let mut doc = Document::default();
        let r = |a: [f64; 4]| if along_y { [a[1], a[0], a[3], a[2]] } else { a };
        let s = sketch(&mut doc, top(), &[r([0.0, 0.0, 100.0, 20.0])], &[]);
        let p = region(s, 10.0, 10.0);
        add(&mut doc, "extrude", json!({"profiles": [p], "depth": "10", "op": "new"}));
        let s = sketch(&mut doc, top(), &[r([at, -5.0, at + 2.0, 25.0])], &[]);
        let p = if along_y { region(s, 10.0, at + 1.0) } else { region(s, at + 1.0, 10.0) };
        add(&mut doc, "extrude", json!({"profiles": [p], "end": "through_all", "op": "remove"}));
        let r = build(&doc);
        assert_eq!(last_error(&r), None);
        r
    };
    for along_y in [false, true] {
        let min = |r: &RebuildResult, k: usize| r.bodies[k].bbox[0][along_y as usize];
        // the left piece, then the right one, is the larger
        let r = bar(80.0, along_y);
        assert_eq!(ids(&r), vec![(0, 16000.0), (1000, 3600.0)]);
        let r = bar(18.0, along_y);
        assert_eq!(ids(&r), vec![(0, 16000.0), (1000, 3600.0)]);
        assert_eq!(min(&r, 0).round(), 20.0);
        // halves, or nearly: always the left one, whichever is a little larger
        for at in [48.0, 48.5, 48.999, 49.0, 49.001, 49.5, 50.0] {
            let r = bar(at, along_y);
            assert_eq!(r.bodies.iter().map(|b| b.id.1).collect::<Vec<_>>(), vec![0, 1000]);
            assert_eq!(min(&r, 0).round(), 0.0, "slot at {at}");
        }
    }
}

/// A draft angle was left out without a word on symmetric, through-all, up-to-face and two-direction extrudes.
#[test]
fn draft_on_every_extrude_that_can_have_it() {
    let a = 5f64.to_radians().tan();
    // a square of side `w` tapering in over `h`
    let frustum = |w: f64, h: f64| {
        let e = w - 2.0 * h * a;
        h / 3.0 * (w * w + e * e + w * e)
    };
    let boss = |params: Value| {
        let mut doc = Document::default();
        let s = sketch(&mut doc, top(), &[[0.0, 0.0, 20.0, 20.0]], &[]);
        let mut p = json!({"profiles": [region(s, 10.0, 10.0)], "op": "new", "draft": "5", "depth": "10"});
        params.as_object().unwrap().iter().for_each(|(k, v)| p[k] = v.clone());
        add(&mut doc, "extrude", p);
        build(&doc)
    };
    // blind, as before
    near(volumes(&boss(json!({})))[0], frustum(20.0, 10.0));
    // symmetric: in from the sketch both ways
    let r = boss(json!({"end": "symmetric"}));
    assert_eq!(last_error(&r), None);
    near(volumes(&r)[0], 2.0 * frustum(20.0, 5.0));
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    // outwards, and not at all
    near(volumes(&boss(json!({"end": "symmetric", "draft": "0"})))[0], 4000.0);
    assert!(volumes(&boss(json!({"end": "symmetric", "draft": "-5"})))[0] > 4000.0);
    // the ones that can't have it say so, and with no draft are as they were
    let err = last_error(&boss(json!({"second": true, "depth2": "5"}))).unwrap();
    assert!(err.contains("two directions") && err.contains("draft"), "{err}");
    near(volumes(&boss(json!({"second": true, "depth2": "5", "draft": "0"})))[0], 6000.0);
    let up = json!({"end": "up_to_face", "up_to": face([1.0, 1.0, 1.0], [0.0, 0.0, 1.0])});
    let err = last_error(&boss(up)).unwrap();
    assert!(err.contains("up to a face") && err.contains("draft"), "{err}");

    // through all: a hole tapering from the top face of a 20 mm cube down, then from inside it (both ways)
    let hole = |plane: Value, r: f64, draft: &str| {
        let mut doc = cube();
        let s = sketch(&mut doc, plane, &[], &[[10.0, 10.0, r]]);
        add(&mut doc, "extrude", json!({"profiles": [region(s, 10.0, 10.0)], "end": "through_all", "op": "remove", "draft": draft}));
        build(&doc)
    };
    let cone = |r0: f64, h: f64| std::f64::consts::PI * h / 3.0 * (r0 * r0 + (r0 - h * a).powi(2) + r0 * (r0 - h * a));
    let r = hole(face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0]), 5.0, "5");
    assert_eq!(last_error(&r), None);
    near(volumes(&r)[0], 8000.0 - cone(5.0, 20.0));
    let mut doc = cube();
    let p = add(&mut doc, "plane", json!({"base": top(), "offset": "8"}));
    let s = sketch(&mut doc, json!({"kind": "feature_plane", "feature": p}), &[], &[[10.0, 10.0, 5.0]]);
    add(&mut doc, "extrude", json!({"profiles": [region(s, 10.0, 10.0)], "end": "through_all", "op": "remove", "draft": "5"}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    near(volumes(&r)[0], 8000.0 - cone(5.0, 12.0) - cone(5.0, 8.0));
    // sides that meet on the way: an error, not a cone out of its own tip
    for draft in ["20", "60"] {
        let r = hole(face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0]), 5.0, draft);
        assert!(last_error(&r).unwrap().contains("sides meet"), "{:?}", r.features);
        near(volumes(&r)[0], 8000.0);
    }
    assert!(last_error(&boss(json!({"end": "symmetric", "depth": "60", "draft": "45"}))).unwrap().contains("sides meet"));
}

/// A shell can come out broken (faces that don't close, a fraction of the volume): that is an error and the part
/// stays as it was. It was only a warning, and the broken part went on to the next feature.
#[test]
fn a_shell_that_breaks_the_part_is_an_error() {
    let shelled = |faces: Value, t: &str| {
        let mut doc = Document::default();
        let s = sketch(&mut doc, top(), &[[0.0, 0.0, 60.0, 40.0]], &[]);
        add(&mut doc, "extrude", json!({"profiles": [region(s, 5.0, 5.0)], "depth": "20", "op": "new"}));
        let mut sk = Sketch::default();
        let pts: Vec<_> = [[10.0, 10.0], [50.0, 30.0]].iter().map(|p| sk.add_point(DVec2::from(*p))).collect();
        let on = serde_json::from_value(face([30.0, 20.0, 20.0], [0.0, 0.0, 1.0])).unwrap();
        let s = doc.insert("Sketch".into(), Op::Sketch { plane: on, sketch: sk, frame: Frame::TOP });
        let pts: Vec<Value> = pts.iter().map(|p| json!({"kind": "sketch_point", "sketch": s, "point": p})).collect();
        add(&mut doc, "hole", json!({"points": pts, "diameter": "5", "through": true, "hole_type": "counterbore", "cb_diameter": "9", "cb_depth": "5"}));
        let whole = build(&doc).bodies[0].volume;
        add(&mut doc, "shell", json!({"faces": [faces], "thickness": t}));
        (whole, build(&doc))
    };
    let (t, b) = (face([30.0, 20.0, 20.0], [0.0, 0.0, 1.0]), face([30.0, 20.0, 0.0], [0.0, 0.0, -1.0]));
    for (f, d) in [(&t, "4"), (&b, "3"), (&b, "4")] {
        let (whole, r) = shelled(f.clone(), d);
        assert!(last_error(&r).is_some_and(|e| e.contains("the shell produced")), "{d}: {:?}", r.features);
        assert_eq!(volumes(&r), vec![whole]);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
    }
    // one that comes out right is what it was
    let (_, r) = shelled(t, "2");
    assert_eq!(last_error(&r), None);
    assert!((volumes(&r)[0] - 13744.6104).abs() < 1e-3, "{:?}", volumes(&r));
}

fn last_note(r: &RebuildResult) -> String {
    r.features.last().unwrap().note.clone().unwrap_or_default()
}

/// A cut that misses, or that takes a whole part, built without a word. It still builds, with a note.
#[test]
fn cuts_that_remove_nothing_or_everything_say_so() {
    // two cubes, 0..20 and 40..60 along x
    let two = || {
        let mut doc = cube();
        let s = sketch(&mut doc, top(), &[[40.0, 0.0, 60.0, 20.0]], &[]);
        add(&mut doc, "extrude", json!({"profiles": [region(s, 50.0, 10.0)], "depth": "20", "op": "new"}));
        doc
    };
    let cut = |mut doc: Document, rect: [f64; 4], op: &str, end: &str| {
        let s = sketch(&mut doc, top(), &[rect], &[]);
        let at = region(s, (rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
        add(&mut doc, "extrude", json!({"profiles": [at], "depth": "20", "op": op, "end": end}));
        let r = build(&doc);
        assert_eq!(last_error(&r), None);
        r
    };
    for end in ["blind", "symmetric", "through_all"] {
        // beside both (within their box or not), then an ordinary one
        for rect in [[100.0, 0.0, 110.0, 20.0], [25.0, 0.0, 35.0, 20.0], [20.0, 0.0, 40.0, 20.0]] {
            let r = cut(two(), rect, "remove", end);
            assert!(last_note(&r).contains("removes nothing"), "{end} {rect:?}: {:?}", r.features);
            assert_eq!(ids(&r), vec![(0, 8000.0), (0, 8000.0)]);
        }
        let r = cut(two(), [5.0, 5.0, 10.0, 10.0], "remove", end);
        assert_eq!(last_note(&r), "", "{end}");
        // (a part cut in two, and one trimmed: no more faces than before)
        assert_eq!(last_note(&cut(two(), [8.0, -5.0, 10.0, 25.0], "remove", end)), "");
        assert_eq!(last_note(&cut(two(), [-5.0, -5.0, 5.0, 25.0], "remove", end)), "");
    }
    // all of one part, by its name, and of every part
    let r = cut(two(), [35.0, -5.0, 65.0, 25.0], "remove", "through_all");
    assert_eq!(last_note(&r), "this removes all of Part 2");
    assert_eq!(ids(&r), vec![(0, 8000.0)]);
    let mut named = two();
    named.parts.insert(crate::doc::body_key((4, 0)), crate::doc::PartProps { name: Some("Lid".into()), ..Default::default() });
    assert_eq!(last_note(&cut(named.clone(), [35.0, -5.0, 65.0, 25.0], "remove", "blind")), "this removes all of Lid");
    assert_eq!(last_note(&cut(named, [35.0, -5.0, 65.0, 25.0], "intersect", "blind")), "this removes all of Part 1");
    let r = cut(two(), [-5.0, -5.0, 65.0, 25.0], "remove", "through_all");
    assert!(last_note(&r).contains("removes everything"), "{:?}", r.features);
    assert!(r.bodies.is_empty());

    // a hole beside the parts, a split that misses, a subtraction that doesn't reach
    let mut doc = cube();
    let mut sk = Sketch::default();
    let p = sk.add_point(DVec2::new(100.0, 10.0));
    let s = doc.insert("Sketch".into(), Op::Sketch { plane: serde_json::from_value(face([10.0, 10.0, 20.0], [0.0, 0.0, 1.0])).unwrap(), sketch: sk, frame: Frame::TOP });
    add(&mut doc, "hole", json!({"points": [{"kind": "sketch_point", "sketch": s, "point": p}], "diameter": "5", "through": true}));
    assert!(last_note(&build(&doc)).contains("removes nothing"));
    let body = |f: u64| json!({"kind": "body", "body": [f, 0]});
    let mut doc = two();
    let p = add(&mut doc, "plane", json!({"base": top(), "offset": "30"}));
    add(&mut doc, "split", json!({"target": body(2), "plane": {"kind": "feature_plane", "feature": p}}));
    assert!(last_note(&build(&doc)).contains("splits nothing"));
    let mut doc = two();
    add(&mut doc, "boolean", json!({"kind": "subtract", "target": body(2), "tools": [body(4)]}));
    let r = build(&doc);
    assert!(last_note(&r).contains("removes nothing"), "{:?}", r.features);

    // a later build that carries on after it still has the note, one without it none; results without a
    // note are written as they were
    add(&mut doc, "plane", json!({"base": top(), "offset": "30"}));
    let r = build(&doc);
    assert!(r.features.iter().any(|f| f.note.is_some()) && last_note(&r).is_empty());
    assert_eq!(serde_json::to_string(r.features.last().unwrap()).unwrap(), format!(r#"{{"id":{},"error":null}}"#, r.features.last().unwrap().id));
}

/// An extrude up to a curved face ended flat, at the plane touching it: it ends in the face's shape.
#[test]
fn up_to_a_curved_face_follows_the_curve() {
    let pi = std::f64::consts::PI;
    // a bar of radius 10 along y (0..60), its axis at z = 30, and a sketch on the top plane below it
    let bar = |profile: [f64; 4], arc: bool| {
        let mut doc = Document::default();
        let mut s = Sketch::default();
        let front = json!({"kind": "origin_plane", "plane": OriginPlane::Front});
        let c = s.add_point(DVec2::new(0.0, 30.0));
        if arc {
            // only its lower half
            let (a, b) = (s.add_point(DVec2::new(-10.0, 30.0)), s.add_point(DVec2::new(10.0, 30.0)));
            s.add_curve(Geom::Arc { c, a, b }, false);
            s.add_curve(Geom::Line { a: b, b: a }, false);
        } else {
            s.add_curve(Geom::Circle { c, r: 10.0 }, false);
        }
        let s = doc.insert("Sketch".into(), Op::Sketch { plane: serde_json::from_value(front).unwrap(), sketch: s, frame: Frame::TOP });
        add(&mut doc, "extrude", json!({"profiles": [region(s, 3.0, 25.0)], "depth": "60", "op": "new", "opposite": true}));
        let s = sketch(&mut doc, top(), &[profile], &[]);
        (doc, region(s, (profile[0] + profile[2]) / 2.0, (profile[1] + profile[3]) / 2.0))
    };
    // the block 0..z below the bar, w wide about the axis: up to 30 - sqrt(100 - x²)
    let under = |w: f64, l: f64| {
        let h = w / 2.0;
        let seg = h * (100.0 - h * h).sqrt() + 100.0 * (h / 10.0).asin();
        (30.0 * w - seg) * l
    };
    let q = |x: f64| face([x, 30.0, 30.0 - (100.0 - x * x).sqrt()], [x / 10.0, 0.0, -(1.0 - x * x / 100.0).sqrt()]);
    let up = |(mut doc, p): (Document, Value), to: Value, op: &str| {
        add(&mut doc, "extrude", json!({"profiles": [p], "end": "up_to_face", "up_to": to, "op": op}));
        let r = build(&doc);
        assert_eq!(last_error(&r), None);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        (doc, r)
    };
    for arc in [false, true] {
        let round = if arc { 3000.0 * pi } else { 6000.0 * pi };
        let to = q(if arc { 3.0 } else { 0.0 });
        let (_, r) = up(bar([-5.0, 10.0, 5.0, 40.0], arc), to.clone(), "new");
        assert_eq!(last_note(&r), "");
        assert!((volumes(&r)[1] - under(10.0, 30.0)).abs() < 1e-3, "{:?}, not {}", volumes(&r), under(10.0, 30.0));
        // added, it is one part with the bar with no gap between them
        let (_, r) = up(bar([-5.0, 10.0, 5.0, 40.0], arc), to.clone(), "add");
        assert_eq!(r.bodies.len(), 1);
        assert!((volumes(&r)[0] - round - under(10.0, 30.0)).abs() < 1e-2, "{:?}", volumes(&r));
        // and so are its copies, also in a build that carries on after it
        let (mut doc, _) = up(bar([-5.0, 5.0, 5.0, 15.0], arc), to.clone(), "add");
        add(&mut doc, "linearPattern", json!({"kind": "feature", "bodies": [{"kind": "feature", "feature": 4}], "direction": {"kind": "axis", "axis": 1}, "spacing": "20", "count": "3"}));
        let r = build(&doc);
        assert_eq!((last_error(&r), r.bodies.len()), (None, 1));
        assert!((volumes(&r)[0] - round - under(10.0, 30.0)).abs() < 1e-2, "{:?}", volumes(&r));
        // over the end of the bar: along its surface beyond it
        let (_, r) = up(bar([-5.0, 10.0, 5.0, 80.0], arc), to.clone(), "new");
        assert_eq!(last_note(&r), "");
        assert!((volumes(&r)[1] - under(10.0, 70.0)).abs() < 1e-3, "{:?}", volumes(&r));
        // wider than the bar: past it at the sides, so flat as it was, and it says so. (Up to the whole round
        // there is no telling where: it went up a metre.)
        let (mut doc, p) = bar([-15.0, 10.0, 15.0, 40.0], arc);
        add(&mut doc, "extrude", json!({"profiles": [p], "end": "up_to_face", "up_to": to, "op": "new"}));
        let r = build(&doc);
        if arc {
            assert!(last_error(&r).is_none() && last_note(&r).contains("end is flat"), "{:?}", r.features);
        } else {
            assert!(last_error(&r).unwrap().contains("doesn't reach across"), "{:?}", r.features);
        }
    }
    // from inside a tube to its wall
    let mut doc = Document::default();
    let s = sketch(&mut doc, top(), &[], &[[0.0, 0.0, 20.0], [0.0, 0.0, 15.0]]);
    add(&mut doc, "extrude", json!({"profiles": [region(s, 17.0, 0.0)], "depth": "40", "op": "new"}));
    let mut sk = Sketch::default();
    let c = sk.add_point(DVec2::new(0.0, 20.0));
    sk.add_curve(Geom::Circle { c, r: 4.0 }, false);
    let s = doc.insert("Sketch".into(), Op::Sketch { plane: serde_json::from_value(json!({"kind": "origin_plane", "plane": OriginPlane::Right})).unwrap(), sketch: sk, frame: Frame::TOP });
    add(&mut doc, "extrude", json!({"profiles": [region(s, 0.0, 20.0)], "end": "up_to_face", "up_to": face([15.0, 0.0, 10.0], [-1.0, 0.0, 0.0]), "op": "add"}));
    let r = build(&doc);
    assert_eq!(last_error(&r), None);
    // ∫∫ sqrt(225 - y²) over the circle of radius 4
    let n = 200_000;
    let dx = 8.0 / n as f64;
    let peg: f64 = (0..n).map(|i| -4.0 + (i as f64 + 0.5) * dx).map(|y| 2.0 * (16.0 - y * y).sqrt() * (225.0 - y * y).sqrt() * dx).sum();
    assert!((volumes(&r)[0] - 40.0 * pi * 175.0 - peg).abs() < 0.05, "{:?}, peg {peg}", volumes(&r));

    // up to a ball, and up to one behind the profile
    let ball = |z: f64| {
        let mut doc = Document::default();
        let mut sk = Sketch::default();
        let c = sk.add_point(DVec2::new(0.0, z));
        let (a, b) = (sk.add_point(DVec2::new(0.0, z - 10.0)), sk.add_point(DVec2::new(0.0, z + 10.0)));
        sk.add_curve(Geom::Arc { c, a, b }, false);
        sk.add_curve(Geom::Line { a: b, b: a }, false);
        let s = doc.insert("Sketch".into(), Op::Sketch { plane: serde_json::from_value(json!({"kind": "origin_plane", "plane": OriginPlane::Front})).unwrap(), sketch: sk, frame: Frame::TOP });
        add(&mut doc, "revolve", json!({"profiles": [region(s, 5.0, z)], "axis": {"kind": "axis", "axis": 2}, "op": "new"}));
        let s = sketch(&mut doc, top(), &[], &[[0.0, 0.0, 6.0]]);
        add(&mut doc, "extrude", json!({"profiles": [region(s, 0.0, 0.0)], "end": "up_to_face", "up_to": face([6.0, 0.0, z - 8.0], [0.6, 0.0, -0.8]), "op": "new"}));
        build(&doc)
    };
    let r = ball(30.0);
    assert_eq!(last_error(&r), None);
    // (the cap of the ball the peg takes in: to sqrt(100 - 36) = 8 from its middle)
    let want = pi * 36.0 * 22.0 - pi * 4.0 * (30.0 - 2.0) / 3.0;
    assert!((volumes(&r)[1] - want).abs() < 1e-2, "{:?}, not {want}", volumes(&r));
    let r = ball(-30.0);
    assert!(last_error(&r).unwrap().contains("made nothing"), "{:?}", r.features);
}
