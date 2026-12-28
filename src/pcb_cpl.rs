//! The pick and place file (CPL) as JLCPCB reads it, and what to look at in its placement preview.
//!
//! JLCPCB turns its own drawing of a part counter-clockwise by the file's rotation, seen from the
//! side the part is on. rCAD keeps a bottom part's angle as seen from the top (`Part::xf`: mirrored
//! left to right, then turned), so a bottom part's angle is negated. The drawing at 0° is JLCPCB's,
//! not rCAD's, so many packages need a correction on top. Where those rules come from and how sure
//! they are: docs/jlcpcb-placement.md.

use std::fmt::Write as _;

use serde_json::{json, Value};

use crate::pcb::{self, Part, Pcb};
use crate::pcb_lib::{self, Footprint, P};

/// The part fields that correct a placement (named as in KiBot and older versions of the
/// Fabrication Toolkit). They set up the placement file and stay out of the BOM.
pub const ROTATION_FIELDS: [&str; 2] = ["JLCPCB Rotation Offset", "JLCRotOffset"];
pub const POSITION_FIELDS: [&str; 2] = ["JLCPCB Position Offset", "JLCPosOffset"];

/// Whether a part field only corrects the placement file.
pub fn is_placement_field(name: &str) -> bool {
    ROTATION_FIELDS.iter().chain(&POSITION_FIELDS).any(|f| f.eq_ignore_ascii_case(name.trim()))
}

/// Where a part's rotation correction came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The part's own field.
    Field,
    /// The package table.
    Package,
    /// Nothing is known: written as the footprint is drawn.
    None,
}

/// A part's line in the placement file.
#[derive(Clone, Debug)]
pub struct Placement {
    pub reference: String,
    pub footprint: String,
    pub bottom: bool,
    /// The middle of the soldered pads, moved by the position field.
    pub at: P,
    pub rotation: f64,
    /// Degrees added for JLCPCB's drawing, counter-clockwise seen from the part's side.
    pub correction: f64,
    pub basis: Basis,
    /// Turning it half round matters (anything but resistors, plain capacitors and the like).
    pub oriented: bool,
    /// Why the package has no built-in correction, when something is known about it.
    pub hint: Option<String>,
    /// How far the file's position is from the footprint's origin, mm.
    pub moved: f64,
    /// Correction fields that couldn't be read (and were not used).
    pub errors: Vec<String>,
}

/// The first of the fields that is filled in.
fn field<'a>(part: &'a Part, names: &[&str]) -> Option<(&'a str, &'a str)> {
    names.iter().find_map(|n| part.fields.iter().find(|(k, v)| k.trim().eq_ignore_ascii_case(n) && !v.trim().is_empty())).map(|(k, v)| (k.trim(), v.trim()))
}

fn number(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite() && v.abs() <= 1e4)
}

/// The middle of the box around the soldered pads, in footprint coordinates. JLCPCB asks for the
/// part's centre, and its drawings have their origin there; a footprint's own origin may be pin 1.
fn pad_centre(fp: &Footprint) -> P {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in fp.copper_pads() {
        for k in 0..2 {
            lo[k] = lo[k].min(p.at[k] - p.size[k] / 2.0);
            hi[k] = hi[k].max(p.at[k] + p.size[k] / 2.0);
        }
    }
    if lo[0].is_finite() { [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0] } else { [0.0; 2] }
}

/// The corner pad 1 is in, seen from the part's side, in quarter turns counter-clockwise from the
/// bottom right. None when it isn't in a corner.
fn pin1_corner(fp: &Footprint) -> Option<i32> {
    let c = pad_centre(fp);
    let p = fp.copper_pads().find(|p| p.num == "1")?;
    let d = pcb::sub(p.at, c);
    if d[0].abs() < 0.1 || d[1].abs() < 0.1 {
        return None;
    }
    Some(match (d[0] > 0.0, d[1] > 0.0) {
        (true, false) => 0,
        (true, true) => 1,
        (false, true) => 2,
        (false, false) => 3,
    })
}

/// What is known of a package in JLCPCB's drawings: the start of its name, the corner pin 1 is in at
/// 0° (0 bottom right, 3 bottom left, as `pin1_corner`), and None where the sources agree and a
/// placement in JLCPCB's preview bears them out, or else why it is only a hint.
const PACKAGES: &[(&str, i32, Option<&str>)] = &[
    ("SOIC-", 3, None),
    ("TSSOP-", 3, None),
    ("HTSSOP-", 3, None),
    ("SOT-223-3", 0, None),
    ("SOT-23-5", 0, Some("JLCPCB's own drawings of this package differ from part to part")),
    ("SOT-23-6", 3, Some("published corrections for this package disagree")),
    ("SOT-23", 0, Some("published corrections for this package disagree")),
    ("QFN-", 3, Some("published corrections for this package disagree")),
    ("DFN-", 3, Some("from published tables only")),
    ("LQFP-", 3, Some("from published tables only")),
    ("TQFP-", 3, Some("from published tables only")),
    ("SSOP-", 3, Some("from published tables only")),
    ("MSOP-", 3, Some("from published tables only")),
];

/// The package correction for a footprint: degrees and whether to apply them, or a hint only.
fn package(fp: &Footprint) -> (Option<f64>, Option<String>) {
    let name = fp.name.rsplit(':').next().unwrap_or(&fp.name);
    // a footprint from elsewhere can be drawn or numbered another way
    if !pcb_lib::is_builtin_footprint(&fp.name) && fp.source != crate::kicad_libs::CREDIT {
        return (None, None);
    }
    if ["LED_", "D_", "CP_"].iter().any(|p| name.starts_with(p)) {
        return (None, Some("0 or 180 depending on the part: JLCPCB draws some with the marked end on the other side".into()));
    }
    let Some((_, corner, why)) = PACKAGES.iter().find(|(n, ..)| name.starts_with(n) || name == n.trim_end_matches("-3")) else {
        return (None, None);
    };
    let Some(mine) = pin1_corner(fp) else { return (None, None) };
    let deg = f64::from((mine - corner).rem_euclid(4) * 90);
    match why {
        None => (Some(deg), None),
        Some(w) => (None, Some(format!("often {deg}, but {w}"))),
    }
}

/// Whether it matters which way round a part goes. Only plain two-pin parts are let off.
fn oriented(part: &Part, fp: &Footprint) -> bool {
    if fp.pin_numbers().len() != 2 {
        return true;
    }
    let f = fp.name.to_ascii_uppercase();
    if f.starts_with("CP_") || f.starts_with("D_") || f.starts_with("LED") {
        return true;
    }
    let s = part.symbol.rsplit(':').next().unwrap_or(&part.symbol);
    let plain = matches!(s, "R" | "C" | "L" | "Y" | "SW") || ["R_", "C_", "L_", "SW_", "Crystal", "Fuse", "Polyfuse", "FerriteBead"].iter().any(|p| s.starts_with(p));
    !plain || s.to_ascii_lowercase().contains("polari")
}

/// An angle from 0 up to 360, to a thousandth.
fn turn(deg: f64) -> f64 {
    let a = (deg.rem_euclid(360.0) * 1000.0).round() / 1000.0;
    if a >= 360.0 { 0.0 } else { a + 0.0 }
}

pub fn placement(part: &Part) -> Placement {
    let fp = part.footprint();
    let mut errors = vec![];
    let (pkg, mut hint) = package(&fp);
    let (mut correction, mut basis) = pkg.map_or((0.0, Basis::None), |d| (d, Basis::Package));
    if let Some((k, v)) = field(part, &ROTATION_FIELDS) {
        match number(v) {
            Some(d) => (correction, basis, hint) = (d, Basis::Field, None),
            None => errors.push(format!("{k} \"{v}\" is not a number of degrees, so it was not used")),
        }
    }
    let mut c = pad_centre(&fp);
    if let Some((k, v)) = field(part, &POSITION_FIELDS) {
        match v.split_once(',').and_then(|(x, y)| Some([number(x)?, number(y)?])) {
            Some(d) => c = pcb::add(c, d),
            None => errors.push(format!("{k} \"{v}\" is not \"x,y\" in mm, so it was not used")),
        }
    }
    Placement {
        reference: part.reference.clone(),
        footprint: part.footprint.clone(),
        bottom: part.bottom,
        at: part.xf(c),
        rotation: turn(if part.bottom { -part.rot } else { part.rot } + correction),
        correction: turn(correction),
        basis,
        oriented: oriented(part, &fp),
        hint,
        moved: c[0].hypot(c[1]),
        errors,
    }
}

/// The fitted parts of the active variant, in reference order.
pub fn placements(p: &Pcb) -> Vec<Placement> {
    let p = p.as_variant(&p.variant);
    let mut v: Vec<Placement> = p.parts.iter().filter(|x| !x.dnp).map(placement).collect();
    v.sort_by(|a, b| pcb::natural(&a.reference, &b.reference));
    v
}

/// Pick and place: each part's centre, side and rotation.
pub fn csv(p: &Pcb) -> String {
    let mut s = String::from("Designator,Mid X,Mid Y,Layer,Rotation\n");
    for q in placements(p) {
        // no "-0.0000"
        let mm = |v: f64| (v * 1e4).round() / 1e4 + 0.0;
        let _ = writeln!(s, "{},{:.4}mm,{:.4}mm,{},{}", q.reference, mm(q.at[0]), mm(q.at[1]), if q.bottom { "Bottom" } else { "Top" }, q.rotation);
    }
    s
}

pub const MUST_CHECK: &str = "rCAD can't check these against JLCPCB. Before ordering, look at every part listed here in JLCPCB's placement preview: pin 1 and the polarity marks must sit on the board's.";
const BOTTOM: &str = "JLCPCB publishes no rule for the bottom. The file follows the tools it recommends and what its preview shows, but in two reports its engineers read parts at 90° or 270° the other way: ask it to confirm the parts placement before production.";
const FIX: &str = "If the preview shows a part turned, add those degrees (counter-clockwise) to its correction and put the sum in its field \"JLCPCB Rotation Offset\"; it replaces the built-in correction. \"JLCPCB Position Offset\" (\"x,y\" in mm, along the unturned footprint) moves it.";

/// What to look at in the placement preview.
#[derive(Clone, Debug, Default)]
pub struct Check {
    pub bottom: Vec<String>,
    /// Parts that must not go on turned round.
    pub oriented: Vec<String>,
    /// Oriented parts written as drawn, by footprint and what is known of it.
    pub unknown: Vec<(String, Option<String>, Vec<String>)>,
    /// Corrections used: degrees, from a part's field or the package table.
    pub corrected: Vec<(f64, Basis, Vec<String>)>,
    /// Placed at the middle of their pads, away from the footprint's origin.
    pub moved: Vec<String>,
    pub errors: Vec<String>,
}

/// The check for the active variant, or with `variants` for the parts of every variant.
pub fn check(p: &Pcb, variants: bool) -> Check {
    let mut all = placements(p);
    if variants {
        for v in &p.variants {
            let mut q = p.clone();
            q.variant = v.name.clone();
            for x in placements(&q) {
                if !all.iter().any(|a| a.reference == x.reference) {
                    all.push(x);
                }
            }
        }
        all.sort_by(|a, b| pcb::natural(&a.reference, &b.reference));
    }
    let mut c = Check::default();
    for q in all {
        let r = q.reference.clone();
        if q.bottom {
            c.bottom.push(r.clone());
        }
        if q.oriented {
            c.oriented.push(r.clone());
            if q.basis == Basis::None {
                match c.unknown.iter_mut().find(|u| u.0 == q.footprint) {
                    Some(u) => u.2.push(r.clone()),
                    None => c.unknown.push((q.footprint.clone(), q.hint.clone(), vec![r.clone()])),
                }
            }
        }
        if q.basis != Basis::None {
            match c.corrected.iter_mut().find(|u| u.0 == q.correction && u.1 == q.basis) {
                Some(u) => u.2.push(r.clone()),
                None => c.corrected.push((q.correction, q.basis, vec![r.clone()])),
            }
        }
        if q.moved > 0.05 {
            c.moved.push(r.clone());
        }
        c.errors.extend(q.errors.iter().map(|e| format!("{r}: {e}")));
    }
    c
}

impl Check {
    pub fn is_empty(&self) -> bool {
        self.bottom.is_empty() && self.oriented.is_empty() && self.corrected.is_empty() && self.moved.is_empty() && self.errors.is_empty()
    }
    fn from(b: Basis) -> &'static str {
        if b == Basis::Field { "the part's field" } else { "the package" }
    }
    /// For the agent's result: only what there is.
    pub fn json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("before_ordering".into(), json!(MUST_CHECK));
        if !self.errors.is_empty() {
            m.insert("errors".into(), json!(self.errors));
        }
        if !self.bottom.is_empty() {
            m.insert("bottom".into(), json!({"parts": self.bottom, "note": BOTTOM}));
        }
        if !self.oriented.is_empty() {
            m.insert("polarised".into(), json!(self.oriented));
        }
        if !self.unknown.is_empty() {
            let v: Vec<Value> = self.unknown.iter().map(|(f, h, r)| match h {
                Some(h) => json!({"footprint": f, "parts": r, "correction_hint": h}),
                None => json!({"footprint": f, "parts": r}),
            }).collect();
            m.insert("no_known_correction".into(), json!(v));
        }
        if !self.corrected.is_empty() {
            m.insert("corrected".into(), json!(self.corrected.iter().map(|(d, b, r)| json!({"degrees": d, "from": Self::from(*b), "parts": r})).collect::<Vec<_>>()));
        }
        if !self.moved.is_empty() {
            m.insert("placed_at_pad_centre_not_origin".into(), json!(self.moved));
        }
        m.insert("to_correct".into(), json!(FIX));
        Value::Object(m)
    }
    /// For the window: headings with their text.
    pub fn sections(&self) -> Vec<(String, String)> {
        let mut v = vec![];
        if !self.errors.is_empty() {
            v.push(("Corrections not used".to_string(), self.errors.join("\n")));
        }
        if !self.bottom.is_empty() {
            v.push((format!("Bottom side ({})", self.bottom.len()), format!("{}\n{BOTTOM}", self.bottom.join(", "))));
        }
        if !self.oriented.is_empty() {
            v.push((format!("Which way round matters ({})", self.oriented.len()), self.oriented.join(", ")));
        }
        if !self.unknown.is_empty() {
            let t: Vec<String> = self.unknown.iter().map(|(f, h, r)| format!("{f}: {}{}", r.join(", "), h.as_ref().map(|h| format!(" ({h})")).unwrap_or_default())).collect();
            v.push(("No known correction, written as drawn".into(), t.join("\n")));
        }
        if !self.corrected.is_empty() {
            let t: Vec<String> = self.corrected.iter().map(|(d, b, r)| format!("{d}° from {}: {}", Self::from(*b), r.join(", "))).collect();
            v.push(("Corrected for JLCPCB's drawings".into(), t.join("\n")));
        }
        if !self.moved.is_empty() {
            v.push(("Placed at the middle of the pads, not the footprint's origin".into(), self.moved.join(", ")));
        }
        v.push(("To correct a part".into(), FIX.into()));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcb::{dist, rot_deg};

    /// Where JLCPCB puts a drawing's point, from a line of the placement file: turned counter-
    /// clockwise on the part's side; the bottom, seen from the top, is mirrored left to right.
    fn assembled(p: P, line: &Placement) -> P {
        let q = rot_deg(p, line.rotation);
        pcb::add(if line.bottom { [-q[0], q[1]] } else { q }, line.at)
    }

    /// The middles of a Gerber's filled regions, which the rounded pads are drawn as (mm).
    fn regions(gerber: &str) -> Vec<P> {
        let xy = |l: &str| -> Option<P> {
            let (x, y) = l.strip_prefix('X')?.split_once('Y')?;
            Some([x.parse::<f64>().ok()? / 1e6, y.split('D').next()?.parse::<f64>().ok()? / 1e6])
        };
        gerber.split("G36*").skip(1).map(|r| {
            let pts: Vec<P> = r.split("G37*").next().unwrap().lines().filter_map(xy).collect();
            let (lo, hi) = pcb::bbox(&pts);
            [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
        }).collect()
    }

    fn one(sym: &str, fp: &str, rot: f64, bottom: bool) -> Pcb {
        let mut p = Pcb::new("t");
        p.add_part(sym, Some(fp), None, [0.0, 0.0]).unwrap();
        (p.parts[0].at, p.parts[0].rot, p.parts[0].bottom) = ([20.0, 15.0], rot, bottom);
        p
    }

    /// The pin 1 and pin 2 centres of JLCPCB's drawing at 0°: SOIC-8 has pin 1 bottom left and its
    /// pins 1-4 along the bottom, SOT-223 pin 1 bottom right and its pins 1-3 up the right.
    const SOIC8: [P; 2] = [[-1.905, -2.7], [-0.635, -2.7]];
    const SOT223: [P; 2] = [[3.15, -2.3], [3.15, 0.0]];

    #[test]
    fn placed_parts_land_on_the_gerber_pads() {
        for (sym, fp, jlc) in [("U", "SOIC-8", SOIC8), ("U", "SOT-223", SOT223)] {
            for bottom in [false, true] {
                for rot in [0.0, 90.0, 180.0, 270.0, 30.0] {
                    let p = one(sym, fp, rot, bottom);
                    let line = placement(&p.parts[0]);
                    assert_eq!(line.basis, Basis::Package);
                    let pads = p.pads(&p.netlist());
                    let g = crate::pcb_export::gerbers(&p);
                    let copper = &g.iter().find(|f| f.0.ends_with(if bottom { "-B_Cu.gbl" } else { "-F_Cu.gtl" })).unwrap().1;
                    for (k, at) in jlc.iter().enumerate() {
                        let got = assembled(*at, &line);
                        let pad = pads.iter().find(|w| w.num == (k + 1).to_string()).unwrap();
                        assert!(dist(got, pad.at) < 1e-6, "{fp} pin {} bottom {bottom} at {rot}: {got:?} against {:?}", k + 1, pad.at);
                        assert!(regions(copper).iter().any(|c| dist(got, *c) < 2e-6), "{fp} pin {} is not in the copper Gerber", k + 1);
                    }
                }
            }
        }
    }

    /// Angles that were right in JLCPCB's preview, from two projects' test uploads (the angles
    /// are those of the KiCad or other footprint, with its correction).
    #[test]
    fn bottom_angles_match_jlcpcbs_preview() {
        let at = |rot: f64, c: &str| {
            let mut p = one("LED", "LED_0603", rot, true);
            p.parts[0].fields.push(("jlcrotoffset".into(), c.into()));
            placement(&p.parts[0]).rotation
        };
        // an 0603 LED with no correction, at rCAD's 0/90/180/270
        assert_eq!([0.0, 90.0, 180.0, 270.0].map(|r| at(r, "0")), [0.0, 270.0, 180.0, 90.0]);
        // KiCad's angle K is rCAD's plus 180 on the bottom: SOT-23 at K 0 and 90 (correction 180),
        // SOIC-8 at 0 (270), a diode at 90 (0)
        assert_eq!([(0.0, "180"), (90.0, "180"), (0.0, "270"), (90.0, "0")].map(|(k, c)| at(k - 180.0, c)), [0.0, 270.0, 90.0, 90.0]);
    }

    #[test]
    fn package_corrections_only_where_sources_agree() {
        let c = |sym: &str, fp: &str| {
            let q = placement(&one(sym, fp, 0.0, false).parts[0]);
            (q.correction, q.basis, q.oriented, q.hint.is_some())
        };
        assert_eq!(c("U", "SOIC-14"), (270.0, Basis::Package, true, false));
        assert_eq!(c("U", "TSSOP-20"), (270.0, Basis::Package, true, false));
        assert_eq!(c("U", "SOT-223"), (270.0, Basis::Package, true, false));
        assert_eq!(c("Q_NPN", "SOT-23"), (0.0, Basis::None, true, true));
        assert_eq!(c("U", "SOT-23-5"), (0.0, Basis::None, true, true));
        assert_eq!(c("LED", "LED_0805"), (0.0, Basis::None, true, true));
        assert_eq!(c("J", "PinHeader_1x04"), (0.0, Basis::None, true, false));
        assert_eq!(c("R", "R_0805"), (0.0, Basis::None, false, false));
        assert_eq!(c("CP", "C_1206"), (0.0, Basis::None, true, false));
        assert!(placement(&one("Q_NPN", "SOT-23", 0.0, false).parts[0]).hint.unwrap().starts_with("often 270"));
        // KiCad's own SOIC-8 has the same zero; one imported from elsewhere is left alone
        let mut fp = pcb_lib::footprint("SOIC-8").unwrap();
        fp.name = "SOIC-8_3.9x4.9mm_P1.27mm".into();
        assert_eq!(package(&fp), (None, None));
        fp.source = crate::kicad_libs::CREDIT.into();
        assert_eq!(package(&fp), (Some(270.0), None));
        // KiCad draws SOT-223 a quarter turn from rCAD's
        let mut fp = pcb_lib::footprint("SOT-223").unwrap();
        (fp.name, fp.source) = ("SOT-223-3_TabPin2".into(), crate::kicad_libs::CREDIT.into());
        for p in &mut fp.pads {
            p.at = [p.at[1], -p.at[0]];
            p.size.swap(0, 1);
        }
        assert_eq!(package(&fp), (Some(180.0), None));
    }

    #[test]
    fn fields_correct_a_part_and_stay_out_of_the_bom() {
        let mut p = one("U", "SOIC-8", 90.0, true);
        p.parts[0].fields = vec![("JLCPCB Rotation Offset".into(), "-90.5".into()), ("jlcpcb position offset".into(), "1, 0.5".into()), ("Tolerance".into(), "1%".into())];
        let q = placement(&p.parts[0]);
        assert_eq!((q.rotation, q.basis), (179.5, Basis::Field));
        // the offset is along the unturned footprint: mirrored, then turned with the part
        assert!(dist(q.at, [19.5, 14.0]) < 1e-9, "{:?}", q.at);
        let bom = crate::pcb_export::bom_csv(&p);
        assert!(bom.contains("Tolerance") && !bom.to_lowercase().contains("jlcpcb"), "{bom}");
        // 0 turns the built-in correction off
        p.parts[0].fields[0].1 = "0".into();
        assert_eq!(placement(&p.parts[0]).rotation, 270.0);
        // unreadable: reported, and the built-in correction stands
        p.parts[0].fields[0].1 = "90deg".into();
        p.parts[0].fields[1].1 = "1".into();
        let q = placement(&p.parts[0]);
        assert_eq!((q.rotation, q.basis, q.errors.len()), (180.0, Basis::Package, 2));
        let c = check(&p, false);
        assert_eq!((c.bottom.len(), c.oriented.len(), c.unknown.len(), c.errors.len()), (1, 1, 0, 2));
        assert_eq!(c.json()["corrected"][0]["degrees"], 270.0);
    }

    #[test]
    fn an_origin_on_pin_1_is_placed_by_the_pads() {
        let mut fp = pcb_lib::footprint("PinHeader_1x03").unwrap();
        fp.name = "cpl test header".into();
        for p in &mut fp.pads {
            p.at[1] -= 2.54;
        }
        pcb_lib::register_footprints(&[fp]);
        let mut p = one("J", "PinHeader_1x03", 90.0, true);
        p.parts[0].footprint = "cpl test header".into();
        assert!(csv(&p).contains("J1,22.5400mm,15.0000mm,Bottom,270\n"), "{}", csv(&p));
        assert_eq!(check(&p, false).moved, ["J1"]);
        // parts only another variant fits are checked when the job writes it
        p.parts[0].dnp = true;
        p.variants.push(crate::pcb_sheet::Variant { name: "Full".into(), fitted: vec!["J1".into()], ..Default::default() });
        assert!(check(&p, false).is_empty());
        assert_eq!(check(&p, true).bottom, ["J1"]);
    }
}
