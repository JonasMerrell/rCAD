//! Wires and ribbon cables (the Wire feature): a centreline through points, made of straight
//! runs joined by circular bends, so each conductor can be built exactly from cylinders and torus
//! sections. A ribbon's conductors are offsets of the centreline carried along with it (parallel
//! transport), which turns every offset of a bend into a bend about the same axis.

use glam::{DQuat, DVec3};

/// One piece of a centreline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    Line {
        a: DVec3,
        b: DVec3,
    },
    /// A circular bend starting at `start`, turning `angle` radians about the line through
    /// `centre` along `axis` (right-handed). `radius` is the centreline's.
    Bend {
        centre: DVec3,
        axis: DVec3,
        start: DVec3,
        angle: f64,
        radius: f64,
    },
}

impl Piece {
    pub fn length(&self) -> f64 {
        match self {
            Piece::Line { a, b } => (*b - *a).length(),
            Piece::Bend { angle, radius, .. } => angle * radius,
        }
    }
    /// Direction of travel at the start.
    pub fn tangent(&self) -> DVec3 {
        match self {
            Piece::Line { a, b } => (*b - *a).normalize(),
            Piece::Bend { centre, axis, start, .. } => axis.cross(*start - *centre).normalize(),
        }
    }
}

/// Drops points closer than a micrometre to the one before.
fn distinct(points: &[DVec3]) -> Vec<DVec3> {
    let mut out: Vec<DVec3> = vec![];
    for p in points {
        if out.last().is_none_or(|q| (*p - *q).length() > 1e-3) {
            out.push(*p);
        }
    }
    out
}

/// The centreline through `points` with every corner rounded to `bend` (centreline radius). A
/// corner whose runs are too short for that gets the largest radius that fits; one that can't
/// get at least `min_bend` is an error, as is a wire that turns straight back.
pub fn plan(points: &[DVec3], bend: f64, min_bend: f64) -> Result<Vec<Piece>, String> {
    let p = distinct(points);
    if p.len() < 2 {
        return Err("a wire needs two or more points".into());
    }
    let n = p.len();
    let dirs: Vec<DVec3> = (0..n - 1).map(|i| (p[i + 1] - p[i]).normalize()).collect();
    let lens: Vec<f64> = (0..n - 1).map(|i| (p[i + 1] - p[i]).length()).collect();
    // turn angle and the tangent length each corner wants
    let mut theta = vec![0.0; n];
    let mut t = vec![0.0; n];
    for i in 1..n - 1 {
        let c = dirs[i - 1].dot(dirs[i]).clamp(-1.0, 1.0);
        let th = c.acos();
        if th > std::f64::consts::PI - 1e-3 {
            return Err(format!("the wire turns straight back at point {}", i + 1));
        }
        if th > 1e-7 {
            theta[i] = th;
            t[i] = bend * (th / 2.0).tan();
        }
    }
    // shrink corners that don't fit on their runs (both ends of a run share it)
    let mut scale = vec![1.0f64; n];
    for j in 0..n - 1 {
        let need = t[j] + t[j + 1];
        if need > lens[j] {
            let s = lens[j] / need;
            scale[j] = scale[j].min(s);
            scale[j + 1] = scale[j + 1].min(s);
        }
    }
    let mut pieces = vec![];
    let mut cur = p[0];
    for i in 1..n - 1 {
        if theta[i] == 0.0 {
            continue;
        }
        let ti = t[i] * scale[i];
        let r = ti / (theta[i] / 2.0).tan();
        if r < min_bend - 1e-9 {
            return Err(format!(
                "the corner at point {} only has room for a {:.2} mm bend radius, less than the wire allows ({:.2} mm): move the points apart or add one to soften the corner",
                i + 1,
                r,
                min_bend
            ));
        }
        let a = p[i] - dirs[i - 1] * ti;
        let b = p[i] + dirs[i] * ti;
        if (a - cur).length() > 1e-6 {
            pieces.push(Piece::Line { a: cur, b: a });
        }
        let axis = dirs[i - 1].cross(dirs[i]).normalize();
        let centre = a + axis.cross(dirs[i - 1]) * r;
        pieces.push(Piece::Bend { centre, axis, start: a, angle: theta[i], radius: r });
        cur = b;
    }
    if (p[n - 1] - cur).length() > 1e-6 {
        pieces.push(Piece::Line { a: cur, b: p[n - 1] });
    }
    Ok(pieces)
}

/// The ribbon's sideways direction at the start of each piece: `side` at the start, turned with
/// every bend.
pub fn sides(pieces: &[Piece], side: DVec3) -> Vec<DVec3> {
    let mut w = side;
    pieces
        .iter()
        .map(|pc| {
            let here = w;
            if let Piece::Bend { axis, angle, .. } = pc {
                w = DQuat::from_axis_angle(*axis, *angle) * w;
            }
            here
        })
        .collect()
}

/// The sideways direction of a ribbon that lies flat on a plane with normal `lay` and starts
/// along `tangent`.
pub fn start_side(tangent: DVec3, lay: DVec3) -> DVec3 {
    let w = tangent.cross(lay);
    if w.length() > 1e-6 {
        return w.normalize();
    }
    // the wire starts straight off the plane: any sideways direction does
    let any = if tangent.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    tangent.cross(any).normalize()
}

/// Offsets of `count` conductors `pitch` apart, centred on the centreline.
pub fn offsets(count: usize, pitch: f64) -> Vec<f64> {
    (0..count).map(|k| (k as f64 - (count as f64 - 1.0) / 2.0) * pitch).collect()
}

/// Checks that no conductor's bend is tighter than the conductor itself (radius `r`); the
/// offset conductors of a ribbon bent within its own plane come closest to the axis.
pub fn check_bends(pieces: &[Piece], sides: &[DVec3], offsets: &[f64], r: f64) -> Result<(), String> {
    for (pc, w) in pieces.iter().zip(sides) {
        let Piece::Bend { centre, axis, start, .. } = pc else { continue };
        for o in offsets {
            let v = *start + *w * *o - *centre;
            let d = (v - *axis * v.dot(*axis)).length();
            if d < r + 1e-3 {
                return Err(format!(
                    "a bend is too tight for this ribbon ({d:.2} mm from the inner conductor to the bend's axis): raise bend_radius, or lay the ribbon so it bends across its width"
                ));
            }
        }
    }
    Ok(())
}

/// Length of the centreline.
pub fn length(pieces: &[Piece]) -> f64 {
    pieces.iter().map(|p| p.length()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: DVec3, b: DVec3) -> bool {
        (a - b).length() < 1e-9
    }

    #[test]
    fn right_angle_corner() {
        let pts = [DVec3::ZERO, DVec3::new(10.0, 0.0, 0.0), DVec3::new(10.0, 10.0, 0.0)];
        let p = plan(&pts, 2.0, 0.5).unwrap();
        assert_eq!(p.len(), 3);
        assert!(matches!(p[0], Piece::Line { b, .. } if close(b, DVec3::new(8.0, 0.0, 0.0))));
        match p[1] {
            Piece::Bend { centre, axis, angle, radius, .. } => {
                assert!(close(centre, DVec3::new(8.0, 2.0, 0.0)));
                assert!(close(axis, DVec3::Z));
                assert!((angle - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
                assert!((radius - 2.0).abs() < 1e-12);
            }
            _ => panic!(),
        }
        assert!(matches!(p[2], Piece::Line { a, b } if close(a, DVec3::new(10.0, 2.0, 0.0)) && close(b, pts[2])));
        // 8 + quarter circle + 8
        assert!((length(&p) - (16.0 + std::f64::consts::PI)).abs() < 1e-9);
        // the bend leaves along the next run
        assert!(close(p[2].tangent(), DVec3::Y));
    }

    #[test]
    fn short_runs_shrink_the_bend() {
        let pts = [DVec3::ZERO, DVec3::new(1.0, 0.0, 0.0), DVec3::new(1.0, 10.0, 0.0)];
        let p = plan(&pts, 5.0, 0.5).unwrap();
        let Piece::Bend { radius, .. } = p[0] else { panic!("{p:?}") };
        assert!((radius - 1.0).abs() < 1e-9);
        assert!(plan(&pts, 5.0, 1.5).is_err());
    }

    #[test]
    fn straight_back_and_too_few_points() {
        assert!(plan(&[DVec3::ZERO, DVec3::X, DVec3::ZERO], 1.0, 0.1).is_err());
        assert!(plan(&[DVec3::ZERO, DVec3::ZERO], 1.0, 0.1).is_err());
        // a point in line adds no bend
        let p = plan(&[DVec3::ZERO, DVec3::X, DVec3::X * 3.0], 1.0, 0.1).unwrap();
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn ribbon_sides_follow_the_bends() {
        let pts = [DVec3::ZERO, DVec3::new(10.0, 0.0, 0.0), DVec3::new(10.0, 0.0, 10.0)];
        let p = plan(&pts, 3.0, 0.5).unwrap();
        let w0 = start_side(DVec3::X, DVec3::Z);
        assert!(close(w0, DVec3::new(0.0, -1.0, 0.0)));
        let s = sides(&p, w0);
        // bending up about -Y keeps the sideways direction
        assert!(close(s[2], w0));
        assert!(check_bends(&p, &s, &offsets(3, 1.5), 0.7).is_ok());
        // the same ribbon bent within its plane: the inner conductor is too tight
        let flat = [DVec3::ZERO, DVec3::new(10.0, 0.0, 0.0), DVec3::new(10.0, 10.0, 0.0)];
        let p = plan(&flat, 1.5, 0.5).unwrap();
        let s = sides(&p, start_side(DVec3::X, DVec3::Z));
        assert!(check_bends(&p, &s, &offsets(3, 1.5), 0.7).is_err());
    }
}
