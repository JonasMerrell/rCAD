//! Which parts of a study touch, and which only come close: parts that touch are bonded, parts with a gap
//! between them must not end up in the same elements (`fea_mesh::mesh_apart`).

use glam::DVec3;

use crate::fea::{Input, Round};
use crate::fea_mesh::Surface;
use crate::gsim::collide::{Bvh, tri_dist};

/// Parts closer than this (mm) count as touching.
pub const TOUCH: f64 = 0.01;

/// How the parts of a study lie to each other.
pub struct Contacts {
    n: usize,
    touching: Vec<bool>,
    /// Pairs that don't touch but come nearer than the `reach` asked for, with the gap between them (mm).
    pub near: Vec<(u32, u32, f64)>,
}

impl Contacts {
    pub fn touch(&self, a: u32, b: u32) -> bool {
        a == b || self.touching.get(a as usize * self.n + b as usize).copied().unwrap_or(false)
    }

    /// Parts that can be meshed as one: no two parts of a cluster are `near` each other without touching.
    /// `volume` orders the parts: the big ones first, so a thin washer or shim joins a part it touches
    /// rather than having to be resolved by elements of its own.
    pub fn clusters(&self, volume: &[f64]) -> Vec<Vec<u32>> {
        let mut order: Vec<u32> = (0..self.n as u32).collect();
        order.sort_by(|a, b| volume[*b as usize].total_cmp(&volume[*a as usize]).then(a.cmp(b)));
        let apart: std::collections::HashSet<(u32, u32)> = self.near.iter().flat_map(|(a, b, _)| [(*a, *b), (*b, *a)]).collect();
        let mut out: Vec<Vec<u32>> = vec![];
        for p in order {
            let free: Vec<usize> = (0..out.len()).filter(|c| out[*c].iter().all(|q| !apart.contains(&(p, *q)))).collect();
            match free.iter().find(|c| out[**c].iter().any(|q| self.touch(p, *q))).or(free.first()) {
                Some(c) => out[*c].push(p),
                None => out.push(vec![p]),
            }
        }
        out
    }
}

/// The triangles of a study as the contact search sees them.
struct Tris<'a> {
    input: &'a Input,
    /// A flat face's triangles with the edges it shares with a curved face moved in by the facets' error
    /// there: a hole's chords reach into it, and what lies past them is told by the curved face itself.
    /// None when nothing is left.
    flat: Vec<Option<[DVec3; 3]>>,
}

impl<'a> Tris<'a> {
    fn new(input: &'a Input) -> Tris<'a> {
        let bulge = |t: usize| input.bulge.get(t).copied().unwrap_or(0.0);
        let key = |v: DVec3| v.to_array().map(|c| (c as f32 + 0.0).to_bits());
        let edge = |t: usize, k: usize| {
            let (a, b) = (key(input.tris[t][k]), key(input.tris[t][(k + 1) % 3]));
            (input.body[t], a.min(b), a.max(b))
        };
        let mut rims: std::collections::HashMap<_, f64> = Default::default();
        for t in (0..input.tris.len()).filter(|t| bulge(*t) > 0.0) {
            for k in 0..3 {
                let e = rims.entry(edge(t, k)).or_default();
                *e = e.max(bulge(t));
            }
        }
        let flat = (0..input.tris.len())
            .map(|t| {
                let v = input.tris[t];
                if rims.is_empty() || bulge(t) > 0.0 {
                    return Some(v);
                }
                // how far in from each edge (k to k + 1), as a share of the height over it
                let area = (v[1] - v[0]).cross(v[2] - v[0]).length();
                let m: [f64; 3] = std::array::from_fn(|k| rims.get(&edge(t, k)).map_or(0.0, |s| s * v[k].distance(v[(k + 1) % 3]) / area.max(1e-12)));
                if m == [0.0; 3] {
                    return Some(v);
                }
                let sum: f64 = m.iter().sum();
                // (the corner over edge k is k + 2)
                (sum < 1.0).then(|| std::array::from_fn(|i| (0..3).map(|k| v[(k + 2) % 3] * if (k + 2) % 3 == i { 1.0 - sum + m[k] } else { m[k] }).sum()))
            })
            .collect();
        Tris { input, flat }
    }

    /// The distance between two triangles of different parts, allowing for facets that only stand in for a
    /// curved face: a shaft's facets cut into those of the bore round it, and stop short of a plate it lies on.
    fn gap(&self, a: usize, b: usize) -> f64 {
        let input = self.input;
        let (Some(ta), Some(tb)) = (&self.flat[a], &self.flat[b]) else { return f64::INFINITY };
        let d = tri_dist(ta, tb).0;
        let bulge = |t: usize| input.bulge.get(t).copied().unwrap_or(0.0);
        let slack = bulge(a) + bulge(b);
        if slack <= 1e-6 {
            return d;
        }
        let round = |t: usize| input.round.get(input.face[t] as usize).copied().flatten();
        let e = match (round(a), round(b)) {
            (Some(x), Some(y)) if x.dir.cross(y.dir).length() < 1e-6 => {
                let off = across(&x, y.at).length();
                (off - x.radius - y.radius).max((x.radius - y.radius).abs() - off).max(0.0).max(along(x.dir, ta, tb))
            }
            (Some(x), None) if bulge(b) <= 0.0 => round_flat(&x, tb).max(along(x.dir, ta, tb)),
            (None, Some(y)) if bulge(a) <= 0.0 => round_flat(&y, ta).max(along(y.dir, ta, tb)),
            // other curved faces: a gap smaller than the facets' error can't be told from none
            _ => return (d - slack).max(0.0),
        };
        // (the cylinders are taken as going all the way round and on for ever: not where this triangle is far off)
        if d <= e + slack { e } else { d }
    }
}

/// From a cylinder's axis to a point.
fn across(r: &Round, p: DVec3) -> DVec3 {
    let v = p - r.at;
    v - r.dir * v.dot(r.dir)
}

/// How far apart two triangles are along `dir`.
fn along(dir: DVec3, a: &[DVec3; 3], b: &[DVec3; 3]) -> f64 {
    let range = |t: &[DVec3; 3]| t.iter().map(|v| v.dot(dir)).fold((f64::INFINITY, f64::NEG_INFINITY), |r, x| (r.0.min(x), r.1.max(x)));
    let (a, b) = (range(a), range(b));
    (b.0 - a.1).max(a.0 - b.1).max(0.0)
}

/// The distance from a cylinder (without ends) to a flat triangle, outside it or inside it.
fn round_flat(r: &Round, t: &[DVec3; 3]) -> f64 {
    // seen along the axis: a circle and a triangle (or a line)
    let v = t.map(|p| across(r, p));
    let far = v.iter().map(|p| p.length()).fold(0.0, f64::max);
    if far < r.radius {
        return r.radius - far;
    }
    let side: [f64; 3] = std::array::from_fn(|k| v[k].cross(v[(k + 1) % 3]).dot(r.dir));
    let area: f64 = side.iter().sum();
    if area.abs() > 1e-9 && side.iter().all(|s| s * area >= 0.0) {
        return 0.0;
    }
    let near = (0..3)
        .map(|k| {
            let (a, d) = (v[k], v[(k + 1) % 3] - v[k]);
            let l = d.length_squared();
            (a + d * if l > 0.0 { (-a.dot(d) / l).clamp(0.0, 1.0) } else { 0.0 }).length()
        })
        .fold(f64::INFINITY, f64::min);
    (near - r.radius).max(0.0)
}

struct Part {
    lo: DVec3,
    hi: DVec3,
    tris: Vec<u32>,
    slack: f64,
    tree: std::cell::OnceCell<Bvh>,
}

impl Part {
    fn tree(&self, input: &Input) -> &Bvh {
        // the tree keeps each triangle's number where it has room for a part's
        self.tree.get_or_init(|| Bvh::new(self.tris.iter().map(|t| input.tris[*t as usize]).collect(), self.tris.clone()))
    }
}

fn parts(input: &Input) -> Vec<Part> {
    let n = input.body.iter().map(|b| *b as usize + 1).max().unwrap_or(0);
    let mut out: Vec<Part> = (0..n).map(|_| Part { lo: DVec3::splat(f64::INFINITY), hi: DVec3::splat(f64::NEG_INFINITY), tris: vec![], slack: 0.0, tree: Default::default() }).collect();
    for (i, (t, b)) in input.tris.iter().zip(&input.body).enumerate() {
        let p = &mut out[*b as usize];
        for v in t {
            (p.lo, p.hi) = (p.lo.min(*v), p.hi.max(*v));
        }
        p.tris.push(i as u32);
        p.slack = p.slack.max(input.bulge.get(i).copied().unwrap_or(0.0));
    }
    out
}

/// The gap between two parts if it is under `reach` (0 where one lies inside the other's solid). Looks no
/// further once they are found to touch.
fn gap(tris: &Tris, surf: &Surface, parts: &[Part], a: usize, b: usize, reach: f64) -> Option<f64> {
    let input = tris.input;
    let (p, q) = (&parts[a], &parts[b]);
    let slack = p.slack + q.slack;
    let apart = (q.lo - p.hi).max(p.lo - q.hi).max(DVec3::ZERO).length();
    if p.tris.is_empty() || q.tris.is_empty() || apart - slack > reach {
        return None;
    }
    let d = p.tree(input).nearest(q.tree(input), reach, slack, TOUCH, &|i, j| tris.gap(i as usize, j as usize));
    if d.is_some_and(|d| d <= TOUCH) {
        return d;
    }
    // (many points, all of them: a shaft's corners can lie within the facets of the bore round it)
    let inside = |x: &Part, y: &Part, body: usize| {
        let within = |t: &u32| {
            let v = input.tris[*t as usize];
            surf.inside_of((v[0] + v[1] + v[2]) / 3.0, Some(body as u32)) && surf.inside_of(v[0], Some(body as u32))
        };
        x.lo.cmpge(y.lo).all() && x.hi.cmple(y.hi).all() && x.tris.iter().step_by(x.tris.len() / 200 + 1).all(within)
    };
    if inside(p, q, b) || inside(q, p, a) { Some(0.0) } else { d }
}

/// How the parts of a study lie to each other, looking `reach` mm away from each.
pub fn contacts(input: &Input, surf: &Surface, reach: f64) -> Contacts {
    let (parts, tris) = (parts(input), Tris::new(input));
    let n = parts.len();
    let mut out = Contacts { n, touching: vec![false; n * n], near: vec![] };
    for a in 0..n {
        for b in a + 1..n {
            match gap(&tris, surf, &parts, a, b, reach) {
                Some(d) if d <= TOUCH => (out.touching[a * n + b], out.touching[b * n + a]) = (true, true),
                Some(d) => out.near.push((a as u32, b as u32, d)),
                None => {}
            }
        }
    }
    out
}

/// The gap (mm) from the part nearest `p`, and everything bonded to it, to the closest other part.
pub fn gap_round(input: &Input, surf: &Surface, p: DVec3) -> Option<f64> {
    let me = surf.body[surf.closest(p)?.1];
    let c = contacts(input, surf, TOUCH);
    let mut joined = vec![me];
    let mut k = 0;
    while k < joined.len() {
        joined.extend((0..c.n as u32).filter(|b| c.touch(joined[k], *b) && !joined.contains(b)).collect::<Vec<u32>>());
        k += 1;
    }
    let (parts, tris) = (parts(input), Tris::new(input));
    let mut best: Option<f64> = None;
    for a in &joined {
        for b in (0..c.n as u32).filter(|b| !joined.contains(b)) {
            if let Some(d) = gap(&tris, surf, &parts, *a as usize, b as usize, best.unwrap_or(f64::INFINITY)) {
                best = Some(d);
            }
        }
    }
    best
}
