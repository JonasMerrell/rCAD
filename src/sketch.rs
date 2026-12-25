//! 2D sketch data model and geometric constraint solver.
//!
//! Points carry two parameters each and circles carry their radius; arcs are
//! defined by centre, start and end points (counter-clockwise) with an implicit
//! equal-radius condition. Constraints and dimensions are residual functions,
//! solved with a damped minimum-norm Gauss-Newton step so unconstrained
//! geometry moves as little as possible (and the dragged point is held).

use std::collections::{HashMap, HashSet};

use glam::DVec2;
use serde::{Deserialize, Serialize};

use crate::expr::{self, Env, Kind};

pub type Id = u32;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Point {
    pub id: Id,
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn v(&self) -> DVec2 {
        DVec2::new(self.x, self.y)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Geom {
    Line {
        a: Id,
        b: Id,
    },
    Circle {
        c: Id,
        r: f64,
    },
    /// Counter-clockwise from `a` to `b` around `c`.
    Arc {
        c: Id,
        a: Id,
        b: Id,
    },
    /// Full ellipse: centre, end of the major axis, minor radius.
    Ellipse {
        c: Id,
        a: Id,
        rmin: f64,
    },
    /// Part of an ellipse from parameter `t0` to `t1` (radians, counter-clockwise).
    EllipticalArc {
        c: Id,
        a: Id,
        rmin: f64,
        t0: f64,
        t1: f64,
    },
    /// Smooth curve through the points.
    Spline {
        pts: Vec<Id>,
        #[serde(default)]
        closed: bool,
    },
    /// Fixed outline (e.g. from text); not driven by the solver.
    Poly {
        pts: Vec<[f64; 2]>,
        closed: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Curve {
    pub id: Id,
    #[serde(flatten)]
    pub geom: Geom,
    #[serde(default)]
    pub construction: bool,
    /// One of the sketch's own axes through the origin (0 = horizontal, 1 = vertical): a fixed
    /// construction line made the first time the axis is picked, so points can be put on it,
    /// dimensioned from it and mirrored across it like any other line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<u8>,
}

/// A driving dimension: the value is an expression in document units.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Dim {
    pub expr: String,
    /// Label offset from the dimension's anchor, in sketch units.
    #[serde(default)]
    pub offset: [f64; 2],
    /// A reference (driven) dimension: it shows the measured size in parentheses and drives nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub driven: bool,
}

impl Dim {
    pub fn new(expr: impl Into<String>, offset: [f64; 2]) -> Dim {
        Dim { expr: expr.into(), offset, driven: false }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Constraint {
    PointOnLine {
        p: Id,
        l: Id,
    },
    PointOnCircle {
        p: Id,
        c: Id,
    },
    Horizontal {
        l: Id,
    },
    Vertical {
        l: Id,
    },
    HorizontalPts {
        a: Id,
        b: Id,
    },
    VerticalPts {
        a: Id,
        b: Id,
    },
    Parallel {
        a: Id,
        b: Id,
    },
    Perpendicular {
        a: Id,
        b: Id,
    },
    /// Line–circle or circle–circle tangency; `inner` for internal circle tangency.
    Tangent {
        a: Id,
        b: Id,
        #[serde(default)]
        inner: bool,
    },
    Equal {
        a: Id,
        b: Id,
    },
    Midpoint {
        p: Id,
        l: Id,
    },
    Fix {
        p: Id,
        x: f64,
        y: f64,
    },
    /// Points `a` and `b` mirror each other across line `l`.
    Symmetric {
        a: Id,
        b: Id,
        l: Id,
    },
    /// Point-to-point distance.
    Distance {
        a: Id,
        b: Id,
        dim: Dim,
    },
    /// Horizontal (`axis` 0) or vertical (1) distance between two points.
    AxisDistance {
        a: Id,
        b: Id,
        axis: u8,
        dim: Dim,
    },
    PointLineDistance {
        p: Id,
        l: Id,
        dim: Dim,
    },
    Length {
        l: Id,
        dim: Dim,
    },
    Radius {
        c: Id,
        dim: Dim,
    },
    Diameter {
        c: Id,
        dim: Dim,
    },
    /// Gap between two concentric circles or arcs: the radius of `b` less the radius of `a`.
    RadialDistance {
        a: Id,
        b: Id,
        dim: Dim,
    },
    /// Angle from line `a` to line `b` in degrees.
    Angle {
        a: Id,
        b: Id,
        dim: Dim,
    },
    /// Point `p` is as far from line `l` as point `q` is from line `m` (keeps an offset chain even).
    EqualDistance {
        p: Id,
        l: Id,
        q: Id,
        m: Id,
    },
    /// Curve `b` is a pattern copy of curve `a`: each point of `b` is the matching point of `a`
    /// turned `angle` degrees about point `center` (the origin when there is none), or moved by
    /// (`dx`, `dy`) for a linear pattern, with the same radii. Resizing or moving the original
    /// moves every copy with it.
    Pattern {
        a: Id,
        b: Id,
        #[serde(default)]
        center: Option<Id>,
        #[serde(default)]
        angle: f64,
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
        #[serde(default)]
        circular: bool,
    },
}

impl Constraint {
    pub fn dim(&self) -> Option<&Dim> {
        use Constraint::*;
        match self {
            Distance { dim, .. }
            | AxisDistance { dim, .. }
            | PointLineDistance { dim, .. }
            | Length { dim, .. }
            | Radius { dim, .. }
            | Diameter { dim, .. }
            | RadialDistance { dim, .. }
            | Angle { dim, .. } => Some(dim),
            _ => None,
        }
    }

    pub fn dim_mut(&mut self) -> Option<&mut Dim> {
        use Constraint::*;
        match self {
            Distance { dim, .. }
            | AxisDistance { dim, .. }
            | PointLineDistance { dim, .. }
            | Length { dim, .. }
            | Radius { dim, .. }
            | Diameter { dim, .. }
            | RadialDistance { dim, .. }
            | Angle { dim, .. } => Some(dim),
            _ => None,
        }
    }

    pub fn is_angle(&self) -> bool {
        matches!(self, Constraint::Angle { .. })
    }

    /// Ids this constraint refers to (points or curves).
    pub fn refs(&self) -> Vec<Id> {
        use Constraint::*;
        match *self {
            PointOnLine { p, l } | Midpoint { p, l } | PointLineDistance { p, l, .. } => vec![p, l],
            PointOnCircle { p, c } => vec![p, c],
            Horizontal { l } | Vertical { l } | Length { l, .. } => vec![l],
            Radius { c, .. } | Diameter { c, .. } => vec![c],
            Fix { p, .. } => vec![p],
            Symmetric { a, b, l } => vec![a, b, l],
            EqualDistance { p, l, q, m } => vec![p, l, q, m],
            // the copy first, so its glyph sits on the copy
            Pattern { a, b, center, .. } => [b, a].into_iter().chain(center).collect(),
            HorizontalPts { a, b }
            | VerticalPts { a, b }
            | Parallel { a, b }
            | Perpendicular { a, b }
            | Tangent { a, b, .. }
            | Equal { a, b }
            | Distance { a, b, .. }
            | AxisDistance { a, b, .. }
            | RadialDistance { a, b, .. }
            | Angle { a, b, .. } => vec![a, b],
        }
    }

    pub fn icon(&self) -> &'static str {
        use Constraint::*;
        match self {
            PointOnLine { .. } | PointOnCircle { .. } => "coincident",
            Horizontal { .. } | HorizontalPts { .. } => "horizontal",
            Vertical { .. } | VerticalPts { .. } => "vertical",
            Parallel { .. } => "parallel",
            Perpendicular { .. } => "perpendicular",
            Tangent { .. } => "tangent",
            Equal { .. } | EqualDistance { .. } => "equal",
            Midpoint { .. } => "midpoint",
            Fix { .. } => "fix",
            Symmetric { .. } => "mirrorSketch",
            Pattern { circular: true, .. } => "circularPattern",
            Pattern { .. } => "linearPattern",
            _ => "dimension",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    pub origin: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
    pub normal: [f64; 3],
}

impl Frame {
    pub fn to_world(&self, p: DVec2) -> glam::DVec3 {
        glam::DVec3::from(self.origin) + glam::DVec3::from(self.x) * p.x + glam::DVec3::from(self.y) * p.y
    }
    pub fn to_local(&self, w: glam::DVec3) -> DVec2 {
        let d = w - glam::DVec3::from(self.origin);
        DVec2::new(d.dot(self.x.into()), d.dot(self.y.into()))
    }
    pub fn normal(&self) -> glam::DVec3 {
        self.normal.into()
    }
    pub const TOP: Frame = Frame { origin: [0.0; 3], x: [1.0, 0.0, 0.0], y: [0.0, 1.0, 0.0], normal: [0.0, 0.0, 1.0] };
    pub const FRONT: Frame = Frame { origin: [0.0; 3], x: [1.0, 0.0, 0.0], y: [0.0, 0.0, 1.0], normal: [0.0, -1.0, 0.0] };
    pub const RIGHT: Frame = Frame { origin: [0.0; 3], x: [0.0, 1.0, 0.0], y: [0.0, 0.0, 1.0], normal: [1.0, 0.0, 0.0] };

    /// Intersect a world ray with this plane; returns local coordinates.
    pub fn ray_hit(&self, o: glam::DVec3, d: glam::DVec3) -> Option<DVec2> {
        let n = self.normal();
        let den = d.dot(n);
        if den.abs() < 1e-9 {
            return None;
        }
        let t = (glam::DVec3::from(self.origin) - o).dot(n) / den;
        Some(self.to_local(o + d * t))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Sketch {
    pub points: Vec<Point>,
    pub curves: Vec<Curve>,
    pub constraints: Vec<Constraint>,
    pub next_id: Id,
    /// Text items: their outlines are curves regenerated from the text.
    #[serde(default)]
    pub texts: Vec<TextItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextItem {
    /// Baseline start point (a sketch point, so it can be dragged and constrained).
    pub anchor: Id,
    pub text: String,
    pub height: f64,
    /// Outline curves generated for it.
    pub curves: Vec<Id>,
}

#[derive(Clone, Debug, Default)]
pub struct SolveStatus {
    pub ok: bool,
    /// Remaining degrees of freedom (0 = fully defined).
    pub dof: usize,
    /// Points whose position is fully determined.
    pub fixed_points: HashSet<Id>,
    /// Curves whose parameters are all determined.
    pub fixed_curves: HashSet<Id>,
    pub error: Option<String>,
    /// Constraint indices whose dimension expression failed.
    pub bad_dims: Vec<usize>,
    /// Indices of other constraints the solver can't apply (e.g. tangent to a spline): they hold nothing.
    pub unsupported: Vec<usize>,
}

/// `v` as the decimal it was before something stored it as f32: -9.800000190734863 is -9.8 after
/// a trip through f32, and comes back as -9.8. None when `v` isn't such a value: it must be
/// exactly an f32 whose shortest form is a short decimal (7 significant digits at most) that
/// isn't `v` itself, so values typed or computed in f64 (0.1, 12.25, 1/3) are never touched.
pub fn unround_f32(v: f64) -> Option<f64> {
    if !v.is_finite() || v == 0.0 || (v as f32) as f64 != v {
        return None;
    }
    let short = format!("{}", v as f32);
    let d: f64 = short.parse().ok()?;
    let digits = short.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
    let sig = digits.trim_start_matches('0').trim_end_matches('0').len();
    (d != v && sig <= 7).then_some(d)
}

impl Sketch {
    /// Put back fixed positions that went through f32 on the way in (snapping to a model corner
    /// took the corner from the mesh, in f32, up to version 0.18): -9.800000190734863 for -9.8
    /// leaves the sketch 2e-7 mm off the model, a step the kernel keeps, and fillets across it
    /// fail. Returns how many coordinates changed.
    pub fn restore_f32_fixes(&mut self) -> usize {
        let mut n = 0;
        let mut moved = vec![];
        for c in &mut self.constraints {
            if let Constraint::Fix { p, x, y } = c {
                let before = n;
                for v in [&mut *x, &mut *y] {
                    if let Some(d) = unround_f32(*v) {
                        *v = d;
                        n += 1;
                    }
                }
                if n > before {
                    moved.push((*p, *x, *y));
                }
            }
        }
        // the solver counts 2e-7 as solved and would leave the points where they are
        for (id, x, y) in moved {
            if let Some(q) = self.points.iter_mut().find(|q| q.id == id) {
                if (q.x - x).abs() < 1e-5 && (q.y - y).abs() < 1e-5 {
                    q.x = x;
                    q.y = y;
                }
            }
        }
        n
    }

    /// Regenerate text outlines at their anchors (after edits or solving).
    pub fn refresh_texts(&mut self) {
        for i in 0..self.texts.len() {
            let t = self.texts[i].clone();
            let Some(at) = self.point(t.anchor).map(|p| p.v()) else { continue };
            let construction = t.curves.first().and_then(|c| self.curve(*c)).map(|c| c.construction).unwrap_or(false);
            let old: HashSet<Id> = t.curves.iter().copied().collect();
            self.curves.retain(|c| !old.contains(&c.id));
            let mut ids = vec![];
            for contour in crate::text::outlines(&t.text, at, t.height) {
                ids.push(self.add_curve(Geom::Poly { pts: contour.iter().map(|p| (*p).into()).collect(), closed: true }, construction));
            }
            self.texts[i].curves = ids;
        }
        // texts whose anchor was deleted go too
        let points: HashSet<Id> = self.points.iter().map(|p| p.id).collect();
        let gone: HashSet<Id> = self.texts.iter().filter(|t| !points.contains(&t.anchor)).flat_map(|t| t.curves.clone()).collect();
        self.curves.retain(|c| !gone.contains(&c.id));
        self.texts.retain(|t| points.contains(&t.anchor));
    }

    /// The text item an outline curve belongs to.
    pub fn text_of(&self, curve: Id) -> Option<usize> {
        self.texts.iter().position(|t| t.curves.contains(&curve))
    }

    pub fn new_id(&mut self) -> Id {
        self.next_id += 1;
        self.next_id
    }

    pub fn add_point(&mut self, p: DVec2) -> Id {
        let id = self.new_id();
        self.points.push(Point { id, x: p.x, y: p.y });
        id
    }

    pub fn add_curve(&mut self, geom: Geom, construction: bool) -> Id {
        let id = self.new_id();
        self.curves.push(Curve { id, geom, construction, axis: None });
        id
    }

    /// The sketch axis line (0 = horizontal, 1 = vertical), made on first use: a construction
    /// line from the origin, both ends fixed.
    pub fn axis_line(&mut self, axis: u8) -> Id {
        if let Some(c) = self.curves.iter().find(|c| c.axis == Some(axis)) {
            return c.id;
        }
        let dir = if axis == 0 { DVec2::X } else { DVec2::Y };
        let a = self.add_point(DVec2::ZERO);
        let b = self.add_point(dir);
        self.constraints.push(Constraint::Fix { p: a, x: 0.0, y: 0.0 });
        self.constraints.push(Constraint::Fix { p: b, x: dir.x, y: dir.y });
        let id = self.add_curve(Geom::Line { a, b }, true);
        if let Some(c) = self.curves.iter_mut().find(|c| c.id == id) {
            c.axis = Some(axis);
        }
        id
    }

    /// The end points of the sketch axis lines (hidden: the axes are drawn and picked whole).
    pub fn axis_points(&self) -> HashSet<Id> {
        self.curves.iter().filter(|c| c.axis.is_some()).flat_map(|c| Self::curve_points(&c.geom)).collect()
    }

    /// A copy of the sketch with `curves` and loose `points` mirrored across line `axis`. Each
    /// copied point is held symmetric to its original and round curves keep the same size, so the
    /// copy follows edits to the original. Points on the axis are shared, not copied. Returns the
    /// new sketch and the ids of the new curves, or an error when there is nothing to mirror.
    pub fn mirror_items(&self, curves: &[Id], points: &[Id], axis: Id) -> Result<(Sketch, Vec<Id>), &'static str> {
        let Some(Geom::Line { a, b }) = self.curve(axis).map(|c| c.geom.clone()) else { return Err("The mirror line must be a line") };
        let (pa, pb) = (self.pv(a), self.pv(b));
        if (pb - pa).length() < 1e-12 {
            return Err("The mirror line has no length");
        }
        let d = (pb - pa).normalize();
        let refl = |p: DVec2| {
            let v = p - pa;
            pa + d * (2.0 * v.dot(d)) - v
        };
        // within a hair of the axis, scaled to the drawing (a copy there would sit on its original)
        let tol = 1e-7 * self.points.iter().map(|p| p.v().length()).fold(1.0, f64::max);
        let on_axis = |p: DVec2| ((p - pa) - d * (p - pa).dot(d)).length() < tol;
        let mut out = self.clone();
        let mut equal: Vec<(Id, Id)> = vec![];
        let mut map: HashMap<Id, Id> = HashMap::new();
        let mut new_point = |out: &mut Sketch, id: Id| -> Id {
            *map.entry(id).or_insert_with(|| {
                let p = self.pv(id);
                if on_axis(p) { id } else { out.add_point(refl(p)) }
            })
        };
        let mut made = vec![];
        for &id in curves {
            if id == axis {
                continue;
            }
            let Some(c) = self.curve(id) else { continue };
            if c.axis.is_some() {
                continue;
            }
            let g = match c.geom {
                Geom::Line { a, b } => Geom::Line { a: new_point(&mut out, a), b: new_point(&mut out, b) },
                Geom::Circle { c, r } => Geom::Circle { c: new_point(&mut out, c), r },
                // mirroring reverses orientation
                Geom::Arc { c, a, b } => Geom::Arc { c: new_point(&mut out, c), a: new_point(&mut out, b), b: new_point(&mut out, a) },
                Geom::Ellipse { c, a, rmin } => Geom::Ellipse { c: new_point(&mut out, c), a: new_point(&mut out, a), rmin },
                // a reflection runs the parameter backwards
                Geom::EllipticalArc { c, a, rmin, t0, t1 } => Geom::EllipticalArc { c: new_point(&mut out, c), a: new_point(&mut out, a), rmin, t0: -t1, t1: -t0 },
                Geom::Spline { ref pts, closed } => Geom::Spline { pts: pts.iter().map(|p| new_point(&mut out, *p)).collect(), closed },
                Geom::Poly { ref pts, closed } => Geom::Poly { pts: pts.iter().rev().map(|p| refl(DVec2::from(*p)).into()).collect(), closed },
            };
            // an arc's radius already follows from its mirrored centre and ends
            let circle = matches!(c.geom, Geom::Circle { .. });
            let nid = out.add_curve(g, c.construction);
            if circle {
                equal.push((id, nid));
            }
            made.push(nid);
        }
        for &p in points {
            if self.point(p).is_some() {
                new_point(&mut out, p);
            }
        }
        if made.is_empty() && map.values().zip(map.keys()).all(|(v, k)| v == k) {
            return Err("Nothing to mirror: select curves or points that are not on the mirror line");
        }
        // keep the copy linked: each point mirrors its original across the axis
        let mut pairs: Vec<(Id, Id)> = map.into_iter().filter(|(o, c)| o != c).collect();
        pairs.sort();
        for (orig, copy) in pairs {
            out.constraints.push(Constraint::Symmetric { a: orig, b: copy, l: axis });
        }
        for (a, b) in equal {
            out.constraints.push(Constraint::Equal { a, b });
        }
        Ok((out, made))
    }

    pub fn point(&self, id: Id) -> Option<&Point> {
        self.points.iter().find(|p| p.id == id)
    }

    pub fn point_mut(&mut self, id: Id) -> Option<&mut Point> {
        self.points.iter_mut().find(|p| p.id == id)
    }

    pub fn pv(&self, id: Id) -> DVec2 {
        self.point(id).map(|p| p.v()).unwrap_or(DVec2::ZERO)
    }

    pub fn curve(&self, id: Id) -> Option<&Curve> {
        self.curves.iter().find(|c| c.id == id)
    }

    pub fn is_point(&self, id: Id) -> bool {
        self.point(id).is_some()
    }

    /// Points that are referenced by curves (endpoints and centres).
    pub fn curve_points(c: &Geom) -> Vec<Id> {
        match *c {
            Geom::Line { a, b } => vec![a, b],
            Geom::Circle { c, .. } => vec![c],
            Geom::Arc { c, a, b } => vec![c, a, b],
            Geom::Ellipse { c, a, .. } | Geom::EllipticalArc { c, a, .. } => vec![c, a],
            Geom::Spline { ref pts, .. } => pts.clone(),
            Geom::Poly { .. } => vec![],
        }
    }

    /// Replace every reference to point `from` by `to` and remove `from`.
    pub fn merge_point(&mut self, from: Id, to: Id) {
        if from == to {
            return;
        }
        let sub = |x: &mut Id| {
            if *x == from {
                *x = to
            }
        };
        for c in &mut self.curves {
            match &mut c.geom {
                Geom::Line { a, b } => {
                    sub(a);
                    sub(b)
                }
                Geom::Circle { c, .. } => sub(c),
                Geom::Arc { c, a, b } => {
                    sub(c);
                    sub(a);
                    sub(b)
                }
                Geom::Ellipse { c, a, .. } | Geom::EllipticalArc { c, a, .. } => {
                    sub(c);
                    sub(a)
                }
                Geom::Spline { pts, .. } => pts.iter_mut().for_each(sub),
                Geom::Poly { .. } => {}
            }
        }
        for k in &mut self.constraints {
            use Constraint::*;
            match k {
                PointOnLine { p, .. } | PointOnCircle { p, .. } | Midpoint { p, .. } | PointLineDistance { p, .. } | Fix { p, .. } => sub(p),
                HorizontalPts { a, b } | VerticalPts { a, b } | Distance { a, b, .. } | AxisDistance { a, b, .. } | Symmetric { a, b, .. } => {
                    sub(a);
                    sub(b)
                }
                EqualDistance { p, q, .. } => {
                    sub(p);
                    sub(q)
                }
                Pattern { center: Some(c), .. } => sub(c),
                _ => {}
            }
        }
        for t in &mut self.texts {
            sub(&mut t.anchor);
        }
        self.points.retain(|p| p.id != from);
        // Drop constraints that became degenerate (e.g. distance between a point and itself).
        self.constraints.retain(|k| match k {
            Constraint::HorizontalPts { a, b } | Constraint::VerticalPts { a, b } | Constraint::Distance { a, b, .. } | Constraint::AxisDistance { a, b, .. } => a != b,
            _ => true,
        });
        self.dedupe_points_on_curves();
    }

    fn dedupe_points_on_curves(&mut self) {
        // A point-on-curve constraint whose point is already an endpoint of the curve is redundant.
        let curves = self.curves.clone();
        self.constraints.retain(|k| match *k {
            Constraint::PointOnLine { p, l } | Constraint::PointOnCircle { p, c: l } => {
                curves.iter().find(|c| c.id == l).map(|c| !Self::curve_points(&c.geom).contains(&p)).unwrap_or(false)
            }
            // the midpoint of a line at one of its own ends would collapse the line
            Constraint::Midpoint { p, l } => curves.iter().find(|c| c.id == l).map(|c| !Self::curve_points(&c.geom).contains(&p)).unwrap_or(true),
            _ => true,
        });
    }

    /// Drop the pattern links of curve `id` (as original or copy): a curve reshaped on its own
    /// (trimmed, filleted, extended) is no longer the same shape as the rest of its pattern.
    pub fn unlink_pattern(&mut self, id: Id) {
        self.constraints.retain(|k| !matches!(*k, Constraint::Pattern { a, b, .. } if a == id || b == id));
    }

    /// Drop what holds the length of line `id` (its length, midpoint and equal-length constraints): it
    /// was cut or made longer, and they would pull it, or the lines it was equal to, back. Those
    /// lines stay equal to each other.
    pub fn free_length(&mut self, id: Id) {
        if !matches!(self.curve(id).map(|c| &c.geom), Some(Geom::Line { .. })) {
            return;
        }
        let mut peers: Vec<Id> = vec![];
        self.constraints.retain(|k| match *k {
            Constraint::Length { l, .. } | Constraint::Midpoint { l, .. } => l != id,
            Constraint::Equal { a, b } if a == id || b == id => {
                peers.push(if a == id { b } else { a });
                false
            }
            _ => true,
        });
        for w in peers.windows(2) {
            self.constraints.push(Constraint::Equal { a: w[0], b: w[1] });
        }
    }

    /// Corners on line `l` that a sketch fillet cut off and kept for the length dimensions of its sides.
    pub fn corners_on(&self, l: Id) -> Vec<Id> {
        self.constraints
            .iter()
            .filter_map(|k| match *k {
                Constraint::PointOnLine { p, l: on } if on == l && self.is_cut_corner(p) => Some(p),
                _ => None,
            })
            .collect()
    }

    /// Whether `p` is the corner two lines had before an arc rounded it: a point of no curve, on two lines
    /// that the same arc touches.
    pub fn is_cut_corner(&self, p: Id) -> bool {
        self.rounding_of(p).is_some()
    }

    /// The arc that rounds the cut-off corner `p`, if it is one.
    fn rounding_of(&self, p: Id) -> Option<Id> {
        let lines: Vec<Id> = self.constraints.iter().filter_map(|k| if let Constraint::PointOnLine { p: q, l } = *k { (q == p).then_some(l) } else { None }).collect();
        let touching = |l: Id| {
            self.constraints.iter().filter_map(move |k| match *k {
                Constraint::Tangent { a, b, .. } if a == l => Some(b),
                Constraint::Tangent { a, b, .. } if b == l => Some(a),
                _ => None,
            })
        };
        if lines.len() != 2 || self.curves.iter().any(|c| Self::curve_points(&c.geom).contains(&p)) {
            return None;
        }
        touching(lines[0]).find(|a| touching(lines[1]).any(|b| b == *a) && matches!(self.curve(*a).map(|c| &c.geom), Some(Geom::Arc { .. })))
    }

    /// Delete the given points/curves/constraints (by id / index) and anything depending on them.
    pub fn delete(&mut self, ids: &HashSet<Id>, constraint_idx: &HashSet<usize>) {
        let mut dead: HashSet<Id> = ids.clone();
        // a text's outlines are regenerated from it: deleting one deletes the text (anchor and all outlines)
        for t in &self.texts {
            if ids.contains(&t.anchor) || t.curves.iter().any(|c| ids.contains(c)) {
                dead.insert(t.anchor);
                dead.extend(t.curves.iter().copied());
            }
        }
        for c in &self.curves {
            if Self::curve_points(&c.geom).iter().any(|p| dead.contains(p)) {
                dead.insert(c.id);
            }
        }
        // endpoints/centres of deleted curves go too, unless another curve still uses them
        let corners: Vec<Id> = self.points.iter().map(|p| p.id).filter(|p| self.is_cut_corner(*p)).collect();
        let freed: HashSet<Id> = self.curves.iter().filter(|c| dead.contains(&c.id)).flat_map(|c| Self::curve_points(&c.geom)).collect();
        self.curves.retain(|c| !dead.contains(&c.id));
        let used: HashSet<Id> = self.curves.iter().flat_map(|c| Self::curve_points(&c.geom)).collect();
        self.points.retain(|p| !dead.contains(&p.id) && (used.contains(&p.id) || !freed.contains(&p.id)));
        let alive: HashSet<Id> = self.points.iter().map(|p| p.id).chain(self.curves.iter().map(|c| c.id)).collect();
        let mut i = 0;
        self.constraints.retain(|k| {
            let keep = !constraint_idx.contains(&i) && k.refs().iter().all(|r| alive.contains(r));
            i += 1;
            keep
        });
        // a rounded corner that lost both its sides goes too, and one that lost a side and gives no size
        let stray: HashSet<Id> = corners
            .into_iter()
            .filter(|p| {
                let on: Vec<&Constraint> = self.constraints.iter().filter(|k| k.refs().contains(p)).collect();
                let sides = on.iter().filter(|k| matches!(k, Constraint::PointOnLine { .. })).count();
                sides == 0 || (sides == 1 && on.len() == 1)
            })
            .collect();
        self.points.retain(|p| !stray.contains(&p.id));
        self.constraints.retain(|k| !k.refs().iter().any(|r| stray.contains(r)));
        let points: HashSet<Id> = self.points.iter().map(|p| p.id).collect();
        self.texts.retain(|t| points.contains(&t.anchor));
    }

    // ---------------------------------------------------------------- solver

    /// Solve all constraints, keeping the points in `hold` (e.g. the dragged one) as still as possible.
    pub fn solve(&mut self, env: &Env, hold: &[Id]) -> SolveStatus {
        self.solve_keeping_rounds(env, hold);
        self.solve_without(env, hold, &[])
    }

    /// Where a side is dimensioned to its cut-off corner, a new length would move the corner and leave the
    /// rounding's free ends behind: the nearest solution, but with a far bigger radius. So first try with
    /// the radius of each rounding as it is, unless something else sets it or it is being dragged. (Those
    /// at the sketch's other corners too: the sides they join move as well.) Does nothing in a sketch with
    /// no such corner, or when it can't be done.
    fn solve_keeping_rounds(&mut self, env: &Env, hold: &[Id]) {
        if !self.constraints.iter().any(|k| matches!(*k, Constraint::PointOnLine { p, .. } if self.is_cut_corner(p))) {
            return;
        }
        // arcs that touch two lines which aren't parallel (as a slot's are)
        let mut touched: HashMap<Id, Vec<DVec2>> = HashMap::new();
        for k in &self.constraints {
            let Constraint::Tangent { a, b, .. } = *k else { continue };
            for (l, arc) in [(a, b), (b, a)] {
                if let (Some(Geom::Line { a: p, b: q }), Some(Geom::Arc { .. })) = (self.curve(l).map(|c| &c.geom), self.curve(arc).map(|c| &c.geom)) {
                    touched.entry(arc).or_default().push((self.pv(*q) - self.pv(*p)).normalize_or_zero());
                }
            }
        }
        let mut arcs: Vec<Id> = touched.into_iter().filter(|(_, d)| d.len() == 2 && d[0].perp_dot(d[1]).abs() > 1e-3).map(|x| x.0).collect();
        arcs.sort_unstable();
        arcs.retain(|a| {
            let set = self.constraints.iter().any(|k| !matches!(k, Constraint::Tangent { .. }) && k.refs().contains(a) && !k.dim().is_some_and(|d| d.driven));
            let ends = self.curve(*a).map(|c| Self::curve_points(&c.geom)).unwrap_or_default();
            !set && !ends.iter().any(|p| hold.contains(p))
        });
        if arcs.is_empty() {
            return;
        }
        let mut with = self.clone();
        for c in arcs {
            let as_is = Constraint::Radius { c, dim: Dim::new("", [0.0; 2]) };
            let Some(r) = self.measure(&as_is).filter(|r| *r > 0.0) else { continue };
            with.constraints.push(Constraint::Radius { c, dim: Dim::new(format!("{r} mm"), [0.0; 2]) });
        }
        if with.solve_without(env, hold, &[]).ok {
            self.points = with.points;
            self.curves = with.curves;
        }
    }

    /// Solve with the constraints at the indices in `skip` left out.
    fn solve_without(&mut self, env: &Env, hold: &[Id], skip: &[usize]) -> SolveStatus {
        let sys = System::build(self, env, skip, Some(hold.is_empty()));
        let mut st = SolveStatus { bad_dims: sys.bad_dims.clone(), unsupported: sys.unsupported.clone(), ..Default::default() };
        let mut x = sys.x0.clone();
        let mut w = vec![1.0; x.len()];
        for h in hold {
            if let Some(&i) = sys.pidx.get(h) {
                w[i] = 1e4;
                w[i + 1] = 1e4;
            }
            // a held circle keeps its radius too
            if let Some(&i) = sys.ridx.get(h) {
                w[i] = 1e4;
            }
        }
        // geometry that no constraint joins is solved apart: a drawing of a thousand arcs is a
        // thousand small systems, not one that takes minutes
        let mut ok = true;
        let mut determined = vec![false; x.len()];
        let mut either_side: Option<Vec<Part>> = None;
        let parts = sys.parts();
        st.dof = x.len() - parts.iter().map(|p| p.at.len()).sum::<usize>();
        for (k, part) in parts.into_iter().enumerate() {
            let pw: Vec<f64> = part.at.iter().map(|&i| w[i]).collect();
            let mut part = part;
            let (mut px, mut done) = part.sys.solve_from_here(&pw);
            if !done {
                // no solution with everything on the side it is on now: let it cross over
                let other = &mut either_side.get_or_insert_with(|| System::build(self, env, skip, None).parts())[k];
                let (ox, odone) = other.sys.newton(other.sys.x0.clone(), &pw);
                if odone {
                    (px, done) = (ox, true);
                }
            }
            ok &= done;
            // DOF analysis at the solution
            let j = part.sys.jacobian(&px);
            let (rank, null) = null_space(&j, px.len());
            st.dof += px.len() - rank;
            for (l, &i) in part.at.iter().enumerate() {
                determined[i] = null.iter().all(|v| v[l].abs() < 1e-7);
                x[i] = px[l];
            }
        }
        for (&id, &i) in &sys.pidx {
            if determined[i] && determined[i + 1] {
                st.fixed_points.insert(id);
            }
        }
        for c in &self.curves {
            let pts_ok = Self::curve_points(&c.geom).iter().all(|p| st.fixed_points.contains(p));
            let r_ok = sys.ridx.get(&c.id).map(|&i| determined[i]).unwrap_or(true);
            if pts_ok && r_ok {
                st.fixed_curves.insert(c.id);
            }
        }
        if ok {
            sys.write_back(self, &x);
        } else {
            st.error = Some("Sketch constraints conflict".into());
        }
        st.ok = ok;
        st
    }
}

impl Sketch {
    /// Why the sketch as it stands isn't what its dimensions and constraints say, if it can't be:
    /// a size that can't be worked out or can't be met. None for one that is met, or would solve.
    pub fn trouble(&self, env: &Env) -> Option<String> {
        let sys = System::build(self, env, &[], Some(true));
        let named = |d: &Dim, kind: Kind| match expr::eval(&d.expr, kind, env) {
            Ok(v) => {
                let size = if kind == Kind::Angle { format!("{}°", expr::trim(v, 3)) } else { env.units.fmt_with(v) };
                if d.expr.trim().parse::<f64>().is_ok() { format!("the {size} dimension") } else { format!("the dimension {} ({size})", d.expr.trim()) }
            }
            Err(_) => format!("the dimension {}", d.expr.trim()),
        };
        let kind = |k: &Constraint| if k.is_angle() { Kind::Angle } else { Kind::Length };
        if let Some((k, d)) = sys.bad_dims.first().and_then(|&i| self.constraints.get(i)).and_then(|k| Some((k, k.dim()?))) {
            let name = named(d, kind(k));
            return Some(match expr::eval(&d.expr, kind(k), env) {
                Err(e) => format!("{name} can't be worked out: {e}. The sketch keeps its last shape"),
                Ok(v) if v <= 0.0 => format!("{name} has to be more than 0. The sketch keeps its last shape"),
                Ok(_) => format!("{name} has lost the geometry it measured"),
            });
        }
        if norm2(&sys.residuals(&sys.x0)) < 1e-8 || self.clone().solve(env, &[]).ok {
            return None;
        }
        // the size that is furthest from what the kept shape measures
        let off = |k: &Constraint| -> Option<(f64, String)> {
            let d = k.dim().filter(|d| !d.driven)?;
            let is = self.measure(k)?;
            let want = expr::eval(&d.expr, kind(k), env).ok()?;
            let by = if k.is_angle() { (want - is).to_radians().sin().abs() * 90.0 } else { (want.abs() - is.abs()).abs().max(if want < 0.0 { -want } else { 0.0 }) };
            let now = if k.is_angle() { format!("{}°", expr::trim(is, 3)) } else { env.units.fmt_with(is) };
            (by > 1e-4).then(|| (by, format!("{} can't be met: the sketch keeps its last shape, where it is {now}", named(d, kind(k)))))
        };
        let worst = self.constraints.iter().filter_map(off).max_by(|a, b| a.0.total_cmp(&b.0));
        Some(worst.map_or_else(|| "its constraints conflict: the sketch keeps its last shape".into(), |w| w.1))
    }

    /// The constraints that, each taken out on its own, let the sketch solve again: what
    /// stops a sketch that doesn't solve. Constraint `keep` (the one just changed) stays in.
    pub fn conflicts(&self, env: &Env, keep: usize) -> Vec<usize> {
        if self.constraints.len() > 400 {
            return vec![];
        }
        (0..self.constraints.len())
            .filter(|&i| i != keep && !self.constraints[i].dim().map(|d| d.driven).unwrap_or(false))
            .filter(|&i| self.clone().solve_without(env, &[], &[i]).ok)
            .collect()
    }

    /// The size a dimension measures on the current geometry: mm, or degrees for angles.
    pub fn measure(&self, k: &Constraint) -> Option<f64> {
        use Constraint::*;
        let line = |l: Id| match self.curve(l).map(|c| &c.geom) {
            Some(Geom::Line { a, b }) => Some((self.pv(*a), self.pv(*b))),
            _ => None,
        };
        let radius = |c: Id| match self.curve(c).map(|c| &c.geom) {
            Some(Geom::Circle { r, .. }) => Some(*r),
            Some(Geom::Arc { c, a, .. }) => Some((self.pv(*a) - self.pv(*c)).length()),
            _ => None,
        };
        Some(match *k {
            Distance { a, b, .. } => (self.pv(b) - self.pv(a)).length(),
            AxisDistance { a, b, axis, .. } => (self.pv(b) - self.pv(a))[axis as usize].abs(),
            PointLineDistance { p, l, .. } => {
                let (a, b) = line(l)?;
                ((b - a).perp_dot(self.pv(p) - a) / (b - a).length().max(1e-12)).abs()
            }
            Length { l, .. } => {
                let (a, b) = line(l)?;
                (b - a).length()
            }
            Radius { c, .. } => radius(c)?,
            Diameter { c, .. } => 2.0 * radius(c)?,
            RadialDistance { a, b, .. } => radius(b)? - radius(a)?,
            Angle { a, b, .. } => {
                let ((p, q), (r, t)) = (line(a)?, line(b)?);
                // the residual allows theta and theta + 180°: report the one in [0, 180)
                (q - p).angle_to(t - r).to_degrees().rem_euclid(180.0)
            }
            _ => return None,
        })
    }

    /// The points connected to `id` (a point or curve) through curves and constraints.
    pub fn group_of(&self, id: Id) -> HashSet<Id> {
        let mut links: HashMap<Id, Vec<Id>> = HashMap::new();
        let mut link = |a: Id, b: Id| {
            links.entry(a).or_default().push(b);
            links.entry(b).or_default().push(a);
        };
        for c in &self.curves {
            for p in Self::curve_points(&c.geom) {
                link(c.id, p);
            }
        }
        for k in &self.constraints {
            let r = k.refs();
            for w in r.windows(2) {
                link(w[0], w[1]);
            }
        }
        let mut seen: HashSet<Id> = [id].into();
        let mut todo = vec![id];
        while let Some(x) = todo.pop() {
            for y in links.get(&x).into_iter().flatten() {
                if seen.insert(*y) {
                    todo.push(*y);
                }
            }
        }
        seen.retain(|x| self.is_point(*x));
        seen
    }
}

fn norm2(r: &[f64]) -> f64 {
    r.iter().map(|v| v * v).sum::<f64>()
}

/// Residual of one constraint as a closure over parameter indices. `side` is the side of a line (or
/// of a point) that something is on: +1 or -1 keeps it there, 0 takes either.
#[derive(Clone, Copy)]
enum Res {
    Fix(usize, f64),
    /// cross((b-a),(p-a))/|b-a|
    PointLine {
        p: usize,
        a: usize,
        b: usize,
    },
    /// |p-c| - r  where r is param `r` or |q-c|
    PointCircle {
        p: usize,
        c: usize,
        r: RIdx,
    },
    Horiz(usize, usize),
    Vert(usize, usize),
    Parallel(usize, usize, usize, usize),
    Perp(usize, usize, usize, usize),
    /// The angle from the first line to the second less the given one (radians). Zero in one
    /// direction only and never flat, unlike `Parallel`, `Perp` and `Angle`, which are at rest a
    /// quarter turn off too and hold with either end of the line first.
    Turn(usize, usize, usize, usize, f64),
    Angle(usize, usize, usize, usize, f64),
    LineCircleTangent {
        a: usize,
        b: usize,
        c: usize,
        r: RIdx,
        side: f64,
    },
    CircleCircle {
        c1: usize,
        r1: RIdx,
        c2: usize,
        r2: RIdx,
        inner: bool,
    },
    EqualLen(usize, usize, usize, usize),
    EqualR(RIdx, RIdx),
    MidX {
        p: usize,
        a: usize,
        b: usize,
    },
    Dist(usize, usize, f64),
    /// a, b, axis, distance, side
    AxisDist(usize, usize, usize, f64, f64),
    PointLineDist {
        p: usize,
        a: usize,
        b: usize,
        d: f64,
        side: f64,
    },
    RadiusIs(RIdx, f64),
    /// `p` on the full ellipse with centre `c`, major-axis end `a` and minor radius param `r`:
    /// (elliptic radius - 1) scaled by the minor radius, about the distance off it near the curve.
    PointEllipse {
        p: usize,
        c: usize,
        a: usize,
        r: usize,
    },
    /// radius `b` - radius `a` = d (signed, so the inner circle stays inside)
    RadiusGap(RIdx, RIdx, f64),
    /// The line from `p` (an end it shares with an arc about `c`) to its other end `q` leaves
    /// along the arc's tangent there: `side` times the radius turned a quarter counter-clockwise.
    /// Fixing the side (rather than asking only that line and radius be perpendicular) keeps a
    /// smooth joint from folding back into a cusp when the sketch is dragged or re-dimensioned.
    PerpAt {
        p: usize,
        c: usize,
        q: usize,
        side: f64,
    },
    /// `p` (an end two arcs share) lies on the line through both centres, with the centres on
    /// the same side of `p` (`side` 1) or on opposite sides (-1).
    CollinearAt {
        p: usize,
        c1: usize,
        c2: usize,
        side: f64,
    },
    /// |dist(p, line a-b)| - |dist(q, line c-d)|
    EqualDist {
        p: usize,
        a: usize,
        b: usize,
        q: usize,
        c: usize,
        d: usize,
    },
    /// midpoint of p,q on line a-b and p-q perpendicular to it
    Symmetric {
        p: usize,
        q: usize,
        a: usize,
        b: usize,
    },
    /// `q` is `p` turned by (cos, sin) about point `c` (the origin when `None`)
    Rotated {
        p: usize,
        q: usize,
        c: Option<usize>,
        cos: f64,
        sin: f64,
    },
    /// `q` - `p` = (dx, dy)
    Translated {
        p: usize,
        q: usize,
        dx: f64,
        dy: f64,
    },
}

#[derive(Clone, Copy)]
enum RIdx {
    Param(usize),
    /// radius as distance between centre (first) and a point (second)
    Pts(usize, usize),
}

/// Unknowns that only depend on each other, as a system of their own.
#[derive(Default)]
struct Part {
    /// Where each of its unknowns sits in the whole sketch's.
    at: Vec<usize>,
    sys: System,
}

#[derive(Default)]
struct System {
    x0: Vec<f64>,
    /// Residuals to stop short by, on the way to the solution (empty: none).
    short_by: Vec<f64>,
    pidx: HashMap<Id, usize>,
    ridx: HashMap<Id, usize>,
    res: Vec<Res>,
    bad_dims: Vec<usize>,
    unsupported: Vec<usize>,
}

/// The size of `v`, or how far it is to the given side.
fn sided(v: f64, side: f64) -> f64 {
    if side == 0.0 { v.abs() } else { v * side }
}

fn p2(x: &[f64], i: usize) -> DVec2 {
    DVec2::new(x[i], x[i + 1])
}

fn rad(x: &[f64], r: RIdx) -> f64 {
    match r {
        RIdx::Param(i) => x[i],
        RIdx::Pts(c, p) => (p2(x, p) - p2(x, c)).length(),
    }
}

impl Res {
    fn eval(&self, x: &[f64], out: &mut Vec<f64>) {
        match *self {
            Res::Fix(i, v) => out.push(x[i] - v),
            Res::PointLine { p, a, b } => {
                let d = p2(x, b) - p2(x, a);
                let l = d.length().max(1e-9);
                out.push(d.perp_dot(p2(x, p) - p2(x, a)) / l)
            }
            Res::PointCircle { p, c, r } => out.push((p2(x, p) - p2(x, c)).length() - rad(x, r)),
            Res::Horiz(a, b) => out.push(x[a + 1] - x[b + 1]),
            Res::Vert(a, b) => out.push(x[a] - x[b]),
            Res::Parallel(a, b, c, d) => {
                let u = (p2(x, b) - p2(x, a)).normalize_or_zero();
                let v = (p2(x, d) - p2(x, c)).normalize_or_zero();
                out.push(u.perp_dot(v) * 10.0)
            }
            Res::Perp(a, b, c, d) => {
                let u = (p2(x, b) - p2(x, a)).normalize_or_zero();
                let v = (p2(x, d) - p2(x, c)).normalize_or_zero();
                out.push(u.dot(v) * 10.0)
            }
            Res::Angle(a, b, c, d, deg) => {
                let u = (p2(x, b) - p2(x, a)).normalize_or_zero();
                let v = (p2(x, d) - p2(x, c)).normalize_or_zero();
                let t = deg.to_radians();
                // sin(theta - t) where theta is the angle from u to v
                out.push((u.perp_dot(v) * t.cos() - u.dot(v) * t.sin()) * 10.0)
            }
            Res::Turn(a, b, c, d, t) => {
                let u = DVec2::from_angle(t).rotate(p2(x, b) - p2(x, a));
                let v = p2(x, d) - p2(x, c);
                out.push(u.perp_dot(v).atan2(u.dot(v)) * 10.0)
            }
            Res::LineCircleTangent { a, b, c, r, side } => {
                let d = p2(x, b) - p2(x, a);
                let l = d.length().max(1e-9);
                out.push(sided(d.perp_dot(p2(x, c) - p2(x, a)) / l, side) - rad(x, r))
            }
            Res::CircleCircle { c1, r1, c2, r2, inner } => {
                let dist = (p2(x, c2) - p2(x, c1)).length();
                let want = if inner { (rad(x, r1) - rad(x, r2)).abs() } else { rad(x, r1) + rad(x, r2) };
                out.push(dist - want)
            }
            Res::EqualLen(a, b, c, d) => out.push((p2(x, b) - p2(x, a)).length() - (p2(x, d) - p2(x, c)).length()),
            Res::EqualR(a, b) => out.push(rad(x, a) - rad(x, b)),
            Res::MidX { p, a, b } => {
                let m = (p2(x, a) + p2(x, b)) * 0.5;
                out.push(x[p] - m.x);
                out.push(x[p + 1] - m.y);
            }
            Res::Dist(a, b, d) => out.push((p2(x, b) - p2(x, a)).length() - d),
            Res::AxisDist(a, b, axis, d, side) => out.push(sided(x[b + axis] - x[a + axis], side) - d),
            Res::PointLineDist { p, a, b, d, side } => {
                let dd = p2(x, b) - p2(x, a);
                let l = dd.length().max(1e-9);
                out.push(sided(dd.perp_dot(p2(x, p) - p2(x, a)) / l, side) - d)
            }
            Res::RadiusIs(r, v) => out.push(rad(x, r) - v),
            Res::PointEllipse { p, c, a, r } => {
                let u = p2(x, a) - p2(x, c);
                let big = u.length().max(1e-9);
                let small = x[r].abs().max(1e-9);
                let d = p2(x, p) - p2(x, c);
                let (ex, ey) = (d.dot(u) / big, d.perp_dot(u) / big);
                out.push(((ex / big).hypot(ey / small) - 1.0) * big.min(small))
            }
            Res::RadiusGap(a, b, d) => out.push(rad(x, b) - rad(x, a) - d),
            // the angle off the wanted direction: zero on one branch only, unlike a dot product,
            // and as steep as before (sin ≈ angle) near the solution
            Res::PerpAt { p, c, q, side } => {
                let t = (p2(x, p) - p2(x, c)).perp() * side;
                let w = p2(x, q) - p2(x, p);
                out.push(t.perp_dot(w).atan2(t.dot(w)) * 10.0)
            }
            Res::CollinearAt { p, c1, c2, side } => {
                let u = p2(x, p) - p2(x, c1);
                let v = (p2(x, p) - p2(x, c2)) * side;
                out.push(u.perp_dot(v).atan2(u.dot(v)) * 10.0)
            }
            Res::EqualDist { p, a, b, q, c, d } => {
                let dist = |p: usize, a: usize, b: usize| {
                    let dd = p2(x, b) - p2(x, a);
                    (dd.perp_dot(p2(x, p) - p2(x, a)) / dd.length().max(1e-9)).abs()
                };
                out.push(dist(p, a, b) - dist(q, c, d))
            }
            Res::Symmetric { p, q, a, b } => {
                let d = p2(x, b) - p2(x, a);
                let l = d.length().max(1e-9);
                let m = (p2(x, p) + p2(x, q)) * 0.5;
                out.push(d.perp_dot(m - p2(x, a)) / l);
                out.push(d.dot(p2(x, q) - p2(x, p)) / l);
            }
            Res::Rotated { p, q, c, cos, sin } => {
                let o = c.map(|c| p2(x, c)).unwrap_or(DVec2::ZERO);
                let w = o + DVec2::new(cos, sin).rotate(p2(x, p) - o);
                out.push(x[q] - w.x);
                out.push(x[q + 1] - w.y);
            }
            Res::Translated { p, q, dx, dy } => {
                out.push(x[q] - x[p] - dx);
                out.push(x[q + 1] - x[p + 1] - dy);
            }
        }
    }

    fn deps(&self) -> Vec<usize> {
        let pt = |i: usize| [i, i + 1];
        let r = |r: RIdx| match r {
            RIdx::Param(i) => vec![i],
            RIdx::Pts(c, p) => vec![c, c + 1, p, p + 1],
        };
        let mut v: Vec<usize> = match *self {
            Res::Fix(i, _) => vec![i],
            Res::PointLine { p, a, b } | Res::MidX { p, a, b } | Res::PointLineDist { p, a, b, .. } => [pt(p), pt(a), pt(b)].concat(),
            Res::PointCircle { p, c, r: rr } => [pt(p).to_vec(), pt(c).to_vec(), r(rr)].concat(),
            Res::Horiz(a, b) | Res::Vert(a, b) | Res::Dist(a, b, _) | Res::AxisDist(a, b, _, _, _) => [pt(a), pt(b)].concat(),
            Res::Parallel(a, b, c, d) | Res::Perp(a, b, c, d) | Res::Turn(a, b, c, d, _) | Res::Angle(a, b, c, d, _) | Res::EqualLen(a, b, c, d) => [pt(a), pt(b), pt(c), pt(d)].concat(),
            Res::LineCircleTangent { a, b, c, r: rr, .. } => [pt(a).to_vec(), pt(b).to_vec(), pt(c).to_vec(), r(rr)].concat(),
            Res::CircleCircle { c1, r1, c2, r2, .. } => [pt(c1).to_vec(), r(r1), pt(c2).to_vec(), r(r2)].concat(),
            Res::EqualR(a, b) | Res::RadiusGap(a, b, _) => [r(a), r(b)].concat(),
            Res::RadiusIs(rr, _) => r(rr),
            Res::PointEllipse { p, c, a, r } => [pt(p).to_vec(), pt(c).to_vec(), pt(a).to_vec(), vec![r]].concat(),
            Res::Symmetric { p, q, a, b } => [pt(p), pt(q), pt(a), pt(b)].concat(),
            Res::EqualDist { p, a, b, q, c, d } => [pt(p), pt(a), pt(b), pt(q), pt(c), pt(d)].concat(),
            Res::PerpAt { p, c, q, .. } => [pt(p), pt(c), pt(q)].concat(),
            Res::CollinearAt { p, c1, c2, .. } => [pt(p), pt(c1), pt(c2)].concat(),
            Res::Rotated { p, q, c, .. } => [pt(p).to_vec(), pt(q).to_vec(), c.map(|c| pt(c).to_vec()).unwrap_or_default()].concat(),
            Res::Translated { p, q, .. } => [pt(p), pt(q)].concat(),
        };
        v.sort_unstable();
        v.dedup();
        v
    }
}

impl Res {
    /// Its (first) value.
    fn first(&self, x: &[f64]) -> f64 {
        let mut v = vec![];
        self.eval(x, &mut v);
        v[0]
    }

    /// Refer to unknown `to[i]` instead of `i`.
    fn renumber(&mut self, to: &[usize]) {
        let m = |i: &mut usize| *i = to[*i];
        let mr = |r: &mut RIdx| match r {
            RIdx::Param(i) => m(i),
            RIdx::Pts(c, p) => {
                m(c);
                m(p)
            }
        };
        match self {
            Res::Fix(i, _) => m(i),
            Res::PointLine { p, a, b } | Res::MidX { p, a, b } | Res::PointLineDist { p, a, b, .. } => [p, a, b].into_iter().for_each(m),
            Res::PointCircle { p, c, r } => {
                [p, c].into_iter().for_each(m);
                mr(r)
            }
            Res::Horiz(a, b) | Res::Vert(a, b) | Res::Dist(a, b, _) | Res::AxisDist(a, b, _, _, _) => [a, b].into_iter().for_each(m),
            Res::Parallel(a, b, c, d) | Res::Perp(a, b, c, d) | Res::Turn(a, b, c, d, _) | Res::Angle(a, b, c, d, _) | Res::EqualLen(a, b, c, d) => [a, b, c, d].into_iter().for_each(m),
            Res::LineCircleTangent { a, b, c, r, .. } => {
                [a, b, c].into_iter().for_each(m);
                mr(r)
            }
            Res::CircleCircle { c1, r1, c2, r2, .. } => {
                [c1, c2].into_iter().for_each(m);
                [r1, r2].into_iter().for_each(mr)
            }
            Res::EqualR(a, b) | Res::RadiusGap(a, b, _) => [a, b].into_iter().for_each(mr),
            Res::RadiusIs(r, _) => mr(r),
            Res::PointEllipse { p, c, a, r } => [p, c, a, r].into_iter().for_each(m),
            Res::PerpAt { p, c, q, .. } => [p, c, q].into_iter().for_each(m),
            Res::CollinearAt { p, c1, c2, .. } => [p, c1, c2].into_iter().for_each(m),
            Res::EqualDist { p, a, b, q, c, d } => [p, a, b, q, c, d].into_iter().for_each(m),
            Res::Symmetric { p, q, a, b } => [p, q, a, b].into_iter().for_each(m),
            Res::Rotated { p, q, c, .. } => [p, q].into_iter().chain(c).for_each(m),
            Res::Translated { p, q, .. } => [p, q].into_iter().for_each(m),
        }
    }
}

impl System {
    /// `keep_sides`: hold every distance, tangency and angle to the side it is on in the sketch as it
    /// is, so a new size never turns a line round or puts a point across the line it is measured from,
    /// and a point starting right on that line has a way to go. Without it (None) they take either
    /// side. Some(true) also reads an angle between the same two arms as before, however far that is;
    /// Some(false), for a drag, whichever way is nearer.
    fn build(s: &Sketch, env: &Env, skip: &[usize], keep_sides: Option<bool>) -> System {
        let mut x0 = vec![];
        let mut pidx = HashMap::new();
        let mut ridx = HashMap::new();
        for p in &s.points {
            pidx.insert(p.id, x0.len());
            x0.push(p.x);
            x0.push(p.y);
        }
        for c in &s.curves {
            if let Geom::Circle { r, .. } | Geom::Ellipse { rmin: r, .. } | Geom::EllipticalArc { rmin: r, .. } = c.geom {
                ridx.insert(c.id, x0.len());
                x0.push(r);
            }
        }
        let mut res = vec![];
        let curve = |id: Id| s.curve(id).map(|c| c.geom.clone());
        // (a curve naming a point that no longer exists builds nothing rather than panicking)
        let line = |id: Id| match curve(id) {
            Some(Geom::Line { a, b }) => Some((*pidx.get(&a)?, *pidx.get(&b)?)),
            _ => None,
        };
        let circ = |id: Id| match curve(id) {
            Some(Geom::Circle { c, .. }) => Some((*pidx.get(&c)?, RIdx::Param(*ridx.get(&id)?))),
            Some(Geom::Arc { c, a, .. }) => Some((*pidx.get(&c)?, RIdx::Pts(*pidx.get(&c)?, *pidx.get(&a)?))),
            _ => None,
        };
        // ellipse (or elliptical arc): centre, end of the major axis, minor radius parameter
        let ellipse = |id: Id| match curve(id) {
            Some(Geom::Ellipse { c, a, .. }) | Some(Geom::EllipticalArc { c, a, .. }) => Some((*pidx.get(&c)?, *pidx.get(&a)?, *ridx.get(&id)?)),
            _ => None,
        };
        // arcs: implicit equal radius of both ends
        for c in &s.curves {
            if let Geom::Arc { c, a, b } = c.geom {
                if let (Some(&b), Some(&c), Some(&a)) = (pidx.get(&b), pidx.get(&c), pidx.get(&a)) {
                    res.push(Res::PointCircle { p: b, c, r: RIdx::Pts(c, a) });
                }
            }
        }
        let side = |v: f64| match keep_sides {
            None => 0.0,
            // (on the line give or take the solver's own rounding is neither side)
            _ if v < -2e-5 => -1.0,
            _ => 1.0,
        };
        // a size below zero has no side to be on
        let dist_side = |v: f64, d: f64| if d < 0.0 { 0.0 } else { side(v) };
        let off_line = |p: usize, a: usize, b: usize| (p2(&x0, b) - p2(&x0, a)).normalize_or_zero().perp_dot(p2(&x0, p) - p2(&x0, a));
        // the angle from line p-q to line r-t now
        let angle_now = |p: usize, q: usize, r: usize, t: usize| (p2(&x0, q) - p2(&x0, p)).angle_to(p2(&x0, t) - p2(&x0, r));
        // that angle or its opposite, whichever is nearer
        let nearer = |now: f64, want: f64| if (now - want).cos() < -1e-9 { want + std::f64::consts::PI } else { want };
        let mut bad_dims = vec![];
        let mut unsupported = vec![];
        for (ki, k) in s.constraints.iter().enumerate() {
            // reference dimensions only measure
            if skip.contains(&ki) || k.dim().map(|d| d.driven).unwrap_or(false) {
                continue;
            }
            let val = |d: &Dim, kind: Kind| -> Option<f64> { expr::eval(&d.expr, kind, env).ok() };
            // radii and gaps between circles: a value of 0 or less is a bad dimension, not a size
            // the solver would meet with a negative radius (stored as its size, unlike the label)
            let size = |d: &Dim| val(d, Kind::Length).filter(|v| *v > 0.0);
            let pi = |id: Id| pidx.get(&id).copied();
            use Constraint::*;
            let r: Option<Vec<Res>> = (|| {
                Some(match k {
                    PointOnLine { p, l } => {
                        let (a, b) = line(*l)?;
                        vec![Res::PointLine { p: pi(*p)?, a, b }]
                    }
                    PointOnCircle { p, c } => {
                        if let Some((cc, a, r)) = ellipse(*c) {
                            vec![Res::PointEllipse { p: pi(*p)?, c: cc, a, r }]
                        } else {
                            let (cc, r) = circ(*c)?;
                            vec![Res::PointCircle { p: pi(*p)?, c: cc, r }]
                        }
                    }
                    Horizontal { l } => {
                        let (a, b) = line(*l)?;
                        vec![Res::Horiz(a, b)]
                    }
                    Vertical { l } => {
                        let (a, b) = line(*l)?;
                        vec![Res::Vert(a, b)]
                    }
                    HorizontalPts { a, b } => vec![Res::Horiz(pi(*a)?, pi(*b)?)],
                    VerticalPts { a, b } => vec![Res::Vert(pi(*a)?, pi(*b)?)],
                    Parallel { a, b } => {
                        let (p, q) = line(*a)?;
                        let (r, t) = line(*b)?;
                        let now = angle_now(p, q, r, t);
                        vec![if keep_sides.is_some() && now.is_finite() { Res::Turn(p, q, r, t, nearer(now, 0.0)) } else { Res::Parallel(p, q, r, t) }]
                    }
                    Perpendicular { a, b } => {
                        let (p, q) = line(*a)?;
                        let (r, t) = line(*b)?;
                        let now = angle_now(p, q, r, t);
                        vec![if keep_sides.is_some() && now.is_finite() { Res::Turn(p, q, r, t, nearer(now, std::f64::consts::FRAC_PI_2)) } else { Res::Perp(p, q, r, t) }]
                    }
                    Tangent { a, b, inner } => {
                        // Curves that already share an end point are tangent where they meet. Measuring that
                        // directly matters: the distance form has a zero gradient there (it is at a minimum),
                        // which hid the constraint from the rank count and over-reported the DOF.
                        let ends = |id: Id| match curve(id) {
                            Some(Geom::Line { a, b }) | Some(Geom::Arc { a, b, .. }) => vec![a, b],
                            _ => vec![],
                        };
                        let centre = |id: Id| match curve(id) {
                            Some(Geom::Arc { c, .. }) => Some(c),
                            _ => None,
                        };
                        let shared = ends(*a).into_iter().find(|p| ends(*b).contains(p));
                        let (ca, cb) = (centre(*a), centre(*b));
                        if let Some(p) = shared.filter(|_| ca.is_some() || cb.is_some()) {
                            // A joint is smooth unless it already is an exact cusp (a sketch saved that way keeps
                            // it). The current geometry can't simply pick the nearer branch: a drag moves points
                            // before solving, often far enough to tip a joint past the halfway mark.
                            let side = |want: DVec2, have: DVec2, smooth: f64| {
                                let cos = want.normalize_or_zero().dot(have.normalize_or_zero()) * smooth;
                                if cos < -(1.0 - 1e-8) { -smooth } else { smooth }
                            };
                            // +1 where the arc ends at p (a counter-clockwise arc runs a -> b), else -1
                            let ends_at = |id: Id| match curve(id) {
                                Some(Geom::Arc { b: end, .. }) if end == p => 1.0,
                                _ => -1.0,
                            };
                            let lines = [*a, *b].into_iter().find_map(|id| match curve(id) {
                                Some(Geom::Line { a: la, b: lb }) => Some((la, lb)),
                                _ => None,
                            });
                            match (lines, ca, cb) {
                                (Some((la, lb)), Some(c), None) | (Some((la, lb)), None, Some(c)) => {
                                    let q = if la == p { lb } else { la };
                                    let arc = if ca.is_some() { *a } else { *b };
                                    // leaving where the arc ends continues its way round; arriving where it starts too
                                    let side = side((s.pv(p) - s.pv(c)).perp(), s.pv(q) - s.pv(p), ends_at(arc));
                                    vec![Res::PerpAt { p: pi(p)?, c: pi(c)?, q: pi(q)?, side }]
                                }
                                (None, Some(c1), Some(c2)) => {
                                    // arcs joined end to start curve the same way (centres on one side of p);
                                    // end to end or start to start they make an S (centres either side)
                                    let smooth = -ends_at(*a) * ends_at(*b);
                                    let side = side(s.pv(p) - s.pv(c1), s.pv(p) - s.pv(c2), smooth);
                                    vec![Res::CollinearAt { p: pi(p)?, c1: pi(c1)?, c2: pi(c2)?, side }]
                                }
                                _ => return None,
                            }
                        } else if let Some((la, lb)) = line(*a) {
                            let (c, r) = circ(*b)?;
                            vec![Res::LineCircleTangent { a: la, b: lb, c, r, side: side(off_line(c, la, lb)) }]
                        } else if let Some((la, lb)) = line(*b) {
                            let (c, r) = circ(*a)?;
                            vec![Res::LineCircleTangent { a: la, b: lb, c, r, side: side(off_line(c, la, lb)) }]
                        } else {
                            let (c1, r1) = circ(*a)?;
                            let (c2, r2) = circ(*b)?;
                            vec![Res::CircleCircle { c1, r1, c2, r2, inner: *inner }]
                        }
                    }
                    Equal { a, b } => {
                        if let (Some((p, q)), Some((r, t))) = (line(*a), line(*b)) {
                            vec![Res::EqualLen(p, q, r, t)]
                        } else {
                            vec![Res::EqualR(circ(*a)?.1, circ(*b)?.1)]
                        }
                    }
                    Midpoint { p, l } => {
                        let (a, b) = line(*l)?;
                        vec![Res::MidX { p: pi(*p)?, a, b }]
                    }
                    Fix { p, x, y } => {
                        let i = pi(*p)?;
                        vec![Res::Fix(i, *x), Res::Fix(i + 1, *y)]
                    }
                    Symmetric { a, b, l } => {
                        let (la, lb) = line(*l)?;
                        vec![Res::Symmetric { p: pi(*a)?, q: pi(*b)?, a: la, b: lb }]
                    }
                    Distance { a, b, dim } => vec![Res::Dist(pi(*a)?, pi(*b)?, val(dim, Kind::Length)?)],
                    AxisDistance { a, b, axis, dim } => {
                        let (a, b, axis, d) = (pi(*a)?, pi(*b)?, *axis as usize, val(dim, Kind::Length)?);
                        vec![Res::AxisDist(a, b, axis, d, dist_side(x0[b + axis] - x0[a + axis], d))]
                    }
                    PointLineDistance { p, l, dim } => {
                        let (a, b) = line(*l)?;
                        let (p, d) = (pi(*p)?, val(dim, Kind::Length)?);
                        vec![Res::PointLineDist { p, a, b, d, side: dist_side(off_line(p, a, b), d) }]
                    }
                    Length { l, dim } => {
                        let (a, b) = line(*l)?;
                        vec![Res::Dist(a, b, val(dim, Kind::Length)?)]
                    }
                    Radius { c, dim } => vec![Res::RadiusIs(circ(*c)?.1, size(dim)?)],
                    Diameter { c, dim } => vec![Res::RadiusIs(circ(*c)?.1, size(dim)? / 2.0)],
                    RadialDistance { a, b, dim } => vec![Res::RadiusGap(circ(*a)?.1, circ(*b)?.1, size(dim)?)],
                    Angle { a, b, dim } => {
                        let (p, q) = line(*a)?;
                        let (r, t) = line(*b)?;
                        let deg = val(dim, Kind::Angle)?;
                        let now = angle_now(p, q, r, t);
                        vec![match keep_sides {
                            Some(same_arms) if now.is_finite() => {
                                // solved, or close to it (0 and 180 are the same dimension), it stays put
                                let near = nearer(now, deg.to_radians());
                                let at_rest = (now - near).cos() > 1.0 - 1e-6;
                                let pi = std::f64::consts::PI;
                                // the arms swept through now, from the first line round to the second
                                let turn = deg.to_radians().rem_euclid(pi);
                                let eps = 1e-6;
                                let same = if now > -eps && now < pi - eps { turn } else { turn - pi };
                                Res::Turn(p, q, r, t, if same_arms && !at_rest { same } else { near })
                            }
                            _ => Res::Angle(p, q, r, t, deg),
                        }]
                    }
                    EqualDistance { p, l, q, m } => {
                        let (a, b) = line(*l)?;
                        let (c, d) = line(*m)?;
                        vec![Res::EqualDist { p: pi(*p)?, a, b, q: pi(*q)?, c, d }]
                    }
                    Pattern { a, b, center, angle, dx, dy, circular } => {
                        let (ga, gb) = (curve(*a)?, curve(*b)?);
                        let (pa, pb) = (Sketch::curve_points(&ga), Sketch::curve_points(&gb));
                        if pa.is_empty() || pa.len() != pb.len() || std::mem::discriminant(&ga) != std::mem::discriminant(&gb) {
                            return None;
                        }
                        let c = match center {
                            Some(c) if *circular => Some(pi(*c)?),
                            _ => None,
                        };
                        let (sin, cos) = angle.to_radians().sin_cos();
                        let mut v = vec![];
                        for (p, q) in pa.iter().zip(&pb) {
                            let (p, q) = (pi(*p)?, pi(*q)?);
                            v.push(if *circular { Res::Rotated { p, q, c, cos, sin } } else { Res::Translated { p, q, dx: *dx, dy: *dy } });
                        }
                        // circles and ellipses keep their radius as a parameter
                        if let (Some(&ra), Some(&rb)) = (ridx.get(a), ridx.get(b)) {
                            v.push(Res::EqualR(RIdx::Param(ra), RIdx::Param(rb)));
                        }
                        v
                    }
                })
            })();
            match r {
                Some(r) => res.extend(r),
                None => {
                    if k.dim().is_some() {
                        bad_dims.push(ki)
                    } else {
                        unsupported.push(ki)
                    }
                }
            }
        }
        System { x0, short_by: vec![], pidx, ridx, res, bad_dims, unsupported }
    }

    /// The groups of unknowns that share residuals, each as a system of its own. Unknowns nothing
    /// refers to are in none.
    fn parts(&self) -> Vec<Part> {
        fn root(up: &mut [usize], mut i: usize) -> usize {
            while up[i] != i {
                up[i] = up[up[i]];
                i = up[i];
            }
            i
        }
        let mut up: Vec<usize> = (0..self.x0.len()).collect();
        // a point's two coordinates stay together (they are read as a pair)
        for &i in self.pidx.values() {
            up[i + 1] = i;
        }
        for r in &self.res {
            let d = r.deps();
            for w in d.windows(2) {
                let (a, b) = (root(&mut up, w[0]), root(&mut up, w[1]));
                up[a] = b;
            }
        }
        let mut part_of: HashMap<usize, usize> = HashMap::new();
        let mut parts: Vec<Part> = vec![];
        for r in &self.res {
            let g = root(&mut up, r.deps()[0]);
            let k = *part_of.entry(g).or_insert_with(|| {
                parts.push(Part::default());
                parts.len() - 1
            });
            parts[k].sys.res.push(*r);
        }
        let mut local = vec![0; self.x0.len()];
        for i in 0..self.x0.len() {
            if let Some(&k) = part_of.get(&root(&mut up, i)) {
                local[i] = parts[k].at.len();
                parts[k].at.push(i);
                parts[k].sys.x0.push(self.x0[i]);
            }
        }
        for p in &mut parts {
            for r in &mut p.sys.res {
                r.renumber(&local);
            }
        }
        parts
    }

    /// Solve from `x0`. A line that has to swing a long way goes there in steps: one leap along
    /// the tangent would stretch everything joined to it.
    fn solve_from_here(&mut self, w: &[f64]) -> (Vec<f64>, bool) {
        let mut x = self.x0.clone();
        let swing = self.res.iter().filter(|r| matches!(r, Res::Turn(..))).map(|r| r.first(&x).abs() / 10.0).fold(0.0, f64::max);
        let steps = (swing / 15f64.to_radians()).ceil() as usize;
        if steps > 1 {
            let start = self.residuals(&x);
            for k in 1..steps {
                self.short_by = start.iter().map(|r| r * (1.0 - k as f64 / steps as f64)).collect();
                let (xn, ok) = self.newton(x.clone(), w);
                if !ok {
                    x = self.x0.clone();
                    break;
                }
                x = xn;
            }
            self.short_by.clear();
        }
        self.newton(x, w)
    }

    fn newton(&self, mut x: Vec<f64>, w: &[f64]) -> (Vec<f64>, bool) {
        let mut ok = false;
        let mut polish = 0;
        for _ in 0..60 {
            let r = self.residuals(&x);
            let norm = norm2(&r);
            // solved at a residual of 1e-5, but the kernel joins faces only within 1e-7: a couple
            // more Newton steps take a nearly solved sketch the rest of the way (a corner 2e-7 off
            // its neighbour leaves a step in the model that fillets can't cross)
            if norm < 1e-24 {
                ok = true;
                break;
            }
            if norm < 1e-10 {
                ok = true;
                if polish == 2 {
                    break;
                }
                polish += 1;
            }
            let j = self.jacobian(&x);
            let dx = min_norm_step(&j, &r, w, x.len());
            // backtracking
            let mut t = 1.0;
            let mut improved = false;
            for _ in 0..12 {
                let xn: Vec<f64> = x.iter().zip(&dx).map(|(a, d)| a + t * d).collect();
                if norm2(&self.residuals(&xn)) < norm {
                    x = xn;
                    improved = true;
                    break;
                }
                t *= 0.5;
            }
            if !improved {
                break;
            }
        }
        if !ok {
            ok = norm2(&self.residuals(&x)) < 1e-8;
        }
        (x, ok)
    }

    fn residuals(&self, x: &[f64]) -> Vec<f64> {
        let mut out = Vec::with_capacity(self.res.len());
        for r in &self.res {
            r.eval(x, &mut out);
        }
        for (r, s) in out.iter_mut().zip(&self.short_by) {
            *r -= s;
        }
        out
    }

    /// Dense Jacobian (rows = residuals) by central differences per dependency.
    fn jacobian(&self, x: &[f64]) -> Vec<Vec<f64>> {
        let n = x.len();
        let mut rows = vec![];
        let mut xp = x.to_vec();
        let mut buf = vec![];
        for r in &self.res {
            buf.clear();
            r.eval(x, &mut buf);
            let m = buf.len();
            let mut local = vec![vec![0.0; n]; m];
            for i in r.deps() {
                let h = 1e-7 * (1.0 + x[i].abs());
                xp[i] = x[i] + h;
                let mut fp = vec![];
                r.eval(&xp, &mut fp);
                xp[i] = x[i] - h;
                let mut fm = vec![];
                r.eval(&xp, &mut fm);
                xp[i] = x[i];
                for k in 0..m {
                    local[k][i] = (fp[k] - fm[k]) / (2.0 * h);
                }
            }
            rows.extend(local);
        }
        rows
    }

    fn write_back(&self, s: &mut Sketch, x: &[f64]) {
        for p in &mut s.points {
            let i = self.pidx[&p.id];
            p.x = x[i];
            p.y = x[i + 1];
        }
        for c in &mut s.curves {
            if let Geom::Circle { r, .. } | Geom::Ellipse { rmin: r, .. } | Geom::EllipticalArc { rmin: r, .. } = &mut c.geom {
                *r = x[self.ridx[&c.id]].abs();
            }
        }
    }
}

/// dx = -W⁻¹Jᵀ (J W⁻¹ Jᵀ + μI)⁻¹ r
pub fn min_norm_step(j: &[Vec<f64>], r: &[f64], w: &[f64], n: usize) -> Vec<f64> {
    let m = j.len();
    if m == 0 {
        return vec![0.0; n];
    }
    let mut a = vec![vec![0.0; m]; m];
    for p in 0..m {
        for q in p..m {
            let mut s = 0.0;
            for k in 0..n {
                if j[p][k] != 0.0 && j[q][k] != 0.0 {
                    s += j[p][k] * j[q][k] / w[k];
                }
            }
            a[p][q] = s;
            a[q][p] = s;
        }
    }
    let tr: f64 = (0..m).map(|i| a[i][i]).sum::<f64>() / m as f64;
    for i in 0..m {
        a[i][i] += 1e-10 * (1.0 + tr);
    }
    let y = solve_dense(a, r.to_vec());
    let mut dx = vec![0.0; n];
    for p in 0..m {
        for k in 0..n {
            dx[k] -= j[p][k] * y[p] / w[k];
        }
    }
    dx
}

pub fn solve_dense(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for c in 0..n {
        let piv = (c..n).max_by(|&i, &k| a[i][c].abs().total_cmp(&a[k][c].abs())).unwrap();
        a.swap(c, piv);
        b.swap(c, piv);
        let d = a[c][c];
        if d.abs() < 1e-14 {
            continue;
        }
        for r in c + 1..n {
            let f = a[r][c] / d;
            if f != 0.0 {
                for k in c..n {
                    a[r][k] -= f * a[c][k];
                }
                b[r] -= f * b[c];
            }
        }
    }
    let mut x = vec![0.0; n];
    for c in (0..n).rev() {
        let mut s = b[c];
        for k in c + 1..n {
            s -= a[c][k] * x[k];
        }
        x[c] = if a[c][c].abs() < 1e-14 { 0.0 } else { s / a[c][c] };
    }
    x
}

/// Rank of J and an orthonormal-ish basis of its null space (via RREF).
fn null_space(j: &[Vec<f64>], n: usize) -> (usize, Vec<Vec<f64>>) {
    let mut a: Vec<Vec<f64>> = j.to_vec();
    // normalise rows for a scale-independent tolerance
    for r in &mut a {
        let l = r.iter().map(|v| v * v).sum::<f64>().sqrt();
        if l > 0.0 {
            r.iter_mut().for_each(|v| *v /= l);
        }
    }
    let m = a.len();
    let mut pivots = vec![];
    let mut row = 0;
    for c in 0..n {
        if row >= m {
            break;
        }
        let piv = (row..m).max_by(|&i, &k| a[i][c].abs().total_cmp(&a[k][c].abs())).unwrap();
        if a[piv][c].abs() < 1e-6 {
            continue;
        }
        a.swap(row, piv);
        let d = a[row][c];
        a[row].iter_mut().for_each(|v| *v /= d);
        for r in 0..m {
            if r != row {
                let f = a[r][c];
                if f != 0.0 {
                    for k in 0..n {
                        a[r][k] -= f * a[row][k];
                    }
                }
            }
        }
        pivots.push(c);
        row += 1;
    }
    let rank = pivots.len();
    let piv_set: HashSet<usize> = pivots.iter().copied().collect();
    let mut basis = vec![];
    for f in (0..n).filter(|c| !piv_set.contains(c)) {
        let mut v = vec![0.0; n];
        v[f] = 1.0;
        for (r, &pc) in pivots.iter().enumerate() {
            v[pc] = -a[r][f];
        }
        basis.push(v);
    }
    (rank, basis)
}

// ------------------------------------------------------------- geometry helpers

pub fn arc_angles(c: DVec2, a: DVec2, b: DVec2) -> (f64, f64) {
    let a0 = (a - c).to_angle();
    let mut a1 = (b - c).to_angle();
    while a1 <= a0 {
        a1 += std::f64::consts::TAU;
    }
    (a0, a1)
}

/// The end of an elliptical arc drawn counter-clockwise from `t0`, as `arc_angles` gives a circular
/// arc's: the parameter `t1` stands for, after `t0` and at most a full turn on (radians).
pub fn ccw_end(t0: f64, t1: f64) -> f64 {
    use std::f64::consts::TAU;
    if t1 > t0 && t1 - t0 <= TAU + 1e-9 {
        return t1;
    }
    let turn = (t1 - t0).rem_euclid(TAU);
    t0 + if turn < 1e-9 { TAU } else { turn }
}

impl Sketch {
    /// Polyline approximation of a curve in sketch coordinates.
    pub fn tessellate(&self, c: &Curve, seg_len: f64) -> Vec<DVec2> {
        match c.geom {
            Geom::Line { a, b } => vec![self.pv(a), self.pv(b)],
            Geom::Circle { c: cc, r } => {
                let ctr = self.pv(cc);
                let n = ((std::f64::consts::TAU * r / seg_len).ceil() as usize).clamp(24, 256);
                (0..=n).map(|i| ctr + DVec2::from_angle(i as f64 / n as f64 * std::f64::consts::TAU) * r).collect()
            }
            Geom::Arc { c: cc, a, b } => {
                let ctr = self.pv(cc);
                let r = (self.pv(a) - ctr).length();
                let (a0, a1) = arc_angles(ctr, self.pv(a), self.pv(b));
                let n = (((a1 - a0) * r / seg_len).ceil() as usize).clamp(8, 256);
                (0..=n).map(|i| ctr + DVec2::from_angle(a0 + (a1 - a0) * i as f64 / n as f64) * r).collect()
            }
            Geom::Ellipse { c: cc, a, rmin } => {
                let ctr = self.pv(cc);
                let u = self.pv(a) - ctr;
                let v = u.perp().normalize_or_zero() * rmin;
                let n = ((std::f64::consts::TAU * u.length().max(rmin) / seg_len).ceil() as usize).clamp(32, 360);
                (0..=n)
                    .map(|i| {
                        let t = i as f64 / n as f64 * std::f64::consts::TAU;
                        ctr + u * t.cos() + v * t.sin()
                    })
                    .collect()
            }
            Geom::EllipticalArc { c: cc, a, rmin, t0, t1 } => {
                let ctr = self.pv(cc);
                let u = self.pv(a) - ctr;
                let v = u.perp().normalize_or_zero() * rmin;
                let n = (((t1 - t0).abs() * u.length().max(rmin) / seg_len).ceil() as usize).clamp(8, 360);
                (0..=n)
                    .map(|i| {
                        let t = t0 + (t1 - t0) * i as f64 / n as f64;
                        ctr + u * t.cos() + v * t.sin()
                    })
                    .collect()
            }
            Geom::Spline { ref pts, closed } => {
                let p: Vec<DVec2> = pts.iter().map(|id| self.pv(*id)).collect();
                catmull_rom(&p, closed, 16)
            }
            Geom::Poly { ref pts, closed } => {
                let mut v: Vec<DVec2> = pts.iter().map(|p| DVec2::from(*p)).collect();
                if closed && !v.is_empty() {
                    v.push(v[0]);
                }
                v
            }
        }
    }

    /// Distance from `p` to the curve.
    pub fn curve_distance(&self, c: &Curve, p: DVec2) -> f64 {
        match c.geom {
            Geom::Line { a, b } => seg_dist(p, self.pv(a), self.pv(b)),
            Geom::Circle { c: cc, r } => ((p - self.pv(cc)).length() - r).abs(),
            Geom::Arc { c: cc, a, b } => {
                let ctr = self.pv(cc);
                let r = (self.pv(a) - ctr).length();
                let (a0, a1) = arc_angles(ctr, self.pv(a), self.pv(b));
                let mut t = (p - ctr).to_angle();
                while t < a0 {
                    t += std::f64::consts::TAU;
                }
                if t <= a1 { ((p - ctr).length() - r).abs() } else { (p - self.pv(a)).length().min((p - self.pv(b)).length()) }
            }
            _ => {
                let pts = self.tessellate(c, 0.5);
                pts.windows(2).map(|w| seg_dist(p, w[0], w[1])).fold(f64::INFINITY, f64::min)
            }
        }
    }

    pub fn bounds(&self) -> Option<(DVec2, DVec2)> {
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = DVec2::splat(f64::NEG_INFINITY);
        for c in &self.curves {
            for p in self.tessellate(c, 5.0) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        for p in &self.points {
            lo = lo.min(p.v());
            hi = hi.max(p.v());
        }
        lo.x.is_finite().then_some((lo, hi))
    }
}

/// Centripetal Catmull-Rom curve through `p` with `per` samples per span.
pub fn catmull_rom(p: &[DVec2], closed: bool, per: usize) -> Vec<DVec2> {
    let n = p.len();
    if n < 2 {
        return p.to_vec();
    }
    let get = |i: isize| -> DVec2 {
        if closed {
            p[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            p[0] * 2.0 - p[1]
        } else if i as usize >= n {
            p[n - 1] * 2.0 - p[n - 2]
        } else {
            p[i as usize]
        }
    };
    let spans = if closed { n } else { n - 1 };
    let mut out = vec![];
    for s in 0..spans as isize {
        let (p0, p1, p2, p3) = (get(s - 1), get(s), get(s + 1), get(s + 2));
        let kt = |a: DVec2, b: DVec2| (b - a).length().sqrt().max(1e-9);
        let t1 = kt(p0, p1);
        let t2 = t1 + kt(p1, p2);
        let t3 = t2 + kt(p2, p3);
        for k in 0..per {
            let t = t1 + (t2 - t1) * k as f64 / per as f64;
            let a1 = p0 * ((t1 - t) / t1) + p1 * (t / t1);
            let a2 = p1 * ((t2 - t) / (t2 - t1)) + p2 * ((t - t1) / (t2 - t1));
            let a3 = p2 * ((t3 - t) / (t3 - t2)) + p3 * ((t - t2) / (t3 - t2));
            let b1 = a1 * ((t2 - t) / t2) + a2 * (t / t2);
            let b2 = a2 * ((t3 - t) / (t3 - t1)) + a3 * ((t - t1) / (t3 - t1));
            out.push(b1 * ((t2 - t) / (t2 - t1)) + b2 * ((t - t1) / (t2 - t1)));
        }
    }
    out.push(if closed { p[0] } else { p[n - 1] });
    out
}

pub fn seg_dist(p: DVec2, a: DVec2, b: DVec2) -> f64 {
    let d = b - a;
    let t = if d.length_squared() < 1e-18 { 0.0 } else { ((p - a).dot(d) / d.length_squared()).clamp(0.0, 1.0) };
    (a + d * t - p).length()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::Units;

    fn solve_mm(s: &mut Sketch) -> SolveStatus {
        s.solve(&Env { vars: &expr::Vars::default(), units: Units::Mm }, &[])
    }

    fn fixed(s: &mut Sketch, x: f64, y: f64) -> Id {
        let p = s.add_point(DVec2::new(x, y));
        s.constraints.push(Constraint::Fix { p, x, y });
        p
    }

    /// The angle from a fixed 20 mm base line to a 20 mm arm drawn at `at` degrees and dimensioned `dim`.
    fn arm(at: f64, dim: &str) -> (Sketch, impl Fn(&Sketch) -> (f64, f64)) {
        let mut s = Sketch::default();
        let (o, x) = (fixed(&mut s, 0.0, 0.0), fixed(&mut s, 20.0, 0.0));
        let p = s.add_point(DVec2::from_angle(at.to_radians()) * 20.0);
        let (base, l) = (s.add_curve(Geom::Line { a: o, b: x }, false), s.add_curve(Geom::Line { a: o, b: p }, false));
        s.constraints.push(Constraint::Length { l, dim: Dim::new("20", [0.0; 2]) });
        s.constraints.push(Constraint::Angle { a: base, b: l, dim: Dim::new(dim, [0.0; 2]) });
        (s, move |s: &Sketch| (s.pv(p).to_angle().to_degrees(), s.pv(p).length()))
    }

    #[test]
    fn a_new_angle_swings_the_line_and_never_turns_it_round() {
        for at in [10.0, -170.0] {
            let (mut s, read) = arm(at, "10");
            assert!(solve_mm(&mut s).ok);
            for want in ["170", "10", "100", "1", "179", "45", "135"] {
                s.constraints.last_mut().unwrap().dim_mut().unwrap().expr = want.into();
                let st = solve_mm(&mut s);
                assert!(st.ok && st.dof == 0, "{want}: {st:?}");
                let (deg, len) = read(&s);
                // the arm drawn the other way round stays the other way round
                let w = want.parse::<f64>().unwrap() - if at < 0.0 { 180.0 } else { 0.0 };
                assert!((deg - w).abs() < 1e-3 && (len - 20.0).abs() < 1e-3, "from {at}, {want}: {deg} {len}");
            }
        }
        // 0 and 180 hold parallel lines either way round, wherever rounding puts them
        for (at, dim) in [(1e-9, "0"), (-1e-9, "0"), (180.0 - 1e-9, "0"), (-180.0 + 1e-9, "180"), (1e-9, "180")] {
            let (mut s, read) = arm(at, dim);
            assert!(solve_mm(&mut s).ok);
            // (-180 and 180 are one direction; turned round would be 180 off)
            let off = (read(&s).0 - at + 180.0).rem_euclid(360.0) - 180.0;
            assert!(off.abs() < 1e-3, "{at} {dim}: {}", read(&s).0);
        }
    }

    #[test]
    fn dragging_past_an_angle_keeps_the_nearer_way() {
        let (mut s, read) = arm(175.0, "175");
        assert!(solve_mm(&mut s).ok);
        let p = s.points.last().unwrap().id;
        // dragged ten degrees on, over the half turn: it comes back rather than jumping across
        let q = DVec2::from_angle(185f64.to_radians()) * 20.0;
        let m = s.point_mut(p).unwrap();
        (m.x, m.y) = (q.x, q.y);
        assert!(s.solve(&Env { vars: &expr::Vars::default(), units: Units::Mm }, &[p]).ok);
        assert!((read(&s).0 - 175.0).abs() < 1e-3, "{}", read(&s).0);
    }

    #[test]
    fn constraints_apply_from_a_dead_centre() {
        // level points take a height, a point on a line a distance from it, parallel lines a right angle:
        // each starts where the measured size has no slope
        let mut s = Sketch::default();
        let (a, b) = (fixed(&mut s, 0.0, 0.0), s.add_point(DVec2::new(30.0, 0.0)));
        s.constraints.push(Constraint::AxisDistance { a, b, axis: 1, dim: Dim::new("5", [0.0; 2]) });
        assert!(solve_mm(&mut s).ok);
        assert!((s.pv(b).y - 5.0).abs() < 1e-4);

        let mut s = Sketch::default();
        let (a, b) = (fixed(&mut s, 0.0, 0.0), fixed(&mut s, 20.0, 0.0));
        let l = s.add_curve(Geom::Line { a, b }, false);
        let p = s.add_point(DVec2::new(8.0, 0.0));
        s.constraints.push(Constraint::PointLineDistance { p, l, dim: Dim::new("5", [0.0; 2]) });
        assert!(solve_mm(&mut s).ok);
        assert!((s.pv(p) - DVec2::new(8.0, 5.0)).length() < 1e-4);
        // down to nothing and up again comes back on the same side
        for want in ["0", "8"] {
            s.constraints.last_mut().unwrap().dim_mut().unwrap().expr = want.into();
            assert!(solve_mm(&mut s).ok);
        }
        assert!((s.pv(p) - DVec2::new(8.0, 8.0)).length() < 1e-4, "{}", s.pv(p));

        for (to, perpendicular) in [(DVec2::new(15.0, 0.0), true), (DVec2::new(0.0, 15.0), false)] {
            let mut s = Sketch::default();
            let (a, b) = (fixed(&mut s, 0.0, 0.0), fixed(&mut s, 20.0, 0.0));
            let base = s.add_curve(Geom::Line { a, b }, false);
            let c = s.add_point(to);
            let l = s.add_curve(Geom::Line { a, b: c }, false);
            s.constraints.push(if perpendicular { Constraint::Perpendicular { a: base, b: l } } else { Constraint::Parallel { a: base, b: l } });
            assert!(solve_mm(&mut s).ok, "{to}");
            let v = s.pv(c);
            assert!((if perpendicular { v.x } else { v.y }).abs() < 1e-3 && v.length() > 5.0, "{v}");
        }
    }

    #[test]
    fn a_size_below_zero_is_refused_and_moves_nothing() {
        let mut s = Sketch::default();
        let (a, b) = (fixed(&mut s, 0.0, 0.0), s.add_point(DVec2::new(5.0, 3.0)));
        s.constraints.push(Constraint::AxisDistance { a, b, axis: 0, dim: Dim::new("-5", [0.0; 2]) });
        assert!(!solve_mm(&mut s).ok);
        assert_eq!(s.pv(b), DVec2::new(5.0, 3.0));
    }

    #[test]
    fn separate_geometry_solves_apart() {
        // free points and arcs beside a defined rectangle: the freedoms add up, and a conflict in one
        // place is still the sketch's
        let (mut s, _) = defined_rectangle();
        assert_eq!(solve_mm(&mut s).dof, 0);
        let lone = s.add_point(DVec2::new(100.0, 0.0));
        let c = s.add_point(DVec2::new(200.0, 0.0));
        let (a, b) = (s.add_point(DVec2::new(210.0, 0.0)), s.add_point(DVec2::new(200.0, 10.0)));
        let arc = s.add_curve(Geom::Arc { c, a, b }, false);
        s.constraints.push(Constraint::Radius { c: arc, dim: Dim::new("12", [0.0; 2]) });
        let st = solve_mm(&mut s);
        assert!(st.ok);
        assert_eq!(st.dof, 2 + 4);
        assert!(!st.fixed_points.contains(&lone) && !st.fixed_curves.contains(&arc));
        assert_eq!(st.fixed_curves.len(), 4);
        s.constraints.push(Constraint::Radius { c: arc, dim: Dim::new("13", [0.0; 2]) });
        assert!(!solve_mm(&mut s).ok);
    }

    #[test]
    fn deleting_a_texts_point_deletes_its_outlines() {
        let mut s = Sketch::default();
        let anchor = s.add_point(DVec2::ZERO);
        s.texts.push(TextItem { anchor, text: "Ao".into(), height: 10.0, curves: vec![] });
        s.refresh_texts();
        assert_eq!(s.curves.len(), 4);
        s.delete(&[anchor].into(), &HashSet::new());
        assert!(s.texts.is_empty() && s.curves.is_empty() && s.points.is_empty(), "{:?}", s.curves);
    }

    #[test]
    fn f32_rounded_values_come_back() {
        assert_eq!(unround_f32(-9.800000190734863), Some(-9.8));
        assert_eq!(unround_f32(-5.559999942779541), Some(-5.56));
        assert_eq!(unround_f32(9.800000190734863), Some(9.8));
        // values that are exact in f64 (or not f32 at all) stay
        for v in [0.0, 0.5, -1.5, 12.25, 0.1, 1.0 / 3.0, -9.8, -9.800000190609023, 1e-30] {
            assert_eq!(unround_f32(v), None, "{v}");
        }
    }

    #[test]
    fn fixes_through_f32_are_restored_and_solved_exactly() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        // a strip snapped to a model corner before 0.19: the corner fixed at f32 values
        let mut s = Sketch::default();
        let c = s.add_point(DVec2::new(-9.800000190734863, -5.559999942779541));
        let d = s.add_point(DVec2::new(-8.800000190266433, -5.559999942779541));
        let l = s.add_curve(Geom::Line { a: c, b: d }, false);
        s.constraints.push(Constraint::Fix { p: c, x: -9.800000190734863, y: -5.559999942779541 });
        s.constraints.push(Constraint::Horizontal { l });
        s.constraints.push(Constraint::Length { l, dim: Dim::new("1", [0.0; 2]) });
        assert_eq!(s.restore_f32_fixes(), 2);
        assert_eq!(s.pv(c), DVec2::new(-9.8, -5.56));
        // the solver takes the rest exactly there too, not just to within its 1e-5
        assert!(s.solve(&env, &[]).ok);
        assert!((s.pv(d) - DVec2::new(-8.8, -5.56)).length() < 1e-12, "{:?}", s.pv(d));
        assert_eq!(s.restore_f32_fixes(), 0);
    }

    #[test]
    fn rectangle_with_dims() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let p: Vec<Id> = [(0.0, 0.0), (10.0, 1.0), (11.0, 7.0), (-1.0, 6.0)].iter().map(|&(x, y)| s.add_point(DVec2::new(x, y))).collect();
        let l: Vec<Id> = (0..4).map(|i| s.add_curve(Geom::Line { a: p[i], b: p[(i + 1) % 4] }, false)).collect();
        s.constraints.push(Constraint::Horizontal { l: l[0] });
        s.constraints.push(Constraint::Horizontal { l: l[2] });
        s.constraints.push(Constraint::Vertical { l: l[1] });
        s.constraints.push(Constraint::Vertical { l: l[3] });
        s.constraints.push(Constraint::Fix { p: p[0], x: 0.0, y: 0.0 });
        s.constraints.push(Constraint::Length { l: l[0], dim: Dim::new("40", [0.0; 2]) });
        let st = s.solve(&env, &[]);
        assert!(st.ok);
        assert_eq!(st.dof, 1);
        s.constraints.push(Constraint::Length { l: l[1], dim: Dim::new("20", [0.0; 2]) });
        let st = s.solve(&env, &[]);
        assert!(st.ok);
        assert_eq!(st.dof, 0);
        assert!((s.pv(p[2]) - DVec2::new(40.0, 20.0)).length() < 1e-6);
        assert_eq!(st.fixed_curves.len(), 4);
    }

    #[test]
    fn axis_lines_are_made_once_fixed_and_round_trip() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let x = s.axis_line(0);
        let y = s.axis_line(1);
        assert_eq!(s.axis_line(0), x);
        assert_ne!(x, y);
        assert_eq!(s.curves.len(), 2);
        assert_eq!(s.axis_points().len(), 4);
        let st = s.solve(&env, &[]);
        assert!(st.ok);
        assert_eq!(st.dof, 0);
        // the tag survives the file format, and older files without it still load
        let json = serde_json::to_string(&s).unwrap();
        let back: Sketch = serde_json::from_str(&json).unwrap();
        assert_eq!(back.curve(x).unwrap().axis, Some(0));
        let mut plain = Sketch::default();
        let (a, b) = (plain.add_point(DVec2::ZERO), plain.add_point(DVec2::X));
        plain.add_curve(Geom::Line { a, b }, false);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("\"axis\""));
        let back: Sketch = serde_json::from_str(&json).unwrap();
        assert_eq!(back.curves[0].axis, None);
    }

    #[test]
    fn points_go_on_and_dimension_from_the_axes() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let x = s.axis_line(0);
        let y = s.axis_line(1);
        let p = s.add_point(DVec2::new(7.0, 3.0));
        s.constraints.push(Constraint::PointOnLine { p, l: x });
        s.constraints.push(Constraint::PointLineDistance { p, l: y, dim: Dim::new("15", [0.0; 2]) });
        let st = s.solve(&env, &[]);
        assert!(st.ok, "{:?}", st.error);
        assert_eq!(st.dof, 0);
        assert!(s.pv(p).y.abs() < 1e-6 && (s.pv(p).x - 15.0).abs() < 1e-6, "{:?}", s.pv(p));
    }

    #[test]
    fn mirror_across_an_axis_follows_the_original() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let y = s.axis_line(1);
        // a line touching the axis, an arc and a circle on the right
        let a = s.add_point(DVec2::new(0.0, 10.0));
        let b = s.add_point(DVec2::new(20.0, 10.0));
        let line = s.add_curve(Geom::Line { a, b }, false);
        let (c, ae, be) = (s.add_point(DVec2::new(20.0, 0.0)), s.add_point(DVec2::new(25.0, 0.0)), s.add_point(DVec2::new(20.0, 5.0)));
        let arc = s.add_curve(Geom::Arc { c, a: ae, b: be }, false);
        let cc = s.add_point(DVec2::new(10.0, -10.0));
        let circle = s.add_curve(Geom::Circle { c: cc, r: 2.0 }, false);
        let loose = s.add_point(DVec2::new(5.0, 5.0));
        let (mut m, made) = s.mirror_items(&[line, arc, circle, y], &[loose], y).unwrap();
        assert_eq!(made.len(), 3);
        // the point on the axis is shared; the rest are copied
        assert_eq!(m.points.len(), s.points.len() + 6);
        let st = m.solve(&env, &[]);
        assert!(st.ok, "{:?}", st.error);
        let Geom::Line { a: ma, b: mb } = m.curve(made[0]).unwrap().geom else { panic!() };
        assert_eq!(ma, a);
        assert!((m.pv(mb) - DVec2::new(-20.0, 10.0)).length() < 1e-6);
        let Geom::Circle { c: mc, .. } = m.curve(made[2]).unwrap().geom else { panic!() };
        assert!((m.pv(mc) - DVec2::new(-10.0, -10.0)).length() < 1e-6);
        // moving and resizing the original moves the copy
        m.constraints.push(Constraint::Fix { p: cc, x: 12.0, y: -8.0 });
        m.constraints.push(Constraint::Radius { c: circle, dim: Dim::new("4", [0.0; 2]) });
        let st = m.solve(&env, &[]);
        assert!(st.ok, "{:?}", st.error);
        assert!((m.pv(mc) - DVec2::new(-12.0, -8.0)).length() < 1e-6);
        let Geom::Circle { r, .. } = m.curve(made[2]).unwrap().geom else { panic!() };
        assert!((r - 4.0).abs() < 1e-6);
        // nothing left to mirror once only the axis or on-axis points are picked
        assert!(s.mirror_items(&[y], &[a], y).is_err());
    }

    #[test]
    fn pattern_copies_follow_the_original() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let o = s.add_point(DVec2::ZERO);
        s.constraints.push(Constraint::Fix { p: o, x: 0.0, y: 0.0 });
        let c = s.add_point(DVec2::new(20.0, 0.0));
        let orig = s.add_curve(Geom::Circle { c, r: 3.0 }, false);
        // three copies at 90, 180, 270 degrees about o
        let mut copies = vec![];
        for k in 1..4 {
            let deg = 90.0 * k as f64;
            let cc = s.add_point(DVec2::from_angle((deg as f64).to_radians()) * 20.0);
            let id = s.add_curve(Geom::Circle { c: cc, r: 3.0 }, false);
            s.constraints.push(Constraint::Pattern { a: orig, b: id, center: Some(o), angle: deg, dx: 0.0, dy: 0.0, circular: true });
            copies.push((id, cc, deg));
        }
        // a linear copy of the original too
        let lc = s.add_point(DVec2::new(30.0, 5.0));
        let lin = s.add_curve(Geom::Circle { c: lc, r: 3.0 }, false);
        s.constraints.push(Constraint::Pattern { a: orig, b: lin, center: None, angle: 0.0, dx: 10.0, dy: 5.0, circular: false });
        s.constraints.push(Constraint::Diameter { c: orig, dim: Dim::new("10", [0.0; 2]) });
        s.constraints.push(Constraint::Distance { a: o, b: c, dim: Dim::new("25", [0.0; 2]) });
        s.constraints.push(Constraint::HorizontalPts { a: o, b: c });
        let st = s.solve(&env, &[]);
        assert!(st.ok);
        assert_eq!(st.dof, 0);
        let r = |id: Id| match s.curve(id).unwrap().geom {
            Geom::Circle { r, .. } => r,
            _ => unreachable!(),
        };
        for (id, cc, deg) in copies {
            assert!((r(id) - 5.0).abs() < 1e-6, "copy radius {}", r(id));
            assert!((s.pv(cc) - DVec2::from_angle(deg.to_radians()) * 25.0).length() < 1e-6);
        }
        assert!((r(lin) - 5.0).abs() < 1e-6);
        assert!((s.pv(lc) - DVec2::new(35.0, 5.0)).length() < 1e-6);
        // deleting a copy drops its link and leaves the rest
        s.delete(&[lin].into(), &HashSet::new());
        assert_eq!(s.constraints.iter().filter(|k| matches!(k, Constraint::Pattern { .. })).count(), 3);
        // and the link round-trips through the file format
        let back: Sketch = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.constraints.len(), s.constraints.len());
    }

    #[test]
    fn reshaped_pattern_curves_unlink() {
        let mut s = Sketch::default();
        let (a, b) = (s.add_point(DVec2::ZERO), s.add_point(DVec2::new(10.0, 0.0)));
        let orig = s.add_curve(Geom::Line { a, b }, false);
        let (c, d) = (s.add_point(DVec2::new(0.0, 5.0)), s.add_point(DVec2::new(10.0, 5.0)));
        let copy = s.add_curve(Geom::Line { a: c, b: d }, false);
        let (e, f) = (s.add_point(DVec2::new(0.0, 10.0)), s.add_point(DVec2::new(10.0, 10.0)));
        let copy2 = s.add_curve(Geom::Line { a: e, b: f }, false);
        for (k, id) in [(1.0, copy), (2.0, copy2)] {
            s.constraints.push(Constraint::Pattern { a: orig, b: id, center: None, angle: 0.0, dx: 0.0, dy: 5.0 * k, circular: false });
        }
        s.unlink_pattern(copy);
        assert!(s.constraints.iter().all(|k| !matches!(*k, Constraint::Pattern { b, .. } if b == copy)));
        assert_eq!(s.constraints.len(), 1);
        s.unlink_pattern(orig);
        assert!(s.constraints.is_empty());
    }

    #[test]
    fn merging_onto_a_lines_midpoint_drops_the_midpoint() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let (a, b) = (s.add_point(DVec2::ZERO), s.add_point(DVec2::new(10.0, 0.0)));
        let l = s.add_curve(Geom::Line { a, b }, false);
        let m = s.add_point(DVec2::new(5.0, 0.0));
        s.constraints.push(Constraint::Midpoint { p: m, l });
        s.merge_point(b, m);
        assert!(s.constraints.is_empty(), "{:?}", s.constraints);
        assert!(s.solve(&env, &[]).ok);
        assert!((s.pv(a) - s.pv(m)).length() > 1.0, "the line kept its length");
    }

    #[test]
    fn circle_tangent_line() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let a = s.add_point(DVec2::new(0.0, 0.0));
        let b = s.add_point(DVec2::new(20.0, 0.0));
        let l = s.add_curve(Geom::Line { a, b }, false);
        let c = s.add_point(DVec2::new(10.0, 7.0));
        let ci = s.add_curve(Geom::Circle { c, r: 3.0 }, false);
        s.constraints.push(Constraint::Tangent { a: l, b: ci, inner: false });
        assert!(s.solve(&env, &[]).ok);
        let r = match s.curve(ci).unwrap().geom {
            Geom::Circle { r, .. } => r,
            _ => 0.0,
        };
        let d = (s.pv(c).y - s.pv(a).y).abs();
        assert!((d - r).abs() < 1e-6, "{d} {r}");
    }

    #[test]
    fn concentric_circles_take_a_radial_distance() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        // a circle and an arc sharing one centre (what Concentric leaves)
        let c = s.add_point(DVec2::new(5.0, 5.0));
        let inner = s.add_curve(Geom::Circle { c, r: 10.0 }, false);
        let a = s.add_point(DVec2::new(19.0, 5.0));
        let b = s.add_point(DVec2::new(5.0, 19.0));
        let outer = s.add_curve(Geom::Arc { c, a, b }, false);
        s.constraints.push(Constraint::Fix { p: c, x: 5.0, y: 5.0 });
        s.constraints.push(Constraint::Diameter { c: inner, dim: Dim::new("20", [0.0; 2]) });
        let k = Constraint::RadialDistance { a: inner, b: outer, dim: Dim::new("6", [0.0; 2]) };
        assert!((s.measure(&k).unwrap() - 4.0).abs() < 1e-9);
        s.constraints.push(k);
        let st = s.solve(&env, &[]);
        assert!(st.ok, "{st:?}");
        assert!((s.measure(&s.constraints[2]).unwrap() - 6.0).abs() < 1e-6);
        assert!(((s.pv(a) - s.pv(c)).length() - 16.0).abs() < 1e-6);
        // only the arc's two end angles are left free
        assert_eq!(st.dof, 2);
        // held, the inner circle keeps its size while the gap changes
        s.constraints.remove(1);
        s.constraints[1].dim_mut().unwrap().expr = "8".into();
        assert!(s.solve(&env, &[inner, c]).ok);
        assert!((s.measure(&Constraint::Radius { c: inner, dim: Dim::new("", [0.0; 2]) }).unwrap() - 10.0).abs() < 1e-3);
        assert!(((s.pv(a) - s.pv(c)).length() - 18.0).abs() < 1e-3);
        // it saves under its own name
        let json = serde_json::to_string(&s.constraints[1]).unwrap();
        assert!(json.contains("radial_distance"), "{json}");
    }

    #[test]
    fn a_negative_radial_distance_is_a_bad_dimension() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let c = s.add_point(DVec2::new(0.0, 0.0));
        let inner = s.add_curve(Geom::Circle { c, r: 10.0 }, false);
        let outer = s.add_curve(Geom::Circle { c, r: 16.0 }, false);
        s.constraints.push(Constraint::RadialDistance { a: inner, b: outer, dim: Dim::new("-25", [0.0; 2]) });
        let st = s.solve(&env, &[inner, c]);
        assert_eq!(st.bad_dims, vec![0], "{st:?}");
        let k = Constraint::RadialDistance { a: inner, b: outer, dim: Dim::new("", [0.0; 2]) };
        assert!((s.measure(&k).unwrap() - 6.0).abs() < 1e-9);
    }

    /// A rectangle fixed at the origin with width and height dimensions: (sketch, lines).
    fn defined_rectangle() -> (Sketch, Vec<Id>) {
        let mut s = Sketch::default();
        let p: Vec<Id> = [(0.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)].iter().map(|&(x, y)| s.add_point(DVec2::new(x, y))).collect();
        let l: Vec<Id> = (0..4).map(|i| s.add_curve(Geom::Line { a: p[i], b: p[(i + 1) % 4] }, false)).collect();
        s.constraints.push(Constraint::Horizontal { l: l[0] });
        s.constraints.push(Constraint::Horizontal { l: l[2] });
        s.constraints.push(Constraint::Vertical { l: l[1] });
        s.constraints.push(Constraint::Vertical { l: l[3] });
        s.constraints.push(Constraint::Fix { p: p[0], x: 0.0, y: 0.0 });
        s.constraints.push(Constraint::Length { l: l[0], dim: Dim::new("40", [0.0; 2]) });
        s.constraints.push(Constraint::Length { l: l[1], dim: Dim::new("20", [0.0; 2]) });
        (s, l)
    }

    #[test]
    fn reference_dimensions_measure_without_driving() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let (mut s, l) = defined_rectangle();
        let mut top = Dim::new("40", [0.0; 2]);
        top.driven = true;
        s.constraints.push(Constraint::Length { l: l[2], dim: top });
        assert_eq!(s.solve(&env, &[]).dof, 0);
        // changing the width still solves, and the reference follows
        s.constraints[5].dim_mut().unwrap().expr = "55".into();
        let st = s.solve(&env, &[]);
        assert!(st.ok && st.dof == 0, "{st:?}");
        assert!((s.measure(&s.constraints[7]).unwrap() - 55.0).abs() < 1e-6);
    }

    #[test]
    fn conflicts_name_the_redundant_dimension() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let (mut s, l) = defined_rectangle();
        // a second driving width: any new width now fails, and the culprit is found
        s.constraints.push(Constraint::Length { l: l[2], dim: Dim::new("40", [0.0; 2]) });
        assert!(s.solve(&env, &[]).ok);
        s.constraints[5].dim_mut().unwrap().expr = "50".into();
        assert!(!s.solve(&env, &[]).ok);
        let c = s.conflicts(&env, 5);
        assert!(c.contains(&7), "{c:?}");
        assert!(!c.contains(&4) && !c.contains(&6), "{c:?}");
    }

    #[test]
    fn groups_follow_curves_and_constraints() {
        let mut s = Sketch::default();
        let p: Vec<Id> = (0..4).map(|i| s.add_point(DVec2::new(i as f64, 0.0))).collect();
        let l0 = s.add_curve(Geom::Line { a: p[0], b: p[1] }, false);
        let l1 = s.add_curve(Geom::Line { a: p[2], b: p[3] }, false);
        assert_eq!(s.group_of(l0), [p[0], p[1]].into());
        assert_eq!(s.group_of(p[3]), [p[2], p[3]].into());
        s.constraints.push(Constraint::Parallel { a: l0, b: l1 });
        assert_eq!(s.group_of(p[0]).len(), 4);
    }

    #[test]
    fn equal_distance_keeps_offsets_even() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let a = s.add_point(DVec2::new(0.0, 0.0));
        let b = s.add_point(DVec2::new(10.0, 0.0));
        let base = s.add_curve(Geom::Line { a, b }, false);
        let p = s.add_point(DVec2::new(0.0, 3.0));
        let q = s.add_point(DVec2::new(5.0, 7.0));
        s.constraints.push(Constraint::Fix { p: a, x: 0.0, y: 0.0 });
        s.constraints.push(Constraint::Fix { p: b, x: 10.0, y: 0.0 });
        s.constraints.push(Constraint::Fix { p, x: 0.0, y: 3.0 });
        s.constraints.push(Constraint::EqualDistance { p: q, l: base, q: p, m: base });
        assert!(s.solve(&env, &[]).ok);
        assert!((s.pv(q).y.abs() - 3.0).abs() < 1e-6, "{}", s.pv(q));
    }

    #[test]
    fn tangent_at_a_shared_end_counts_once() {
        // a slot: two lines and two arcs, tangent where they meet, equal arcs, axis parallel:
        // position, angle, length and radius are free, so 5 DOF at any size and angle
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        for (scale, ang) in [(1.0, 0.0), (37.0, 2.0), (250.0, 0.7)] {
            let mut s = Sketch::default();
            let at = |v: DVec2| DVec2::from_angle(ang).rotate(v) * scale;
            let (c1, c2, n) = (at(DVec2::ZERO), at(DVec2::new(2.0, 0.0)), at(DVec2::new(0.0, 0.4)));
            let a = s.add_point(c1);
            let b = s.add_point(c2);
            let p1 = s.add_point(c1 + n);
            let p2 = s.add_point(c2 + n);
            let p3 = s.add_point(c2 - n);
            let p4 = s.add_point(c1 - n);
            let l1 = s.add_curve(Geom::Line { a: p1, b: p2 }, false);
            let l2 = s.add_curve(Geom::Line { a: p3, b: p4 }, false);
            let a1 = s.add_curve(Geom::Arc { c: b, a: p3, b: p2 }, false);
            let a2 = s.add_curve(Geom::Arc { c: a, a: p1, b: p4 }, false);
            let axis = s.add_curve(Geom::Line { a, b }, true);
            for (l, ar) in [(l1, a1), (l1, a2), (l2, a1), (l2, a2)] {
                s.constraints.push(Constraint::Tangent { a: l, b: ar, inner: false });
            }
            s.constraints.push(Constraint::Equal { a: a1, b: a2 });
            s.constraints.push(Constraint::Parallel { a: axis, b: l1 });
            let st = s.solve(&env, &[]);
            assert!(st.ok && st.dof == 5, "scale {scale}: {st:?}");
            // one more tangent (to a free circle) takes one more
            let c = s.add_point(at(DVec2::new(1.0, 3.0)));
            let ci = s.add_curve(Geom::Circle { c, r: scale }, false);
            assert_eq!(s.solve(&env, &[]).dof, 8);
            s.constraints.push(Constraint::Tangent { a: l1, b: ci, inner: false });
            assert_eq!(s.solve(&env, &[]).dof, 7);
        }
    }

    #[test]
    fn curve_on_a_missing_point_does_not_panic() {
        // e.g. a line chain continued from a point an undo took away
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let b = s.add_point(DVec2::new(5.0, 0.0));
        let l = s.add_curve(Geom::Line { a: 999, b }, false);
        let c = s.add_point(DVec2::ZERO);
        s.add_curve(Geom::Arc { c, a: 998, b }, false);
        s.constraints.push(Constraint::Horizontal { l });
        let st = s.solve(&env, &[]);
        assert_eq!(st.unsupported, vec![0]);
    }

    #[test]
    fn merging_a_text_anchor_keeps_the_text() {
        let mut s = Sketch::default();
        let a = s.add_point(DVec2::new(0.0, 0.0));
        let p = s.add_point(DVec2::new(1.0, 0.0));
        s.texts.push(TextItem { anchor: a, text: "I".into(), height: 10.0, curves: vec![] });
        s.refresh_texts();
        s.merge_point(a, p);
        s.refresh_texts();
        assert_eq!(s.texts.len(), 1);
        assert_eq!(s.texts[0].anchor, p);
        assert!(!s.curves.is_empty());
    }

    #[test]
    fn deleting_a_text_outline_deletes_the_text() {
        let mut s = Sketch::default();
        let a = s.add_point(DVec2::new(0.0, 0.0));
        s.texts.push(TextItem { anchor: a, text: "IL".into(), height: 10.0, curves: vec![] });
        s.refresh_texts();
        let one: HashSet<Id> = [s.texts[0].curves[0]].into();
        s.delete(&one, &HashSet::new());
        s.refresh_texts();
        assert!(s.texts.is_empty() && s.curves.is_empty() && s.points.is_empty(), "{:?}", s.curves.len());
    }

    #[test]
    fn point_on_ellipse_holds() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let c = s.add_point(DVec2::new(1.0, 2.0));
        let a = s.add_point(DVec2::new(1.0, 12.0));
        let e = s.add_curve(Geom::Ellipse { c, a, rmin: 4.0 }, false);
        s.constraints.push(Constraint::Fix { p: c, x: 1.0, y: 2.0 });
        s.constraints.push(Constraint::Fix { p: a, x: 1.0, y: 12.0 });
        let p = s.add_point(DVec2::new(8.0, 3.0));
        let before = s.solve(&env, &[]).dof;
        s.constraints.push(Constraint::PointOnCircle { p, c: e });
        let st = s.solve(&env, &[]);
        assert!(st.ok && st.unsupported.is_empty(), "{st:?}");
        assert_eq!(st.dof + 1, before);
        // on the ellipse: major axis 10 along y, the (free) minor radius along x
        let Some(Geom::Ellipse { rmin, .. }) = s.curve(e).map(|c| c.geom.clone()) else { panic!() };
        let d = s.pv(p) - s.pv(c);
        assert!(((d.y / 10.0).hypot(d.x / rmin) - 1.0).abs() < 1e-6, "{d} {rmin}");
    }

    #[test]
    fn constraints_the_solver_cannot_apply_are_reported() {
        let vars = crate::expr::Vars::default();
        let env = Env { vars: &vars, units: Units::Mm };
        let mut s = Sketch::default();
        let pts: Vec<Id> = [(0.0, 0.0), (5.0, 3.0), (10.0, 0.0)].iter().map(|&(x, y)| s.add_point(DVec2::new(x, y))).collect();
        let sp = s.add_curve(Geom::Spline { pts: pts.clone(), closed: false }, false);
        let a = s.add_point(DVec2::new(0.0, 5.0));
        let b = s.add_point(DVec2::new(10.0, 5.0));
        let l = s.add_curve(Geom::Line { a, b }, false);
        s.constraints.push(Constraint::Horizontal { l });
        s.constraints.push(Constraint::Tangent { a: l, b: sp, inner: false });
        assert_eq!(s.solve(&env, &[]).unsupported, vec![1]);
    }

    #[test]
    fn a_sketch_says_why_it_cannot_follow_its_dimensions() {
        let vars = |v: &str| crate::expr::resolve_vars(&[("w".to_string(), v.to_string())], Units::Mm).0;
        let line = |s: &mut Sketch, a: Id, b: Id| s.add_curve(Geom::Line { a, b }, false);
        let mut s = Sketch::default();
        let [a, b, c] = [(0.0, 0.0), (40.0, 0.0), (0.0, 30.0)].map(|(x, y)| s.add_point(DVec2::new(x, y)));
        let sides = [line(&mut s, a, b), line(&mut s, b, c), line(&mut s, c, a)];
        for (l, e) in sides.iter().zip(["w", "50", "30"]) {
            s.constraints.push(Constraint::Length { l: *l, dim: Dim::new(e, [0.0; 2]) });
        }
        let v = vars("40");
        let env = Env { vars: &v, units: Units::Mm };
        assert_eq!(s.trouble(&env), None);
        // a size it isn't at yet, but can go to, is no trouble
        let v = vars("45");
        assert_eq!(s.trouble(&Env { vars: &v, units: Units::Mm }), None);
        // 200 + 30 + 50 is no triangle: it stays as it was, and says so
        let v = vars("200");
        let long = Env { vars: &v, units: Units::Mm };
        assert!(!s.solve(&long, &[]).ok);
        let e = s.trouble(&long).unwrap();
        assert!(e.contains("the dimension w (200 mm) can't be met") && e.contains("40 mm"), "{e}");
        // its variable is gone
        let none = crate::expr::Vars::default();
        let e = s.trouble(&Env { vars: &none, units: Units::Mm }).unwrap();
        assert!(e.contains("the dimension w can't be worked out") && e.contains("unknown variable 'w'"), "{e}");
        // back at a size it can have
        assert_eq!(s.trouble(&env), None);
        // a reference dimension only measures
        for k in &mut s.constraints {
            k.dim_mut().unwrap().driven = true;
        }
        assert_eq!(s.trouble(&Env { vars: &none, units: Units::Mm }), None);
    }

    #[test]
    fn text_follows_anchor() {
        let mut s = Sketch::default();
        let a = s.add_point(DVec2::new(0.0, 0.0));
        s.texts.push(TextItem { anchor: a, text: "I".into(), height: 10.0, curves: vec![] });
        s.refresh_texts();
        let n = s.curves.len();
        assert!(n >= 1);
        s.point_mut(a).unwrap().x = 50.0;
        s.refresh_texts();
        assert_eq!(s.curves.len(), n, "outlines are replaced, not added");
        let b = s.bounds().unwrap();
        assert!(b.0.x > 45.0, "{b:?}");
    }
}

