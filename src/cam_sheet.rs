//! Setup sheet: a printable HTML page for the operator with the stock, work zero, fixtures, tools and
//! operations of a setup, and a picture of the part on the machine. It starts with the tools to load (`Load`):
//! each tool's number and pocket, checked against the machine's tool table and the changer's pockets, per setup
//! and for the whole job.

use std::collections::HashMap;
use std::fmt::Write;

use base64::Engine;
use glam::DVec3;

use crate::cam::{fmt_mm, Cam, OpKind, Tool, ToolKind};
use crate::cam_paths::{self, Move, Part, Toolpath};
use crate::cam_sim::{class_rgb, Sim, CLASS_GOUGE, CLASS_PATH, CLASS_STOCK};
use crate::kernel::BodyMesh;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn time(s: f64) -> String {
    let s = s.max(0.0).round() as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn xyz(v: DVec3) -> String {
    format!("{}, {}, {}", fmt_mm(v.x), fmt_mm(v.y), fmt_mm(v.z))
}

const BG: [u8; 3] = [0xff, 0xff, 0xff];
const EDGE: [u8; 3] = [0x3a, 0x42, 0x4d];
const PART_RGB: [u8; 3] = [0xa9, 0xc0, 0xdc];
const JAW_RGB: [u8; 3] = [0x86, 0xae, 0xe0];
const FIXTURE_RGB: [u8; 3] = [0xe6, 0xb4, 0x5e];
const STOCK_LINE: [u8; 3] = [0x55, 0x5e, 0x6b];
const RAPID_RGB: [u8; 3] = [0xe0, 0x44, 0x44];
const UNCUT_RGB: [u8; 3] = [0xe6, 0xde, 0xcb];
const CUT_RGB: [u8; 3] = [0xc6, 0xcc, 0xd5];
const AXIS_RGB: [[u8; 3]; 3] = [[0xd8, 0x32, 0x32], [0x2a, 0xa1, 0x4a], [0x2f, 0x6f, 0xe0]];

/// A picture for the sheet, with labels placed on it (fractions of its width and height, text, CSS class).
pub struct Shot {
    pub png: Vec<u8>,
    pub labels: Vec<([f32; 2], String, &'static str)>,
}

/// What a picture shows (setup coordinates): lit meshes, coloured lines (depth tested or on top) and labelled points.
#[derive(Default)]
struct Scene {
    meshes: Vec<(BodyMesh, [u8; 3])>,
    lines: Vec<(Vec<DVec3>, [u8; 3], bool)>,
    labels: Vec<(DVec3, String, &'static str)>,
}

impl Scene {
    fn bounds(&self) -> (DVec3, DVec3) {
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for (m, _) in self.meshes.iter().filter(|m| !m.0.indices.is_empty()) {
            lo = lo.min(DVec3::from(m.bbox[0]));
            hi = hi.max(DVec3::from(m.bbox[1]));
        }
        for p in self.lines.iter().flat_map(|l| l.0.iter()).chain(self.labels.iter().map(|l| &l.0)) {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        (lo, hi)
    }

    /// Rendered from `view`, framed on what it shows (or `fit`) with a margin for the labels.
    fn shoot(&self, view: &str, w: u32, h: u32, fit: Option<(DVec3, DVec3)>) -> Option<Shot> {
        let (lo, hi) = fit.unwrap_or_else(|| self.bounds());
        if !lo.x.is_finite() {
            return None;
        }
        let pad = (hi - lo).length() * 0.04;
        let items: Vec<_> = self.meshes.iter().filter(|m| !m.0.indices.is_empty()).map(|(m, c)| (m, crate::assembly::Pose::default(), *c)).collect();
        let look = crate::agent::Look { bg: BG, edge: EDGE, lift: (hi - lo).length() * 0.004, scale: 2, fit: Some((lo - DVec3::splat(pad), hi + DVec3::splat(pad))), tight: true };
        let anchors: Vec<DVec3> = self.labels.iter().map(|l| l.0).collect();
        let (png, at) = crate::agent::raster_look(&items, &self.lines, view, None, w, h, &look, &anchors).ok()?;
        Some(Shot { png, labels: at.into_iter().zip(&self.labels).map(|(a, l)| (a, l.1.clone(), l.2)).collect() })
    }

    fn wire_box(&mut self, lo: DVec3, hi: DVec3, col: [u8; 3]) {
        let c = |k: usize| DVec3::new([lo.x, hi.x][k & 1], [lo.y, hi.y][(k >> 1) & 1], [lo.z, hi.z][(k >> 2) & 1]);
        self.lines.push(([0, 1, 3, 2, 0, 4, 5, 7, 6, 4].iter().map(|&k| c(k)).collect(), col, true));
        for (a, b) in [(1, 5), (3, 7), (2, 6)] {
            self.lines.push((vec![c(a), c(b)], col, true));
        }
    }

    /// The X, Y and Z arrows from the work zero, on top of everything.
    fn axes(&mut self, o: DVec3, len: f64) {
        for (k, d) in [DVec3::X, DVec3::Y, DVec3::Z].into_iter().enumerate() {
            self.lines.push((vec![o, o + d * len], AXIS_RGB[k], false));
            self.labels.push((o + d * len * 1.18, ["X", "Y", "Z"][k].into(), ["ax x", "ax y", "ax z"][k]));
        }
        self.labels.push((o, "zero".into(), "wcs"));
    }
}

fn shade(c: [u8; 3], f: f32) -> [u8; 3] {
    c.map(|v| (v as f32 * f).min(255.0) as u8)
}

/// Halfway to white.
fn tint(c: [u8; 3]) -> [u8; 3] {
    c.map(|v| ((v as u16 + 255) / 2) as u8)
}

/// A mesh of triangles with its sharp edges (over 25° between faces, or open) drawn.
fn mesh(tris: &[[DVec3; 3]], creases: bool) -> BodyMesh {
    let mut m = crate::cam_jaws::body_mesh("", tris);
    if !creases {
        return m;
    }
    type K = (i64, i64, i64);
    let key = |p: DVec3| -> K { ((p.x * 1e3).round() as i64, (p.y * 1e3).round() as i64, (p.z * 1e3).round() as i64) };
    let mut by: HashMap<(K, K), (DVec3, DVec3, Vec<DVec3>)> = HashMap::new();
    for t in tris {
        let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
        if n == DVec3::ZERO {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            let (ka, kb) = (key(a), key(b));
            let e = by.entry(if ka < kb { (ka, kb) } else { (kb, ka) }).or_insert((a, b, vec![]));
            e.2.push(n);
        }
    }
    let cos = 25f64.to_radians().cos();
    for (a, b, ns) in by.into_values() {
        if ns.len() != 2 || ns[0].dot(ns[1]) < cos {
            m.edges.push(crate::kernel::EdgeInfo { pts: vec![a.as_vec3().to_array(), b.as_vec3().to_array()], ..Default::default() });
        }
    }
    m
}

fn box_tris(lo: DVec3, hi: DVec3) -> Vec<[DVec3; 3]> {
    let c = |k: usize| DVec3::new([lo.x, hi.x][k & 1], [lo.y, hi.y][(k >> 1) & 1], [lo.z, hi.z][(k >> 2) & 1]);
    [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]].iter().flat_map(|q| [[c(q[0]), c(q[1]), c(q[2])], [c(q[0]), c(q[2]), c(q[3])]]).collect()
}

/// The parts of a triangle inside a box, as triangles (Sutherland-Hodgman against the six sides).
fn clip_tri(t: [DVec3; 3], lo: DVec3, hi: DVec3, out: &mut Vec<[DVec3; 3]>) {
    let mut poly = t.to_vec();
    for k in 0..6 {
        let (axis, keep_below, v) = (k % 3, k >= 3, if k >= 3 { hi[k % 3] } else { lo[k % 3] });
        let inside = |p: &DVec3| if keep_below { p[axis] <= v } else { p[axis] >= v };
        let mut next = vec![];
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            if inside(&a) {
                next.push(a);
            }
            if inside(&a) != inside(&b) {
                let f = (v - a[axis]) / (b[axis] - a[axis]);
                next.push(a + (b - a) * f);
            }
        }
        poly = next;
        if poly.len() < 3 {
            return;
        }
    }
    for i in 1..poly.len() - 1 {
        out.push([poly[0], poly[i], poly[i + 1]]);
    }
}

/// What holds the work: soft jaws, fixtures, and (with `machine`) the vise and table of the machine model
/// near the stock.
fn holding(cam: &Cam, part: &Part, sim: Option<&Sim>, machine: bool, scene: &mut Scene) {
    let o = cam_paths::work_origin(cam, part);
    if let Some(j) = crate::cam_jaws::jaws(cam, part) {
        scene.meshes.push((mesh(&crate::cam_jaws::jaw_tris(&j), true), JAW_RGB));
    }
    for f in &cam.fixtures {
        let (a, b) = (DVec3::from(f.min) + o, DVec3::from(f.max) + o);
        scene.meshes.push((mesh(&box_tris(a.min(b), a.max(b)), true), FIXTURE_RGB));
    }
    let Some(sm) = sim.and_then(|s| s.machine.as_ref()).filter(|_| machine) else { return };
    let (lo, hi) = cam_paths::stock_box(cam, part);
    let m = &sm.placed.machine.model;
    let chain = m.chain(m.table_on);
    let margin = ((hi - lo).truncate().max_element() * 0.35).max(35.0);
    let (blo, bhi) = (DVec3::new(lo.x - margin, lo.y - margin, lo.z - margin), DVec3::new(hi.x + margin, hi.y + margin, hi.z + 5.0));
    let mut by_colour: Vec<([u8; 3], Vec<[DVec3; 3]>)> = vec![];
    for (i, p) in m.parts.iter().enumerate() {
        if !(chain.contains(&p.carrier) || chain.is_empty() && p.carrier == crate::cam_machine::Carrier::Base) {
            continue;
        }
        let mut tris = vec![];
        for t in &sm.placed.machine.tris[i] {
            clip_tri(t.map(|v| v.as_dvec3() + sm.placed.shift), blo, bhi, &mut tris);
        }
        if tris.is_empty() {
            continue;
        }
        match by_colour.iter_mut().find(|c| c.0 == p.color) {
            Some(c) => c.1.extend(tris),
            None => by_colour.push((p.color, tris)),
        }
    }
    for (c, tris) in by_colour {
        scene.meshes.push((mesh(&tris, true), c));
    }
}

/// The setup as on the machine (spindle above), from `view`: the part, what holds it, the stock outline and
/// the work zero, and the stock's sizes along the sides that view shows square on.
fn setup_shot(cam: &Cam, part: &Part, sim: Option<&Sim>, view: &str, w: u32, h: u32) -> Option<Shot> {
    let mut sc = Scene::default();
    if !part.tris.is_empty() {
        sc.meshes.push((mesh(&part.tris, true), PART_RGB));
    }
    holding(cam, part, sim, view == "iso", &mut sc);
    let (lo, hi) = cam_paths::stock_box(cam, part);
    sc.wire_box(lo, hi, STOCK_LINE);
    let size = hi - lo;
    sc.axes(cam_paths::work_origin(cam, part), size.max_element() * 0.18);
    let off = size.max_element() * 0.09;
    let mid = (lo + hi) / 2.0;
    let mm = |v: f64| format!("{} mm", fmt_mm(v));
    match view {
        "top" => {
            sc.labels.push((DVec3::new(mid.x, lo.y - off, hi.z), mm(size.x), "dim"));
            sc.labels.push((DVec3::new(lo.x - off, mid.y, hi.z), mm(size.y), "dim"));
        }
        "front" => {
            sc.labels.push((DVec3::new(mid.x, lo.y, lo.z - off), mm(size.x), "dim"));
            sc.labels.push((DVec3::new(hi.x + off, lo.y, mid.z), mm(size.z), "dim"));
        }
        _ => {}
    }
    sc.shoot(view, w, h, None)
}

/// A toolpath as polylines: (cuts, rapids).
fn path_lines(tp: &Toolpath) -> (Vec<Vec<DVec3>>, Vec<Vec<DVec3>>) {
    let (mut feeds, mut rapids) = (vec![], vec![]);
    let mut cur: Vec<DVec3> = vec![];
    let mut prev: Option<DVec3> = None;
    for m in &tp.moves {
        let Some(p) = prev else {
            prev = Some(m.end(DVec3::ZERO));
            continue;
        };
        match *m {
            Move::Feed(q, _) => {
                if cur.is_empty() {
                    cur.push(p);
                }
                cur.push(DVec3::from(q));
            }
            Move::Rapid(q) => {
                if cur.len() > 1 {
                    feeds.push(std::mem::take(&mut cur));
                }
                cur.clear();
                rapids.push(vec![p, DVec3::from(q)]);
            }
            Move::Tap { z, .. } => {
                feeds.push(vec![p, DVec3::new(p.x, p.y, z)]);
            }
            Move::Dwell(_) => {}
        }
        prev = Some(m.end(p));
    }
    if cur.len() > 1 {
        feeds.push(cur);
    }
    (feeds, rapids)
}

/// The simulated stock as meshes, coloured by `colour` of each mesh class.
fn sim_meshes(sim: &Sim, cells: usize, colour: impl Fn(u8) -> [u8; 3], sc: &mut Scene) {
    let (tris, cls) = sim.mesh(cells);
    let mut by: Vec<(u8, Vec<[DVec3; 3]>)> = vec![];
    for (t, c) in tris.into_iter().zip(cls) {
        match by.iter_mut().find(|b| b.0 == c) {
            Some(b) => b.1.push(t),
            None => by.push((c, vec![t])),
        }
    }
    for (c, t) in by {
        sc.meshes.push((mesh(&t, false), colour(c)));
    }
}

/// Pictures for the sheet.
pub struct Visuals {
    pub iso: Option<Shot>,
    pub top: Option<Shot>,
    pub front: Option<Shot>,
    /// Per toolpath (same order): the stock after it with its path drawn.
    pub ops: Vec<Option<Shot>>,
    /// The finished simulation, from above at an angle and from the top, and what it found.
    pub sim: Option<(Option<Shot>, Option<Shot>)>,
    pub events: Vec<crate::cam_sim::SimEvent>,
    /// Each operation's heaviest cut in the simulation.
    pub loads: Vec<crate::cam_sim::OpLoad>,
    /// Machined surface left with roughing stock on it.
    pub unfinished: Option<crate::cam_sim::Unfinished>,
    /// Each operation's feed moves that cut nothing.
    pub air: Vec<crate::cam_sim::OpAir>,
    /// Each operation's chip evacuation.
    pub chips: Vec<crate::cam_sim::OpChips>,
    /// The other setups of the job, not built here (their tools join the load list).
    pub others: Vec<SetupTools>,
    /// The machine's tool table, to check the load against.
    pub machine: Option<MachineTools>,
}

/// The simulation for the sheet: from what the setup before left (`left`), with the setup's machine model
/// if it has one. Not run yet.
pub fn new_sim(cam: &Cam, part: &Part, paths: &[Toolpath], left: Option<&crate::cam_stock::StockMap>) -> Sim {
    let stock = cam_paths::stock_box(cam, part);
    let mut sim = Sim::new(cam, part, stock, paths, 320);
    if let Some(m) = left {
        sim.start_from(m);
    }
    if !cam.machine.model.is_empty() {
        if let Ok(l) = crate::cam_vise::machine_for(cam) {
            let placed = std::sync::Arc::new(Sim::place_machine(cam, part, stock, l));
            sim.set_machine(cam, part, placed);
        }
    }
    sim
}

/// Render the sheet's pictures, running `sim` (from `new_sim`) through the toolpaths on the way.
pub fn visuals(cam: &Cam, part: &Part, paths: &[Toolpath], sim: Option<Sim>) -> Visuals {
    let iso = setup_shot(cam, part, sim.as_ref(), "iso", 760, 540);
    let top = setup_shot(cam, part, sim.as_ref(), "top", 400, 300);
    let front = setup_shot(cam, part, sim.as_ref(), "front", 400, 300);
    let mut v = Visuals { iso, top, front, ops: vec![], sim: None, events: vec![], loads: vec![], unfinished: None, air: vec![], chips: vec![], others: vec![], machine: machine_tools(cam) };
    let Some(mut sim) = sim else {
        v.ops = paths.iter().map(|_| None).collect();
        return v;
    };
    let (lo, hi) = cam_paths::stock_box(cam, part);
    let fit = (lo, hi + DVec3::Z * cam.clearance.max(1.0));
    let mut end = 0;
    for (i, tp) in paths.iter().enumerate() {
        end += tp.moves.len();
        sim.run_to(end, usize::MAX);
        if tp.moves.is_empty() {
            v.ops.push(None);
            continue;
        }
        let me = CLASS_PATH.saturating_add(i as u8);
        let col = class_rgb(me);
        let mut sc = Scene::default();
        sim_meshes(
            &sim,
            200,
            |c| match c {
                CLASS_GOUGE => class_rgb(CLASS_GOUGE),
                CLASS_STOCK => UNCUT_RGB,
                c if c == me => tint(col),
                _ => CUT_RGB,
            },
            &mut sc,
        );
        holding(cam, part, None, false, &mut sc);
        sc.wire_box(lo, hi, STOCK_LINE);
        let (feeds, rapids) = path_lines(tp);
        sc.lines.extend(rapids.into_iter().map(|l| (l, RAPID_RGB, true)));
        sc.lines.extend(feeds.into_iter().map(|l| (l, shade(col, 0.72), true)));
        v.ops.push(sc.shoot("iso", 460, 340, Some(fit)));
    }
    sim.run_to(usize::MAX, usize::MAX);
    let mut sc = Scene::default();
    sim_meshes(&sim, 300, class_rgb, &mut sc);
    holding(cam, part, None, false, &mut sc);
    for e in &sim.events {
        let p = DVec3::from(e.at);
        let r = (hi - lo).max_element() * 0.025;
        sc.lines.push((vec![p - DVec3::X * r, p + DVec3::X * r], class_rgb(CLASS_GOUGE), false));
        sc.lines.push((vec![p - DVec3::Y * r, p + DVec3::Y * r], class_rgb(CLASS_GOUGE), false));
    }
    v.sim = Some((sc.shoot("iso", 560, 420, None), sc.shoot("top", 400, 300, None)));
    v.events = sim.events.clone();
    v.loads = sim.loads.clone();
    v.unfinished = sim.unfinished(0.1);
    v.air = sim.air.clone();
    v.chips = sim.chip_ops.clone();
    v
}

/// A side view of the tool in its holder, to scale, as inline SVG `height` px tall.
fn tool_svg(t: &crate::cam::Tool, height: f64) -> String {
    let prof = t.profile();
    let r = t.radius();
    let len = prof.last().map(|p| p.1).unwrap_or(t.flute_length);
    let shank = if t.shank_diameter > 0.0 { t.shank_diameter / 2.0 } else { r };
    let stick = t.stickout.max(len + 1.0);
    let holder = t.holder_outline();
    // only the bottom of a tall holder
    let hh = holder.last().map(|p| p.1).unwrap_or(0.0).clamp(stick * 0.35, stick * 0.6);
    let total = stick + hh;
    let wide = prof.iter().map(|p| p.0).chain(holder.iter().filter(|p| p.1 < hh).map(|p| p.0)).fold(shank.max(r), f64::max);
    let s = height / total;
    // room on the right for the stick-out dimension
    let (w, cx) = (2.0 * wide * s + 8.0 + 34.0, wide * s + 4.0);
    let at = |x: f64, z: f64| format!("{:.1},{:.1}", cx + x * s, height + 2.0 - z * s);
    let shape = |right: &[(f64, f64)], fill: &str| -> String {
        let pts: Vec<String> = right.iter().map(|p| at(p.0, p.1)).chain(right.iter().rev().map(|p| at(-p.0, p.1))).collect();
        format!("<polygon points=\"{}\" fill=\"{fill}\" stroke=\"#3a424d\" stroke-width=\"0.8\" stroke-linejoin=\"round\"/>", pts.join(" "))
    };
    let mut hold: Vec<(f64, f64)> = holder.iter().map(|p| (p.0, stick + p.1)).filter(|p| p.1 < total).collect();
    if let Some(&(hr, _)) = hold.last() {
        hold.push((hr, total));
    }
    hold.insert(0, (0.0, stick));
    let mut cut = prof.clone();
    cut.insert(0, (0.0, 0.0));
    cut.push((0.0, len));
    format!(
        "<svg class=\"tool\" viewBox=\"0 0 {w:.1} {:.1}\" width=\"{w:.0}\" height=\"{:.0}\" role=\"img\" aria-label=\"{}\">{}{}{}</svg>",
        height + 4.0,
        height + 4.0,
        esc(&t.describe()),
        shape(&hold, "#a3abb6"),
        shape(&[(0.0, len), (shank, len), (shank, stick), (0.0, stick)], "#d3d8df"),
        shape(&cut, "#6f7d90"),
    ) .replace("</svg>", &{
        // the stick-out: from the tip to the holder's (collet nut's) face
        let x = cx + wide * s + 6.0;
        let (y0, y1) = (height + 2.0, height + 2.0 - stick * s);
        format!(
            "<line x1=\"{x:.1}\" y1=\"{y0:.1}\" x2=\"{x:.1}\" y2=\"{y1:.1}\" stroke=\"#d06a1a\" stroke-width=\"1\"/><line x1=\"{:.1}\" y1=\"{y0:.1}\" x2=\"{:.1}\" y2=\"{y0:.1}\" stroke=\"#d06a1a\"/><line x1=\"{:.1}\" y1=\"{y1:.1}\" x2=\"{:.1}\" y2=\"{y1:.1}\" stroke=\"#d06a1a\"/><text x=\"{:.1}\" y=\"{:.1}\" font-size=\"10\" fill=\"#d06a1a\" transform=\"rotate(-90 {:.1} {:.1})\" text-anchor=\"middle\">{} mm</text></svg>",
            x - 3.0, x + 3.0, x - 3.0, x + 3.0, x + 11.0, (y0 + y1) / 2.0, x + 11.0, (y0 + y1) / 2.0, fmt_mm(t.stickout)
        )
    })
}

fn b64(png: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(png)
}

/// A picture with its labels over it, and a caption.
fn figure(shot: &Option<Shot>, alt: &str, caption: &str) -> String {
    let Some(sh) = shot else { return String::new() };
    let mut s = format!("<figure><div class=\"shot\"><img alt=\"{}\" src=\"data:image/png;base64,{}\">", esc(alt), b64(&sh.png));
    for (at, text, class) in &sh.labels {
        if (0.0..=1.0).contains(&at[0]) && (0.0..=1.0).contains(&at[1]) {
            let _ = write!(s, "<span class=\"l {class}\" style=\"left:{:.2}%;top:{:.2}%\">{}</span>", at[0] * 100.0, at[1] * 100.0, esc(text));
        }
    }
    s.push_str("</div>");
    if !caption.is_empty() {
        let _ = write!(s, "<figcaption>{caption}</figcaption>");
    }
    s.push_str("</figure>");
    s
}

fn rgb(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The setup sheet as a self-contained HTML page, with pictures of the setup, each operation and the
/// simulation (run here: give `new_sim`, or None for the setup pictures only). `others`: the job's other
/// setups (`related`), whose tools join the load list.
pub fn sheet(cam: &Cam, part: &Part, paths: &[Toolpath], sim: Option<Sim>, others: Vec<SetupTools>) -> String {
    let mut vis = visuals(cam, part, paths, sim);
    vis.others = others;
    html(cam, part, paths, &vis)
}

/// The setup sheet as a self-contained HTML page.
pub fn html(cam: &Cam, part: &Part, paths: &[Toolpath], vis: &Visuals) -> String {
    let o = cam_paths::work_origin(cam, part);
    let (lo, hi) = cam_paths::stock_box(cam, part);
    let total = cam_paths::cycle_time(cam, paths);
    // where the cycle time goes, once the program has been simulated
    let split = (vis.sim.is_some() && !vis.air.is_empty()).then(|| crate::cam_sim::time_split(cam, paths, &vis.air, total));
    let used: Vec<u64> = cam.tools.iter().map(|t| t.id).filter(|id| paths.iter().any(|p| p.tool == *id && !p.moves.is_empty())).collect();
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<!doctype html><html><head><meta charset="utf-8"><title>{name} - setup sheet</title><style>
body{{font:13px/1.45 system-ui,sans-serif;color:#1d2330;margin:24px auto;max-width:1100px;padding:0 16px;background:#fff}}
h1{{font-size:22px;margin:0 0 4px}} h2{{font-size:15px;margin:22px 0 6px;border-bottom:2px solid #1d2330;padding-bottom:2px}}
.muted{{color:#667}} table{{border-collapse:collapse;width:100%}} th,td{{text-align:left;padding:4px 8px;border-bottom:1px solid #d6dae2;vertical-align:top}}
th{{background:#eef1f5;font-weight:600}} td.n{{text-align:right;font-variant-numeric:tabular-nums}}
.grid{{display:grid;grid-template-columns:1fr 1fr;gap:18px;align-items:start}} .kv td:first-child{{color:#556;width:42%}}
img{{max-width:100%;display:block;border-radius:6px}} .warn{{color:#b3401a}} .ok{{color:#1d7a3e}}
.kpis{{display:grid;grid-template-columns:repeat(auto-fit,minmax(130px,1fr));gap:8px;margin:14px 0 4px}}
.kpi{{border:1px solid #d6dae2;border-radius:8px;padding:8px 10px}} .kpi b{{display:block;font-size:17px;font-variant-numeric:tabular-nums}} .kpi span{{color:#667;font-size:11px;text-transform:uppercase;letter-spacing:.04em}}
.kpi.bad{{border-color:#e5a593;background:#fdf1ec}} .kpi.bad b{{color:#b3401a}}
figure{{margin:0}} figcaption{{color:#667;font-size:12px;margin-top:4px}}
figure{{text-align:center}} figcaption{{text-align:left}}
.shot{{position:relative;display:inline-block;max-width:100%;border:1px solid #d6dae2;border-radius:6px;vertical-align:top}} .shot img{{max-width:100%;max-height:360px;width:auto;border-radius:6px}}
.views .shot img{{max-height:300px}} .op .shot img{{max-height:280px}}
.l{{position:absolute;transform:translate(-50%,-50%);font-weight:700;font-size:12px;white-space:nowrap;pointer-events:none;text-shadow:0 0 3px #fff,0 0 3px #fff}}
.l.x{{color:#d83232}} .l.y{{color:#2aa14a}} .l.z{{color:#2f6fe0}} .l.wcs{{transform:translate(-110%,40%);font-size:11px;color:#1d2330}}
.l.dim{{background:#fff;border:1px solid #9aa3ae;border-radius:4px;padding:0 4px;font-weight:600;color:#1d2330;text-shadow:none}}
.views{{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin-top:12px}}
.ops{{display:grid;grid-template-columns:1fr 1fr;gap:14px}} .op{{border:1px solid #d6dae2;border-radius:8px;padding:10px;break-inside:avoid}}
.op h3{{font-size:14px;margin:0 0 6px;display:flex;gap:8px;align-items:center}} .sw{{width:12px;height:12px;border-radius:3px;display:inline-block;flex:none}}
.op .body{{display:grid;grid-template-columns:1fr auto;gap:10px;margin-top:8px}} .op table td{{padding:2px 6px}}
svg.tool{{display:block;max-width:90px;height:auto}} td.draw{{width:60px}} td.draw svg{{max-height:110px;width:auto}}
.legend{{display:flex;flex-wrap:wrap;gap:6px 14px;margin:8px 0}} .legend span{{display:flex;gap:6px;align-items:center}}
.load h2{{margin-top:14px}} .load .small{{font-size:11px;margin:6px 0 0}}
.cards{{display:grid;grid-template-columns:repeat(auto-fill,minmax(160px,1fr));gap:8px;margin-top:8px}}
.tc{{border:2px solid #1d2330;border-radius:8px;padding:6px 10px 8px;break-inside:avoid;line-height:1.3}} .tc.bad{{border-color:#b3401a;background:#fdf1ec}}
.tt{{display:flex;align-items:baseline;justify-content:space-between}} .tn{{font-size:34px;font-weight:800;line-height:1.05;font-variant-numeric:tabular-nums}}
.ord{{font-size:13px;font-weight:700;color:#556;border:1px solid #9aa3ae;border-radius:10px;padding:0 6px}} .pk{{font-size:12px;font-weight:700;text-transform:uppercase;letter-spacing:.04em;color:#445}}
.nm{{font-weight:700;margin-top:3px}} .ds{{font-size:14px;font-weight:600;margin-top:2px}} .so{{margin-top:3px}} .so b{{font-size:16px}} .hd{{color:#556;font-size:12px}}
.us{{display:flex;flex-wrap:wrap;gap:3px;margin-top:4px}} .chip{{background:#eef1f5;border-radius:4px;padding:0 5px;font-size:11px}}
.tf{{color:#b3401a;font-size:12px;font-weight:600;margin-top:3px}} .flag{{color:#b3401a;font-weight:700;margin:2px 0}} .okline{{color:#1d7a3e;font-weight:700;margin:2px 0}}
table.order{{margin-top:8px;width:auto}} table.order td,table.order th{{padding:2px 10px 2px 0}}
@media (max-width:700px){{.grid,.views,.ops{{grid-template-columns:1fr}} table{{display:block;overflow-x:auto}}}}
@media print{{body{{margin:0;max-width:none}} h2{{break-after:avoid}} tr,figure,.kpis,.load{{break-inside:avoid}} .ops{{grid-template-columns:1fr 1fr}} .cards{{grid-template-columns:repeat(4,1fr)}} .tc.bad{{-webkit-print-color-adjust:exact;print-color-adjust:exact}}}}
</style></head><body><h1>{name}</h1><div class="muted">Setup sheet · program {program} · {post}</div>"#,
        name = esc(&cam.name),
        program = cam.program,
        post = esc(crate::cam::POSTS.iter().find(|p| p.0 == cam.post).map(|p| p.1).unwrap_or(&cam.post)),
    );
    // what to load, first: the operator reads it standing at the tool changer
    s.push_str(&load(cam, paths, &vis.others, vis.machine.as_ref()).html());
    let n_ops = paths.iter().filter(|p| !p.moves.is_empty()).count();
    let mut kpis = vec![
        ("Cycle time", time(total), false),
        ("Stock", format!("{} × {} × {}", fmt_mm(hi.x - lo.x), fmt_mm(hi.y - lo.y), fmt_mm(hi.z - lo.z)), false),
        ("Material", cam.stock.material.clone(), false),
        ("Tools", used.len().to_string(), false),
        ("Operations", n_ops.to_string(), false),
    ];
    if let Some(t) = &split {
        kpis.push(("Air cutting", format!("{:.0}% of cycle time", t.pct(t.air_s)), false));
    }
    if vis.sim.is_some() {
        let n = vis.events.len();
        kpis.push(("Simulation", if n == 0 { "no problems".into() } else { format!("{n} problem{}", if n == 1 { "" } else { "s" }) }, n > 0));
        kpis.push(match vis.unfinished {
            None => ("Finishing", "every machined surface".into(), false),
            Some(u) => ("Finishing", format!("{} mm² left rough (up to {} mm)", u.area_mm2.round(), fmt_mm(u.max)), true),
        });
    }
    s.push_str("<div class=\"kpis\">");
    for (k, v, bad) in kpis {
        let _ = write!(s, "<div class=\"kpi{}\"><span>{k}</span><b>{}</b></div>", if bad { " bad" } else { "" }, esc(&v));
    }
    s.push_str("</div>");
    // setup summary and pictures
    let w = |v: DVec3| v - o;
    let mut kv: Vec<(&str, String)> = vec![
        ("Up direction", if cam.tilt == [0.0; 2] {
            format!("part {} faces the spindle", cam.orient)
        } else {
            format!("part {} faces the spindle, tilted {}° about X then {}° about Y", cam.orient, fmt_mm(cam.tilt[0]), fmt_mm(cam.tilt[1]))
        }),
        ("Work zero (G54)", cam_paths::work_zero_note(cam, part)),
        ("Stock", format!("{} × {} × {} mm, {}", fmt_mm(hi.x - lo.x), fmt_mm(hi.y - lo.y), fmt_mm(hi.z - lo.z), cam.stock.material)),
        ("Stock from / to (work)", format!("{} / {}", xyz(w(lo)), xyz(w(hi)))),
        ("Part from / to (work)", format!("{} / {}", xyz(w(part.lo)), xyz(w(part.hi)))),
        ("Clearance / retract", format!("{} / {} mm", fmt_mm(cam.clearance), fmt_mm(cam.retract))),
        ("Machine", if cam.machine.name.is_empty() { "custom".into() } else { cam.machine.name.clone() }),
        ("Tool changes", if cam.machine.tool_changer { "automatic".into() } else { "by hand (the program stops)".into() }),
        ("Spindle", format!("{} rpm, {} s to spin up", if cam.min_rpm > 0.0 { format!("{}–{}", fmt_mm(cam.min_rpm), fmt_mm(cam.max_rpm)) } else { format!("up to {}", fmt_mm(cam.max_rpm)) }, fmt_mm(cam.machine.spin_up))),
        ("Cycle time", time(total)),
    ];
    if let Some(t) = &split {
        let part = |s: f64| format!("{} ({:.0}%)", time(s), t.pct(s));
        let mut text = format!("cutting {}, air cutting {}", part(t.cut_s), part(t.air_s));
        if t.link_s > 0.5 {
            let _ = write!(text, " ({} of it links)", time(t.link_s));
        }
        let _ = write!(text, ", rapids {}, between operations {}", part(t.rapid_s), part(t.between_s));
        if t.other_s > 0.5 {
            let _ = write!(text, ", dwells and probing {}", part(t.other_s));
        }
        let _ = write!(text, "; not cutting {:.0}% in all", t.pct(t.non_cutting_s()));
        kv.push(("Time split", text));
    }
    kv.extend([("Tools / operations", format!("{} / {}", used.len(), paths.iter().filter(|p| !p.moves.is_empty()).count()))]);
    if let (Some(sj), Some(j)) = (&cam.soft_jaws, crate::cam_jaws::jaws(cam, part)) {
        kv.push((
            "Soft jaws",
            format!(
                "{} × {} × {} mm blanks, {} apart; part sits {} mm deep, jaw tops at Z{}",
                fmt_mm(sj.width),
                fmt_mm(sj.thickness),
                fmt_mm(sj.height),
                fmt_mm(sj.gap),
                fmt_mm(sj.grip),
                fmt_mm(j.top - o.z)
            ),
        ));
        if let Some(m) = &sj.mount {
            kv.push(("Jaw mounting", mount_text(m)));
        }
    }
    if !cam.jaws_of.is_empty() {
        kv.push(("Machines", format!("the soft jaws of {}: clamp both blanks in the vise on a spacer", cam.jaws_of)));
    }
    for (k, n) in cam.setup_notes().into_iter().enumerate() {
        kv.insert(k, (if k == 0 { "Before running" } else { "" }, n));
    }
    let taps: Vec<String> = used.iter().filter_map(|id| cam.tool(*id)).filter(|t| t.kind == ToolKind::Tap && !t.tapping_head).map(|t| format!("T{}", t.number)).collect();
    if !taps.is_empty() && cam.post != "linuxcnc" {
        let ctl = crate::cam::POSTS.iter().find(|p| p.0 == cam.post).map(|p| p.1).unwrap_or(&cam.post);
        kv.push((
            "Tapping",
            format!(
                "{ctl} has no rigid tapping: the spindle reverses at the bottom of each hole, so hold {} in a floating tap holder, or in a self-reversing tapping head (set it on the tool)",
                taps.join(", ")
            ),
        ));
    }
    match cam.probe.mode.as_str() {
        "plate" => kv.push((
            "Tool probing",
            format!(
                "touch plate {} mm thick at X{} Y{} (on Z{})",
                fmt_mm(cam.probe.plate_thickness),
                fmt_mm(cam.probe.plate_at[0]),
                fmt_mm(cam.probe.plate_at[1]),
                fmt_mm(cam.probe.plate_at[2])
            ),
        )),
        "setter" => kv.push(("Tool probing", "tool setter: zero the work Z with the first tool".into())),
        _ => {}
    }

    s.push_str("<h2>Setup</h2><div class=\"grid\"><div>");
    s.push_str(&figure(&vis.iso, "The part on the machine", "As on the machine, spindle above: the part, what holds it, the stock outline, and the X, Y and Z axes from the work zero."));
    s.push_str("</div><table class=\"kv\">");
    for (k, v) in &kv {
        let _ = write!(s, "<tr><td>{}</td><td>{}</td></tr>", k, esc(v));
    }
    s.push_str("</table></div><div class=\"views\">");
    s.push_str(&figure(&vis.top, "Top view", "Top: the stock's X and Y sizes."));
    s.push_str(&figure(&vis.front, "Front view", "Front, from the operator's side: X and Z sizes."));
    s.push_str("</div>");
    if !cam.fixtures.is_empty() {
        s.push_str("<h2>Fixtures</h2><table><tr><th>Name</th><th>From (work)</th><th>To (work)</th></tr>");
        for f in &cam.fixtures {
            let _ = write!(s, "<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&f.name), xyz(DVec3::from(f.min)), xyz(DVec3::from(f.max)));
        }
        s.push_str("</table>");
    }
    // tools
    // the details of each tool (what to load is at the top)
    s.push_str("<h2>Tool details</h2><table><tr><th></th><th>T</th><th>Tool</th><th>Ø</th><th>Flutes</th><th>Flute length</th><th>Stick-out</th><th>Speed</th><th>Feed / plunge</th><th>Used by</th></tr>");
    for id in &used {
        let Some(t) = cam.tool(*id) else { continue };
        let ops: Vec<String> = paths.iter().filter(|p| p.tool == *id && !p.moves.is_empty()).filter_map(|p| cam.op(p.op)).map(|o| esc(&o.name)).collect();
        let desc = t.describe();
        let name = if t.name.is_empty() || t.name == desc { esc(&desc) } else { format!("{}<div class=\"muted\">{}</div>", esc(&t.name), esc(&desc)) };
        // what the program runs: scaled with a capped spindle speed and capped at the machine's top feed
        let (feed, plunge) = cam.feeds(t);
        let _ = write!(
            s,
            "<tr><td class=\"draw\">{}</td><td>T{}</td><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{} mm</td><td class=\"n\">{} rpm</td><td class=\"n\">{} / {}</td><td>{}</td></tr>",
            tool_svg(t, 110.0),
            t.number,
            name,
            fmt_mm(t.diameter),
            t.flutes,
            fmt_mm(t.flute_length),
            fmt_mm(t.stickout),
            cam.spindle_rpm(t).round(),
            feed.round(),
            plunge.round(),
            ops.join(", ")
        );
    }
    s.push_str("</table>");
    // operations
    s.push_str("<h2>Operations</h2><table><tr><th>#</th><th>Operation</th><th>T</th><th>Z top / bottom (work)</th><th>Stepdown / stepover</th><th>Leave</th><th>Cut length</th><th>Time</th><th>Notes</th></tr>");
    let mut n = 0;
    let mut cards = String::new();
    for (pi, tp) in paths.iter().enumerate().filter(|(_, p)| !p.moves.is_empty()) {
        let (Some(op), Some(t)) = (cam.op(tp.op), cam.path_tool(tp.op, tp.tool)) else { continue };
        let t: &crate::cam::Tool = &t;
        n += 1;
        let mut prev = DVec3::new(0.0, 0.0, hi.z);
        let (mut zlo, mut zhi) = (f64::INFINITY, f64::NEG_INFINITY);
        for m in &tp.moves {
            let p = m.end(prev);
            if matches!(m, Move::Feed(..) | Move::Tap { .. }) {
                zlo = zlo.min(p.z.min(prev.z));
                // moves above the stock are lifts over fixtures and lead-ins, not cuts
                if p.z <= hi.z + 1e-6 {
                    zhi = zhi.max(p.z);
                }
            }
            if let Move::Tap { z, .. } = m {
                zlo = zlo.min(*z);
            }
            prev = p;
        }
        let z = if zlo.is_finite() && zhi.is_finite() { format!("{} / {}", fmt_mm(zhi - o.z), fmt_mm(zlo - o.z)) } else { "-".into() };
        let step = if matches!(op.kind, OpKind::Drill | OpKind::Tap | OpKind::Thread | OpKind::Chamfer | OpKind::Deburr | OpKind::Probe) {
            "-".to_string()
        } else {
            format!("{} mm / {}% Ø", fmt_mm(cam_paths::stepdown(op, t)), (cam_paths::stepover(op, t) / t.diameter.max(1e-9) * 100.0).round())
        };
        let mut notes: Vec<String> = vec![];
        if !op.pause.trim().is_empty() {
            notes.push(format!("STOPS FIRST: {}", op.pause.trim()));
        }
        match cam.coolant_for(t, Some(op)) {
            crate::cam::Coolant::Flood => notes.push("flood coolant".into()),
            crate::cam::Coolant::Mist => notes.push("mist coolant".into()),
            _ => {}
        }
        if op.kind == OpKind::Adaptive && op.chip_thinning {
            notes.push(format!("chip thinning: feed ×{:.2}", crate::cam::chip_thinning(cam_paths::stepover(op, t) / t.diameter.max(1e-9))));
        }
        if op.rest {
            notes.push("rest machining".into());
        }
        if let Some(plan) = &tp.probe {
            notes.push(esc(&format!("finds {} and sets {} (G54); jog the probe close to the work zero first", plan.what, plan.sets_text(o))));
        }
        // the feed schedule's report is information, not a warning
        notes.extend(tp.warnings.iter().filter(|w| !w.starts_with("feed schedule:")).map(|w| format!("<span class=\"warn\">{}</span>", esc(w))));
        if let Some(r) = &tp.feed_report {
            notes.push(esc(&format!(
                "feed schedule ({} W target): {} → {}, peak {} → {} W, mean while cutting {} → {} W; {}% of the cut at the feed ceiling",
                r.target_w.round(),
                time(r.time_before_s),
                time(r.time_after_s),
                r.peak_before_w.round(),
                r.peak_after_w.round(),
                r.mean_before_w.round(),
                r.mean_after_w.round(),
                r.at_ceiling_pct.round()
            )));
        }
        if let Some(l) = vis.loads.iter().find(|l| l.op == op.id) {
            let (c, u) = (&l.cut, &l.uses);
            let text = format!(
                "spindle {}% of the power it has at {} rpm ({} W, {} N·m); heaviest cut {} wide × {} deep at {} mm/min: {} N on the tool, bends {} mm, chip {} mm; worst limit {}%",
                (u.power * 100.0).round(),
                l.rpm.round(),
                c.power.round(),
                fmt_mm(c.torque),
                fmt_mm(l.width),
                fmt_mm(l.depth),
                l.feed.round(),
                c.force.round(),
                fmt_mm(c.deflection),
                fmt_mm(c.h_max),
                (l.ratio * 100.0).round()
            );
            // over a limit: a problem; within 15% of it: heavier than the cuts the limits were set from
            notes.push(if l.ratio > 1.0 {
                format!("<span class=\"warn\">{}</span>", esc(&text))
            } else if l.ratio > 0.85 {
                format!("<span class=\"warn\">{} (caution: above 85%)</span>", esc(&text))
            } else {
                esc(&text)
            });
        }
        if let Some(a) = vis.air.iter().find(|a| a.op == op.id).filter(|a| a.feed_s > 1.0) {
            let (air, light) = (a.air_s / a.feed_s * 100.0, a.light_s / a.feed_s * 100.0);
            let mut text = format!("feeding through air {}% of its feed time, next to nothing {}% more", air.round(), light.round());
            if let Some(o) = split.as_ref().and_then(|t| t.ops.iter().find(|o| o.op == op.id)).filter(|o| o.time_s > 0.0) {
                let _ = write!(
                    text,
                    "; of its {}: air cutting {} ({:.0}%), rapids {} ({:.0}%)",
                    time(o.time_s),
                    time(o.air_s),
                    100.0 * o.air_s / o.time_s,
                    time(o.rapid_s),
                    100.0 * o.rapid_s / o.time_s
                );
            }
            notes.push(if air + light > 50.0 && matches!(op.kind, OpKind::Adaptive | OpKind::Clear | OpKind::Pocket | OpKind::Face | OpKind::Contour) { format!("<span class=\"warn\">{}</span>", esc(&text)) } else { esc(&text) });
        }
        if let Some(c) = vis.chips.iter().find(|c| c.op == op.id) {
            let t = (c.open_s + c.slot_s + c.pocket_s).max(1e-9);
            if t > 1.0 {
                let text = format!(
                    "chips: fill up to {}% of the cavity they lie in; cutting {}% in pockets, {}% in slots; {} mm through packed chips",
                    (c.max_fill * 100.0).round(),
                    (c.pocket_s / t * 100.0).round(),
                    (c.slot_s / t * 100.0).round(),
                    c.recut_mm.round()
                );
                notes.push(if c.max_fill > 0.5 { format!("<span class=\"warn\">{}</span>", esc(&text)) } else { esc(&text) });
            }
        }
        let problems = vis.events.iter().filter(|e| e.op == op.id).count();
        if problems > 0 {
            notes.push(format!("<span class=\"warn\">{problems} problem(s) in the simulation</span>"));
        }
        let sw = format!("<span class=\"sw\" style=\"background:{}\"></span>", rgb(class_rgb(CLASS_PATH.saturating_add(pi as u8))));
        let leave = if op.leave > 0.0 || op.leave_floor > 0.0 { format!("{} / {} mm", fmt_mm(op.leave), fmt_mm(op.leave_floor)) } else { "-".into() };
        let _ = write!(cards, "<div class=\"op\"><h3>{sw}{n}. {} <span class=\"muted\">{} · T{}</span></h3>", esc(&op.name), op.kind.label(), t.number);
        cards.push_str(&figure(vis.ops.get(pi).unwrap_or(&None), &format!("{} toolpath", op.name), ""));
        let _ = write!(cards, "<div class=\"body\"><table class=\"kv\">");
        for (k, v) in [
            ("Tool", esc(&t.describe())),
            (
                "Speed / feed",
                if t.kind == ToolKind::Probe {
                    format!("probing at {} / {} mm/min", t.feed.round(), t.plunge_feed.round())
                } else {
                    format!("{} rpm / {} mm/min", cam.spindle_rpm(t).round(), cam.feeds(t).0.round())
                },
            ),
            ("Z top / bottom", z.clone()),
            ("Stepdown / over", step.clone()),
            ("Leave side / floor", leave.clone()),
            ("Cut length", format!("{} mm", tp.cut_length.round())),
            ("Time", time(tp.time)),
        ] {
            let _ = write!(cards, "<tr><td>{k}</td><td>{v}</td></tr>");
        }
        if !notes.is_empty() {
            let _ = write!(cards, "<tr><td>Notes</td><td>{}</td></tr>", notes.join("; "));
        }
        let _ = write!(cards, "</table>{}</div></div>", tool_svg(t, 120.0));
        let _ = write!(
            s,
            "<tr><td>{sw}{n}</td><td>{}<div class=\"muted\">{}</div></td><td>T{}</td><td class=\"n\">{z}</td><td class=\"n\">{step}</td><td class=\"n\">{}</td><td class=\"n\">{} mm</td><td class=\"n\">{}</td><td>{}</td></tr>",
            esc(&op.name),
            op.kind.label(),
            t.number,
            if op.leave > 0.0 || op.leave_floor > 0.0 { format!("{} / {}", fmt_mm(op.leave), fmt_mm(op.leave_floor)) } else { "-".into() },
            tp.cut_length.round(),
            time(tp.time),
            notes.join("; ")
        );
    }
    let _ = write!(s, "<tr><th></th><th>Total</th><th></th><th></th><th></th><th></th><th></th><th class=\"n\">{}</th><th></th></tr></table>", time(total));
    if !cards.is_empty() {
        s.push_str("<h2>Operation by operation</h2><p class=\"muted\">The stock after each operation, as simulated: its cut in its colour, the rest grey, raw stock beige. Cutting moves in the operation's colour, rapids in red.</p>");
        let _ = write!(s, "<div class=\"ops\">{cards}</div>");
    }
    if let Some((iso, top)) = &vis.sim {
        s.push_str("<h2>Simulation</h2><div class=\"views\">");
        s.push_str(&figure(iso, "The simulated result", ""));
        s.push_str(&figure(top, "The simulated result from the top", ""));
        s.push_str("</div><div class=\"legend\">");
        let chip = |c: [u8; 3], name: &str| format!("<span><i class=\"sw\" style=\"background:{}\"></i>{}</span>", rgb(c), esc(name));
        s.push_str(&chip(class_rgb(CLASS_STOCK), "raw stock"));
        for (pi, tp) in paths.iter().enumerate().filter(|(_, p)| !p.moves.is_empty()) {
            if let Some(op) = cam.op(tp.op) {
                s.push_str(&chip(class_rgb(CLASS_PATH.saturating_add(pi as u8)), &op.name));
            }
        }
        if !cam.follows.is_empty() {
            s.push_str(&chip(class_rgb(crate::cam_sim::CLASS_EARLIER), &format!("machined in {}", cam.follows)));
        }
        s.push_str(&chip(class_rgb(CLASS_GOUGE), "cut into the part"));
        s.push_str("</div>");
        if vis.events.is_empty() {
            s.push_str("<p class=\"ok\">The simulation found no crashes, gouges or rapids into the stock.</p>");
        } else {
            s.push_str("<table><tr><th>Problem</th><th>Operation</th><th>At (work)</th><th>Depth</th><th>What</th></tr>");
            for e in vis.events.iter().take(40) {
                let _ = write!(
                    s,
                    "<tr><td class=\"warn\">{}</td><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{} mm</td><td>{}</td></tr>",
                    e.kind.label(),
                    esc(cam.op(e.op).map(|o| o.name.as_str()).unwrap_or("?")),
                    xyz(DVec3::from(e.at) - o),
                    fmt_mm(e.depth),
                    esc(&e.what)
                );
            }
            s.push_str("</table>");
            if vis.events.len() > 40 {
                let _ = write!(s, "<p class=\"muted\">and {} more.</p>", vis.events.len() - 40);
            }
        }
    }
    s.push_str("<p class=\"muted\">Heights are in work coordinates, relative to the work zero. Made by rCAD.</p></body></html>\n");
    s
}

// ---------------------------------------------------------------- what to load in the tool changer

/// One setup's tools, in the order its program first uses them.
#[derive(Clone, Debug, Default)]
pub struct SetupTools {
    pub name: String,
    pub tools: Vec<Tool>,
}

impl SetupTools {
    /// A setup whose toolpaths aren't built here: the tools of its operations that aren't suppressed, in their order.
    pub fn from_ops(cam: &Cam) -> SetupTools {
        let mut tools: Vec<Tool> = vec![];
        for o in cam.ops.iter().filter(|o| !o.suppressed) {
            if let Some(t) = cam.tool(o.tool) {
                if !tools.iter().any(|x| x.id == t.id) {
                    tools.push(t.clone());
                }
            }
        }
        SetupTools { name: cam.name.clone(), tools }
    }
}

/// The other setups of the job setup `ci` belongs to: those it runs `with` (or that run it), and those it
/// follows or that follow it, all the way along, in the document's order.
pub fn related(cams: &[Cam], ci: usize) -> Vec<usize> {
    let linked = |a: &Cam, b: &Cam| a.follows == b.name || b.follows == a.name || a.with.contains(&b.name) || b.with.contains(&a.name);
    let mut set = vec![ci];
    let mut k = 0;
    while k < set.len() {
        let a = &cams[set[k]];
        for (j, b) in cams.iter().enumerate() {
            if !set.contains(&j) && b.name != a.name && linked(a, b) {
                set.push(j);
            }
        }
        k += 1;
    }
    set.retain(|&j| j != ci);
    set.sort();
    set
}

/// The tools a machine has (its machine file's tool table), to check the job against.
#[derive(Clone, Debug, Default)]
pub struct MachineTools {
    pub name: String,
    pub tools: Vec<Tool>,
}

/// The tool table of the installed machine the setup's `machine.model` names (None: no model, or one that isn't
/// installed here).
pub fn machine_tools(cam: &Cam) -> Option<MachineTools> {
    let r = crate::machine_file::resolve(&cam.machine.model)?;
    let f = crate::machine_file::read(&r.id).ok()?;
    Some(MachineTools { name: f.name, tools: f.tools })
}

/// Are these the same cutter (whatever their numbers, names and holders)?
pub fn same_tool(a: &Tool, b: &Tool) -> bool {
    let near = |x: f64, y: f64, tol: f64| (x - y).abs() <= tol;
    a.kind == b.kind
        && near(a.diameter, b.diameter, 0.01)
        && near(a.corner_radius, b.corner_radius, 0.01)
        && (!matches!(a.kind, ToolKind::Chamfer | ToolKind::Engrave | ToolKind::Drill | ToolKind::SpotDrill | ToolKind::CenterDrill | ToolKind::TaperedBall | ToolKind::Dovetail) || near(a.angle, b.angle, 0.5))
        && (!matches!(a.kind, ToolKind::Tap | ToolKind::ThreadMill) || near(a.pitch, b.pitch, 1e-3))
        && (a.kind != ToolKind::Slot || near(a.cutting_width, b.cutting_width, 0.01))
}

/// One tool to load.
#[derive(Clone, Debug)]
pub struct LoadTool {
    pub tool: Tool,
    /// Where the job first uses it, 1 = the first tool.
    pub order: usize,
    /// The setups that use it (indexes into `Load::setups`).
    pub setups: Vec<usize>,
    /// What's wrong: not in the machine's tool table, another tool wants the pocket, …
    pub flags: Vec<String>,
}

/// What to put in the tool changer (or have ready, without one) for a job.
#[derive(Clone, Debug, Default)]
pub struct Load {
    pub changer: bool,
    /// Pockets in the changer, 0 = not known.
    pub pockets: u32,
    /// The machine whose tool table the tools were checked against.
    pub machine: Option<String>,
    /// Each setup and its tool numbers in the order it uses them.
    pub setups: Vec<(String, Vec<u32>)>,
    /// Every tool of the job, in the order it is first used.
    pub tools: Vec<LoadTool>,
    /// Problems with the load as a whole.
    pub flags: Vec<String>,
    /// Things to know that aren't problems.
    pub notes: Vec<String>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A tool in a few words: its name if it has one, else what it is.
fn tool_words(t: &Tool) -> String {
    let d = t.describe();
    if t.name.is_empty() || t.name == d { d } else { format!("{} ({d})", t.name) }
}

impl Load {
    /// The title of the block: with a changer, what goes in it; without, the tools to have at hand.
    pub fn title(&self) -> &'static str {
        if self.changer { "Load in the tool changer" } else { "Tools for this job (changed by hand)" }
    }

    /// One load does the whole job: no pocket wanted by two tools and no more tools than pockets.
    pub fn one_load(&self) -> bool {
        self.flags.is_empty() && self.tools.iter().all(|t| t.flags.is_empty())
    }

    /// From the setups' tools (`uses`: setup index and tool, in the order the job uses them; a tool may come
    /// more than once), with the machine settings of `cam` and the machine's own tool table if there is one.
    pub fn new(cam: &Cam, names: Vec<String>, uses: &[(usize, Tool)], table: Option<&MachineTools>) -> Load {
        let changer = cam.machine.tool_changer;
        let pockets = cam.machine.tool_pockets;
        let mut load = Load { changer, pockets, machine: table.map(|m| m.name.clone()), setups: names.iter().map(|n| (n.clone(), vec![])).collect(), ..Default::default() };
        let multi = names.len() > 1;
        let setup_name = |i: usize| names.get(i).cloned().unwrap_or_else(|| format!("setup {}", i + 1));
        for (si, t) in uses {
            if let Some(s) = load.setups.get_mut(*si) {
                if !s.1.contains(&t.number) {
                    s.1.push(t.number);
                }
            }
            match load.tools.iter_mut().find(|l| l.tool.number == t.number && same_tool(&l.tool, t)) {
                Some(l) => {
                    if !l.setups.contains(si) {
                        l.setups.push(*si);
                    }
                    // one load, but another setup was simulated with it out further or less far
                    if (l.tool.stickout - t.stickout).abs() > 0.5 {
                        let f = format!("set to {} mm stick-out in {}", fmt_mm(t.stickout), setup_name(*si));
                        if !l.flags.contains(&f) {
                            l.flags.push(f);
                        }
                    }
                }
                None => {
                    let order = load.tools.len() + 1;
                    load.tools.push(LoadTool { tool: t.clone(), order, setups: vec![*si], flags: vec![] });
                }
            }
        }
        let slot = if changer { "pocket" } else { "number" };
        let used_by = |l: &LoadTool| if multi { format!(" in {}", l.setups.iter().map(|&i| setup_name(i)).collect::<Vec<_>>().join(", ")) } else { String::new() };
        // two different tools with one number
        let n = load.tools.len();
        for i in 0..n {
            let rivals: Vec<String> = (0..n)
                .filter(|&j| j != i && load.tools[j].tool.number == load.tools[i].tool.number)
                .map(|j| format!("{}{}", tool_words(&load.tools[j].tool), used_by(&load.tools[j])))
                .collect();
            if !rivals.is_empty() {
                let f = format!("{slot} {} is also wanted by {}", load.tools[i].tool.number, rivals.join(" and "));
                load.tools[i].flags.push(f);
            }
        }
        let mut seen = vec![];
        for l in &load.tools {
            let num = l.tool.number;
            if seen.contains(&num) {
                continue;
            }
            let k = load.tools.iter().filter(|x| x.tool.number == num).count();
            if k > 1 {
                seen.push(num);
                load.flags.push(format!("T{num}: {k} different tools want {slot} {num}; renumber one so a single load does the job"));
            }
        }
        // one tool under two numbers: it takes two pockets
        for i in 0..n {
            for j in i + 1..n {
                let (a, b) = (&load.tools[i], &load.tools[j]);
                if same_tool(&a.tool, &b.tool) && a.tool.number != b.tool.number {
                    load.notes.push(format!(
                        "the {} is T{}{} and T{}{}: one tool, two {slot}s (give both the same number to load it once)",
                        a.tool.describe(),
                        a.tool.number,
                        used_by(a),
                        b.tool.number,
                        used_by(b)
                    ));
                }
            }
        }
        // the changer's size
        if changer && pockets > 0 {
            let mut nums: Vec<u32> = load.tools.iter().map(|l| l.tool.number).collect();
            nums.sort();
            nums.dedup();
            if nums.len() > pockets as usize {
                load.flags.push(format!("the job needs {} pockets and the changer has {pockets}: some tools go in by hand during the job", nums.len()));
            }
            for l in load.tools.iter_mut() {
                if l.tool.number == 0 || l.tool.number > pockets {
                    l.flags.push(format!("pocket {} isn't in the changer (pockets 1 to {pockets})", l.tool.number));
                }
            }
        }
        // the machine's tool table
        match table {
            Some(m) if m.tools.is_empty() => {
                load.notes.push(format!("{}'s machine file has no tool table yet, so the pockets aren't checked (add its tools under Machines, or cam_machine take_tools)", m.name))
            }
            Some(m) => {
                for l in load.tools.iter_mut() {
                    let t = &l.tool;
                    match m.tools.iter().find(|x| x.number == t.number) {
                        Some(x) if same_tool(x, t) => {
                            if (x.stickout - t.stickout).abs() > 0.5 {
                                l.flags.push(format!("{}'s tool table has it at {} mm stick-out", m.name, fmt_mm(x.stickout)));
                            }
                        }
                        Some(x) => l.flags.push(format!("{}'s tool table has the {} in {slot} {}", m.name, x.describe(), t.number)),
                        None => {
                            let elsewhere = m.tools.iter().find(|x| same_tool(x, t)).map(|x| format!(" (it has this tool as T{})", x.number)).unwrap_or_default();
                            l.flags.push(format!("not in {}'s tool table{elsewhere}", m.name));
                        }
                    }
                }
            }
            None if !cam.machine.model.is_empty() => load.notes.push(format!("the machine {} isn't installed here, so the pockets aren't checked against its tool table", cam.machine.model)),
            None => {}
        }
        load
    }

    /// The job's tools as JSON, for the agent's result.
    pub fn json(&self) -> serde_json::Value {
        let tools: Vec<serde_json::Value> = self
            .tools
            .iter()
            .map(|l| {
                let t = &l.tool;
                let mut v = serde_json::json!({
                    "t": t.number,
                    "tool": t.describe(),
                    "stickout": t.stickout,
                    "holder": holder_text(t),
                    "first_use": l.order,
                });
                if !t.name.is_empty() && t.name != t.describe() {
                    v["name"] = t.name.clone().into();
                }
                if self.setups.len() > 1 {
                    v["setups"] = l.setups.iter().filter_map(|&i| self.setups.get(i).map(|s| s.0.clone())).collect::<Vec<_>>().into();
                }
                if !l.flags.is_empty() {
                    v["flags"] = l.flags.clone().into();
                }
                v
            })
            .collect();
        let mut v = serde_json::json!({"title": self.title(), "tool_changer": self.changer, "tools": tools, "one_load": self.one_load()});
        if self.pockets > 0 {
            v["pockets"] = self.pockets.into();
        }
        if let Some(m) = &self.machine {
            v["checked_against"] = m.clone().into();
        }
        if self.setups.len() > 1 {
            v["setups"] = self.setups.iter().map(|(n, t)| serde_json::json!({"name": n, "tools": t})).collect::<Vec<_>>().into();
        }
        if !self.flags.is_empty() {
            v["flags"] = self.flags.clone().into();
        }
        if !self.notes.is_empty() {
            v["notes"] = self.notes.clone().into();
        }
        v
    }

    /// The block at the top of the sheet.
    pub fn html(&self) -> String {
        let mut s = String::new();
        let mut sub = vec![plural(self.tools.len(), "tool", "tools")];
        if let Some(m) = &self.machine {
            sub.push(esc(m));
        }
        if self.changer && self.pockets > 0 {
            sub.push(format!("{} pockets", self.pockets));
        }
        if self.setups.len() > 1 {
            sub.push(plural(self.setups.len(), "setup", "setups"));
        }
        let _ = write!(s, "<section class=\"load\"><h2>{} <span class=\"muted\">· {}</span></h2>", self.title(), sub.join(" · "));
        if self.tools.is_empty() {
            s.push_str("<p class=\"muted\">No operation has a toolpath yet.</p></section>");
            return s;
        }
        let bad = self.flags.len() + self.tools.iter().filter(|t| !t.flags.is_empty()).count();
        for f in &self.flags {
            let _ = write!(s, "<div class=\"flag\">{}</div>", esc(f));
        }
        if bad > 0 && self.flags.is_empty() {
            let _ = write!(s, "<div class=\"flag\">{} to check: see the red cards</div>", plural(bad, "tool", "tools"));
        } else if bad == 0 && self.setups.len() > 1 {
            let _ = write!(s, "<div class=\"okline\">One load covers all {} setups.</div>", self.setups.len());
        }
        s.push_str("<div class=\"cards\">");
        for l in &self.tools {
            let t = &l.tool;
            let _ = write!(s, "<div class=\"tc{}\"><div class=\"tt\"><b class=\"tn\">T{}</b><span class=\"ord\">#{}</span></div>", if l.flags.is_empty() { "" } else { " bad" }, t.number, l.order);
            if self.changer {
                let _ = write!(s, "<div class=\"pk\">pocket {}</div>", t.number);
            }
            let d = t.describe();
            if !t.name.is_empty() && t.name != d {
                let _ = write!(s, "<div class=\"nm\">{}</div>", esc(&t.name));
            }
            let _ = write!(s, "<div class=\"ds\">{}</div>", esc(&d));
            let _ = write!(s, "<div class=\"so\"><b>{} mm</b> stick-out</div><div class=\"hd\">{}</div>", fmt_mm(t.stickout), esc(&holder_text(t)));
            if self.setups.len() > 1 {
                // in every setup: one chip, not a list of long setup names
                let names: Vec<String> = if l.setups.len() == self.setups.len() {
                    vec![format!("<span class=\"chip\">all {} setups</span>", self.setups.len())]
                } else {
                    l.setups.iter().filter_map(|&i| self.setups.get(i)).map(|x| format!("<span class=\"chip\">{}</span>", esc(&x.0))).collect()
                };
                let _ = write!(s, "<div class=\"us\">{}</div>", names.join(""));
            }
            for f in &l.flags {
                let _ = write!(s, "<div class=\"tf\">{}</div>", esc(f));
            }
            s.push_str("</div>");
        }
        s.push_str("</div>");
        if self.setups.len() > 1 {
            s.push_str("<table class=\"order\">");
            for (n, nums) in &self.setups {
                let seq: Vec<String> = nums.iter().map(|k| format!("T{k}")).collect();
                let _ = write!(s, "<tr><td>{}</td><td>{}</td><td class=\"n\">{}</td></tr>", esc(n), if seq.is_empty() { "-".into() } else { seq.join(" → ") }, plural(nums.len(), "tool", "tools"));
            }
            let mut all: Vec<u32> = self.tools.iter().map(|l| l.tool.number).collect();
            all.dedup();
            let _ = write!(
                s,
                "<tr><th>Whole job</th><th>{}</th><th class=\"n\">{}</th></tr></table>",
                all.iter().map(|k| format!("T{k}")).collect::<Vec<_>>().join(" "),
                plural(self.tools.len(), "tool", "tools")
            );
        }
        let mut foot = vec!["#: the order the job first uses each tool".to_string(), "stick-out from the collet nut face, as the simulation assumed: set it when you load the tool".to_string()];
        foot.extend(self.notes.iter().cloned());
        let _ = write!(s, "<p class=\"muted small\">{}.</p></section>", esc(&foot.join("; ")));
        s
    }
}

/// The holder: its name, else its diameter.
fn holder_text(t: &Tool) -> String {
    let h = if t.holder_name.is_empty() { format!("Ø{} mm holder", fmt_mm(t.holder_diameter)) } else { t.holder_name.clone() };
    if t.kind == ToolKind::Tap && t.tapping_head { format!("{h}, self-reversing tapping head") } else { h }
}

/// The job's tools in the order it uses them, from built toolpaths (a job's combined setup gives each station's
/// tools ids of their own, `cam_job::ID_STRIDE` apart, and its name is the stations' joined by " + "), then the
/// tools of `others`, setups of the same job not built here.
pub fn job_uses(cam: &Cam, paths: &[Toolpath], others: &[SetupTools]) -> (Vec<String>, Vec<(usize, Tool)>) {
    let stride = crate::cam_job::ID_STRIDE;
    let mut uses: Vec<(usize, Tool)> = vec![];
    for p in paths.iter().filter(|p| !p.moves.is_empty()) {
        let Some(t) = cam.tool(p.tool) else { continue };
        let st = (t.id / stride) as usize;
        if !uses.iter().any(|(s, u)| *s == st && u.id == t.id) {
            uses.push((st, t.clone()));
        }
    }
    let stations = uses.iter().map(|u| u.0 + 1).max().unwrap_or(1).max(cam.tools.iter().map(|t| (t.id / stride) as usize + 1).max().unwrap_or(1));
    let joined: Vec<&str> = cam.name.split(" + ").collect();
    let mut names: Vec<String> = if stations == 1 {
        vec![cam.name.clone()]
    } else if joined.len() == stations {
        joined.iter().map(|s| s.to_string()).collect()
    } else {
        (1..=stations).map(|k| format!("station {k}")).collect()
    };
    for o in others {
        if names.contains(&o.name) {
            continue;
        }
        names.push(o.name.clone());
        uses.extend(o.tools.iter().map(|t| (names.len() - 1, t.clone())));
    }
    (names, uses)
}

/// The load list of a sheet: the setup's (or job's) tools with those of `others`, checked against `table`.
pub fn load(cam: &Cam, paths: &[Toolpath], others: &[SetupTools], table: Option<&MachineTools>) -> Load {
    let (names, uses) = job_uses(cam, paths, others);
    Load::new(cam, names, &uses, table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_lists_tools_and_operations() {
        let mut tris = vec![];
        let q = |x: f64, y: f64, z: f64| DVec3::new(x, y, z);
        for z in [0.0, 10.0] {
            tris.push([q(0.0, 0.0, z), q(40.0, 0.0, z), q(40.0, 30.0, z)]);
            tris.push([q(0.0, 0.0, z), q(40.0, 30.0, z), q(0.0, 30.0, z)]);
        }
        let part = Part::new(&tris, &[], "top");
        let mut c = Cam { name: "Plate <A>".into(), ..Default::default() };
        let t = crate::cam::presets().into_iter().find(|t| t.kind == ToolKind::Flat && t.diameter == 6.0).unwrap();
        let t = c.add_tool(t);
        c.add_op(OpKind::Face, t);
        c.add_op(OpKind::Contour, t);
        c.fixtures.push(Default::default());
        let paths = cam_paths::generate(&c, &part);
        let vis = visuals(&c, &part, &paths, Some(new_sim(&c, &part, &paths, None)));
        assert!(vis.iso.as_ref().unwrap().png.starts_with(b"\x89PNG"));
        assert!(vis.ops.iter().filter(|o| o.is_some()).count() == 2 && vis.sim.is_some());
        let h = html(&c, &part, &paths, &vis);
        assert!(h.contains("Plate &lt;A&gt;") && h.contains("data:image/png;base64,"));
        assert!(h.contains("<svg class=\"tool\"") && h.contains("Operation by operation") && h.contains("class=\"l ax x\""));
        assert!(h.contains("Face 1") && h.contains("Contour 1") && h.contains(">T1<") && h.contains("Clamp"));
        assert!(h.contains("Ø6 flat end mill"));
        // a tool set faster than the spindle goes: the sheet shows the feeds the program runs
        let mut fast = c.clone();
        fast.max_rpm = 10000.0;
        fast.tools[0].rpm = 20000.0;
        fast.tools[0].feed = 1234.0;
        fast.tools[0].plunge_feed = 300.0;
        let h = html(&fast, &part, &paths, &vis);
        assert!(h.contains("617 / 150") && h.contains("10000 rpm / 617 mm/min") && !h.contains("1234"));
        // the tools to load come first, before the setup; without a changer they're changed by hand
        let top = h.find("<section class=\"load\">").unwrap();
        assert!(top < h.find("<h2>Setup</h2>").unwrap() && top < h.find("class=\"kpis\"").unwrap());
        assert!(h.contains("Tools for this job (changed by hand)") && h.contains("<b class=\"tn\">T1</b>") && h.contains("<b>24 mm</b> stick-out"));
        assert!(!h.contains("pocket 1") && h.contains("Tool details"));
        let mut atc = c.clone();
        atc.machine.tool_changer = true;
        let h = html(&atc, &part, &paths, &vis);
        assert!(h.contains("Load in the tool changer") && h.contains("pocket 1") && !h.contains("class=\"flag\""));
        // the job's other setups join the list: the same tool in both, one load does it
        let mut vis = vis;
        let mut op2 = atc.clone();
        op2.name = "Op 2".into();
        let drill = crate::cam::presets().into_iter().find(|t| t.kind == ToolKind::Drill).unwrap();
        let d = op2.add_tool(drill);
        op2.add_op(OpKind::Drill, d);
        vis.others = vec![SetupTools::from_ops(&op2)];
        let h = html(&atc, &part, &paths, &vis);
        assert!(h.contains("One load covers all 2 setups") && h.contains("<span class=\"chip\">all 2 setups</span>") && h.contains("<span class=\"chip\">Op 2</span>") && h.contains("T1 → T2") && h.contains("<th>Whole job</th><th>T1 T2</th>"));
        let l = load(&atc, &paths, &vis.others, None);
        assert_eq!(l.tools.iter().map(|t| (t.tool.number, t.setups.clone(), t.order)).collect::<Vec<_>>(), [(1, vec![0, 1], 1), (2, vec![1], 2)]);
        assert!(l.one_load() && l.json()["setups"][1]["tools"] == serde_json::json!([1, 2]));
    }

    fn tool(kind: ToolKind, d: f64, number: u32) -> Tool {
        let mut t = crate::cam::presets().into_iter().find(|t| t.kind == kind).unwrap();
        t.diameter = d;
        t.number = number;
        t.name.clear();
        t
    }

    fn atc(pockets: u32) -> Cam {
        let mut c = Cam::default();
        c.machine.tool_changer = true;
        c.machine.tool_pockets = pockets;
        c
    }

    /// Two different tools wanting one pocket (across setups), and one tool under two numbers.
    #[test]
    fn load_flags_pocket_conflicts() {
        let names = vec!["Op 1".to_string(), "Op 2".to_string()];
        let uses = [(0, tool(ToolKind::Flat, 6.0, 1)), (0, tool(ToolKind::Chamfer, 6.0, 2)), (1, tool(ToolKind::Drill, 5.0, 2)), (1, tool(ToolKind::Flat, 6.0, 3))];
        let l = Load::new(&atc(0), names, &uses, None);
        assert_eq!(l.tools.len(), 4);
        assert!(!l.one_load());
        assert!(l.flags.iter().any(|f| f.contains("T2: 2 different tools want pocket 2")), "{:?}", l.flags);
        let chamfer = l.tools.iter().find(|t| t.tool.kind == ToolKind::Chamfer).unwrap();
        assert!(chamfer.flags[0].starts_with("pocket 2 is also wanted by Ø5") && chamfer.flags[0].ends_with("in Op 2"), "{:?}", chamfer.flags);
        assert!(l.tools[0].flags.is_empty() && l.notes.iter().any(|n| n.contains("is T1 in Op 1 and T3 in Op 2: one tool, two pockets")), "{:?}", l.notes);
        let h = l.html();
        assert!(h.contains("class=\"tc bad\"") && h.contains("class=\"flag\""));
        let j = l.json();
        assert_eq!(j["one_load"], false);
        assert!(j["tools"][1]["flags"][0].as_str().unwrap().contains("also wanted"));
    }

    #[test]
    fn load_flags_one_tool_at_two_stick_outs() {
        let mut long = tool(ToolKind::Flat, 6.0, 1);
        long.stickout = 40.0;
        let names = || vec!["Op 1".to_string(), "Op 2".to_string()];
        let l = Load::new(&atc(0), names(), &[(0, tool(ToolKind::Flat, 6.0, 1)), (1, long.clone())], None);
        assert_eq!(l.tools[0].flags, vec!["set to 40 mm stick-out in Op 2".to_string()]);
        assert!(!l.one_load() && l.html().contains("set to 40 mm stick-out in Op 2"));
        assert!(Load::new(&atc(0), names(), &[(0, long.clone()), (1, long)], None).one_load());
    }

    /// Tools missing from the machine's tool table, or with another tool in their pocket there, and more tools than pockets.
    #[test]
    fn load_flags_missing_pockets() {
        let table = MachineTools { name: "DMC2".into(), tools: vec![tool(ToolKind::Flat, 6.0, 1), tool(ToolKind::Chamfer, 6.0, 4), tool(ToolKind::Drill, 3.0, 3)] };
        let mut long = tool(ToolKind::Flat, 6.0, 1);
        long.stickout = table.tools[0].stickout + 5.0;
        let uses = [(0, long), (0, tool(ToolKind::Chamfer, 6.0, 2)), (0, tool(ToolKind::Drill, 5.0, 3)), (0, tool(ToolKind::Ball, 4.0, 9))];
        let l = Load::new(&atc(3), vec!["Op 1".into()], &uses, Some(&table));
        let f: Vec<&Vec<String>> = l.tools.iter().map(|t| &t.flags).collect();
        assert!(f[0].len() == 1 && f[0][0].contains("DMC2's tool table has it at"), "{f:?}");
        assert_eq!(f[1], &vec!["not in DMC2's tool table (it has this tool as T4)".to_string()]);
        assert!(f[2][0].starts_with("DMC2's tool table has the Ø3") && f[2][0].ends_with("in pocket 3"), "{f:?}");
        assert!(f[3].contains(&"pocket 9 isn't in the changer (pockets 1 to 3)".to_string()) && f[3].contains(&"not in DMC2's tool table".to_string()), "{f:?}");
        assert!(l.flags.iter().any(|x| x.contains("needs 4 pockets and the changer has 3")), "{:?}", l.flags);
        assert!(l.html().contains("Load in the tool changer <span class=\"muted\">· 4 tools · DMC2 · 3 pockets"));
        // all in their pockets: nothing flagged; an empty table is a note, not a problem
        let ok = Load::new(&atc(8), vec!["Op 1".into()], &[(0, tool(ToolKind::Flat, 6.0, 1)), (0, tool(ToolKind::Chamfer, 6.0, 4))], Some(&table));
        assert!(ok.one_load() && ok.notes.is_empty());
        let empty = Load::new(&atc(8), vec!["Op 1".into()], &uses, Some(&MachineTools { name: "DMC2".into(), tools: vec![] }));
        assert!(empty.notes[0].contains("no tool table yet") && empty.tools.iter().all(|t| t.flags.iter().all(|f| f.contains("isn't in the changer"))));
    }

    /// The setups of one job: those it follows or runs with, all the way along; and a job's combined setup split by station.
    #[test]
    fn load_of_a_job() {
        let named = |n: &str, follows: &str, with: &[&str]| Cam { name: n.into(), follows: follows.into(), with: with.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let cams = vec![named("Op 1", "", &["Op 2"]), named("Jaws", "", &[]), named("Op 2", "Op 1", &[]), named("Engrave", "Op 2", &[])];
        assert_eq!(related(&cams, 0), [2, 3]);
        assert_eq!(related(&cams, 3), [0, 2]);
        assert!(related(&cams, 1).is_empty());
        // a combined job setup: station 1's tools are ID_STRIDE on
        let mut c = atc(0);
        c.name = "Op 1 + Op 2".into();
        let mut a = tool(ToolKind::Flat, 6.0, 1);
        a.id = 1;
        let mut b = a.clone();
        b.id += crate::cam_job::ID_STRIDE;
        c.tools = vec![a, b];
        let path = |tool: u64| Toolpath { tool, moves: vec![Move::Rapid([0.0; 3])], ..Default::default() };
        let (names, uses) = job_uses(&c, &[path(1), path(1 + crate::cam_job::ID_STRIDE)], &[SetupTools::from_ops(&cams[3])]);
        assert_eq!(names, ["Op 1", "Op 2", "Engrave"]);
        assert_eq!(uses.iter().map(|u| u.0).collect::<Vec<_>>(), [0, 1]);
    }
}

/// The screw holes the jaw blanks need, for the sheet.
pub fn mount_text(m: &crate::cam::JawMount) -> String {
    let xs: Vec<String> = m.holes.iter().map(|x| fmt_mm(*x)).collect();
    format!(
        "{}: {} × Ø{} through, Ø{} counterbore leaving {} mm under the head, {} mm from the grip face at X {} from the jaw middle",
        m.name,
        m.holes.len(),
        fmt_mm(m.drill),
        fmt_mm(m.cbore),
        fmt_mm(m.seat),
        fmt_mm(m.inset),
        xs.join(", ")
    )
}
