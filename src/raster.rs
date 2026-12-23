//! The software rasteriser behind the agent's pictures (`agent::raster_look`): shaded triangles and lines
//! with a depth buffer. The picture is drawn in bands of rows, one thread to a band; within a band things are
//! drawn in the order they are given, so it comes out the same whatever the number of threads.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{DVec3, Vec3};

use crate::assembly::Pose;
use crate::kernel::BodyMesh;

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    /// RGB, row by row.
    pub px: Vec<u8>,
    pub depth: Vec<f32>,
}

/// A line between two points in the picture (z: depth); `test`: hidden behind what is nearer.
pub struct Line {
    pub a: Vec3,
    pub b: Vec3,
    pub col: [u8; 3],
    pub test: bool,
}

struct Tri {
    p: [Vec3; 3],
    col: [u8; 3],
}

/// Triangles handled at a time by a thread.
const CHUNK: usize = 16384;

fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(16)
}

/// `f(0..n)` on every core, the results in order.
fn each<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let workers = threads().min(n);
    if workers <= 1 {
        return (0..n).map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let mut all: Vec<(usize, T)> = std::thread::scope(|s| {
        let work = || {
            let mut mine = vec![];
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    return mine;
                }
                mine.push((i, f(i)));
            }
        };
        let handles: Vec<_> = (0..workers).map(|_| s.spawn(work)).collect();
        handles.into_iter().flat_map(|h| h.join().expect("drawing")).collect()
    });
    all.sort_unstable_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}

impl Canvas {
    pub fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        Canvas { w, h, px: bg.repeat(w * h), depth: vec![f32::INFINITY; w * h] }
    }

    fn band_rows(&self) -> usize {
        self.h.div_ceil(threads() * 4).max(16)
    }

    /// Run `f(band, first row, pixels, depths)` for every band.
    fn bands(&mut self, f: impl Fn(usize, usize, &mut [u8], &mut [f32]) + Sync) {
        let (w, rows) = (self.w, self.band_rows());
        let parts: Vec<_> = self.px.chunks_mut(rows * w * 3).zip(self.depth.chunks_mut(rows * w)).map(Mutex::new).collect();
        each(parts.len(), |k| {
            let mut part = parts[k].lock().unwrap();
            let (px, depth) = &mut *part;
            f(k, k * rows, px, depth);
        });
    }

    /// Draw posed meshes in their colours. `proj` takes a point to the picture, `shade` a triangle's normal
    /// (either way round) to how bright it is.
    pub fn meshes(&mut self, items: &[(&BodyMesh, Pose, [u8; 3])], proj: impl Fn(Vec3) -> Vec3 + Sync, shade: impl Fn(Vec3) -> f32 + Sync) {
        // every vertex once: where it is and where it lands
        let jobs = |len: &dyn Fn(&BodyMesh) -> usize| -> Vec<(usize, usize, usize)> {
            items.iter().enumerate().flat_map(|(k, it)| { let n = len(it.0); (0..n).step_by(CHUNK).map(move |a| (k, a, (a + CHUNK).min(n))) }).collect()
        };
        let vj = jobs(&|b| b.positions.len() / 3);
        let done = each(vj.len(), |j| {
            let (k, a, b) = vj[j];
            let (mesh, pose, _) = &items[k];
            mesh.positions[3 * a..3 * b]
                .chunks_exact(3)
                .map(|v| {
                    let p = pose.apply(DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)).as_vec3();
                    (p, proj(p))
                })
                .collect::<Vec<_>>()
        });
        let mut verts: Vec<Vec<(Vec3, Vec3)>> = items.iter().map(|it| Vec::with_capacity(it.0.positions.len() / 3)).collect();
        for (j, v) in vj.iter().zip(done) {
            verts[j.0].extend(v);
        }
        // the triangles that can cover a pixel, by the bands they reach
        let (w, h, rows) = (self.w, self.h, self.band_rows());
        let n_bands = h.div_ceil(rows);
        let tj = jobs(&|b| b.indices.len() / 3);
        let tris: Vec<(Vec<Tri>, Vec<Vec<u32>>)> = each(tj.len(), |j| {
            let (k, a, b) = tj[j];
            let base = items[k].2;
            let (mut out, mut bins) = (vec![], vec![vec![]; n_bands]);
            for t in items[k].0.indices[3 * a..3 * b].chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| verts[k][i as usize]);
                let p = [a.1, b.1, c.1];
                let Some((y0, y1)) = rows_of(&p, w, h) else { continue };
                let l = shade((b.0 - a.0).cross(c.0 - a.0).normalize_or_zero());
                for bin in &mut bins[y0 / rows..=y1 / rows] {
                    bin.push(out.len() as u32);
                }
                out.push(Tri { p, col: base.map(|v| (v as f32 * l).min(255.0) as u8) });
            }
            (out, bins)
        });
        self.bands(|k, top, px, depth| {
            for (tris, bins) in &tris {
                for &i in &bins[k] {
                    draw_tri(px, depth, w, top, &tris[i as usize]);
                }
            }
        });
    }

    pub fn lines(&mut self, lines: &[Line]) {
        let (w, h, rows) = (self.w, self.h, self.band_rows());
        let mut bins: Vec<Vec<u32>> = vec![vec![]; h.div_ceil(rows)];
        for (i, l) in lines.iter().enumerate() {
            let (y0, y1) = (l.a.y.min(l.b.y).round() - 1.0, l.a.y.max(l.b.y).round() + 1.0);
            if !(l.a.is_finite() && l.b.is_finite()) || y1 < 0.0 || y0 >= h as f32 || l.a.x.max(l.b.x) < -1.0 || l.a.x.min(l.b.x) > w as f32 {
                continue;
            }
            for b in &mut bins[y0.max(0.0) as usize / rows..=(y1 as usize).min(h - 1) / rows] {
                b.push(i as u32);
            }
        }
        self.bands(|k, top, px, depth| {
            for &i in &bins[k] {
                draw_line(px, depth, w, top, &lines[i as usize]);
            }
        });
    }
}

/// The rows a triangle can draw in; None when it has no pixel's centre in it.
fn rows_of(p: &[Vec3; 3], w: usize, h: usize) -> Option<(usize, usize)> {
    let lo = p[0].min(p[1]).min(p[2]);
    let hi = p[0].max(p[1]).max(p[2]);
    let x1 = hi.x.ceil().min(w as f32 - 1.0);
    let y1 = hi.y.ceil().min(h as f32 - 1.0);
    // (written so that a NaN is out as well)
    if !(x1 >= 0.0 && y1 >= 0.0 && lo.x.floor() <= x1 && lo.y.floor() <= y1) || area(p).abs() < 1e-9 {
        return None;
    }
    // between two rows or columns of centres, with a little to spare for rounding
    let none = |a: f32, b: f32| (a - 0.501).ceil() > (b - 0.499).floor();
    if none(lo.x, hi.x) || none(lo.y, hi.y) {
        return None;
    }
    Some((lo.y.floor().max(0.0) as usize, y1 as usize))
}

fn area(p: &[Vec3; 3]) -> f32 {
    (p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[2].x - p[0].x) * (p[1].y - p[0].y)
}

/// Draw a triangle's part in a band (`px`, `depth`: its rows, from row `top`).
fn draw_tri(px: &mut [u8], depth: &mut [f32], w: usize, top: usize, t: &Tri) {
    let p = &t.p;
    let area = area(p);
    let lo = p[0].min(p[1]).min(p[2]);
    let hi = p[0].max(p[1]).max(p[2]);
    let (minx, maxx) = (lo.x.floor().max(0.0) as usize, hi.x.ceil().min(w as f32 - 1.0) as usize);
    let miny = (lo.y.floor().max(0.0) as usize).max(top);
    let end = (hi.y.ceil().max(0.0) as usize + 1).min(top + depth.len() / w);
    for y in miny..end {
        let fy = y as f32 + 0.5;
        // where the row can meet the triangle: a long thin one covers little of its box
        let (mut x0, mut x1) = (minx, maxx);
        if maxx - minx > 8 {
            let (mut a, mut b) = (f32::INFINITY, f32::NEG_INFINITY);
            for (u, v) in [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])] {
                let (u, v) = if u.y <= v.y { (u, v) } else { (v, u) };
                let (from, to) = (fy - 0.5, fy + 0.5);
                if v.y < from || u.y > to {
                    continue;
                }
                let at = |y: f32| if v.y > u.y { u.x + (v.x - u.x) * ((y - u.y) / (v.y - u.y)).clamp(0.0, 1.0) } else { u.x };
                let (q, r) = if v.y > u.y { (at(from), at(to)) } else { (u.x, v.x) };
                a = a.min(q).min(r);
                b = b.max(q).max(r);
            }
            x0 = x0.max((a - 1.5).max(0.0) as usize);
            x1 = x1.min((b + 1.5).max(0.0) as usize);
        }
        let row = (y - top) * w;
        for x in x0..=x1 {
            let fx = x as f32 + 0.5;
            let w0 = ((p[1].x - fx) * (p[2].y - fy) - (p[2].x - fx) * (p[1].y - fy)) / area;
            let w1 = ((p[2].x - fx) * (p[0].y - fy) - (p[0].x - fx) * (p[2].y - fy)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let z = w0 * p[0].z + w1 * p[1].z + w2 * p[2].z;
            let i = row + x;
            if z < depth[i] {
                depth[i] = z;
                px[3 * i..3 * i + 3].copy_from_slice(&t.col);
            }
        }
    }
}

fn draw_line(px: &mut [u8], depth: &[f32], w: usize, top: usize, l: &Line) {
    let (a, b) = (l.a, l.b);
    let n = ((b.x - a.x).abs().max((b.y - a.y).abs()).ceil() as usize).clamp(1, 20000);
    // the steps that can be in this band
    let (mut k0, mut k1) = (0, n);
    let dy = (b.y - a.y) / n as f32;
    if dy.abs() > 1e-3 {
        let bottom = (top + depth.len() / w) as f32;
        let (s, e) = ((top as f32 - 1.0 - a.y) / dy, (bottom + 1.0 - a.y) / dy);
        k0 = (s.min(e) - 2.0).max(0.0) as usize;
        k1 = n.min((s.max(e) + 2.0).max(0.0) as usize);
    }
    for k in k0..=k1 {
        let p = a.lerp(b, k as f32 / n as f32);
        let (x, y) = (p.x.round() as i64, p.y.round() as i64 - top as i64);
        if x < 0 || y < 0 || x >= w as i64 || y >= (depth.len() / w) as i64 {
            continue;
        }
        let i = y as usize * w + x as usize;
        if !l.test || p.z <= depth[i] + 2e-5 {
            px[3 * i..3 * i + 3].copy_from_slice(&l.col);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plain way: every pixel of a triangle's box, every step of a line, one after another.
    fn plain(w: usize, h: usize, tris: &[Tri], lines: &[Line]) -> (Vec<u8>, Vec<f32>) {
        let mut c = Canvas::new(w, h, [1, 2, 3]);
        for t in tris {
            let (p, area) = (&t.p, area(&t.p));
            if area.abs() < 1e-9 {
                continue;
            }
            for y in 0..h {
                for x in 0..w {
                    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((p[1].x - fx) * (p[2].y - fy) - (p[2].x - fx) * (p[1].y - fy)) / area;
                    let w1 = ((p[2].x - fx) * (p[0].y - fy) - (p[0].x - fx) * (p[2].y - fy)) / area;
                    let w2 = 1.0 - w0 - w1;
                    let z = w0 * p[0].z + w1 * p[1].z + w2 * p[2].z;
                    let i = y * w + x;
                    if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 && z < c.depth[i] {
                        c.depth[i] = z;
                        c.px[3 * i..3 * i + 3].copy_from_slice(&t.col);
                    }
                }
            }
        }
        for l in lines {
            let n = ((l.b.x - l.a.x).abs().max((l.b.y - l.a.y).abs()).ceil() as usize).clamp(1, 20000);
            for k in 0..=n {
                let p = l.a.lerp(l.b, k as f32 / n as f32);
                let (x, y) = (p.x.round() as i64, p.y.round() as i64);
                if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 {
                    let i = y as usize * w + x as usize;
                    if !l.test || p.z <= c.depth[i] + 2e-5 {
                        c.px[3 * i..3 * i + 3].copy_from_slice(&l.col);
                    }
                }
            }
        }
        (c.px, c.depth)
    }

    /// Bands and skipped pixels change nothing: small, big, thin and equally deep triangles, partly outside
    /// the picture, and lines over them.
    #[test]
    fn the_picture_is_the_plain_one() {
        let mut seed = 7u32;
        let mut rnd = move |lo: f32, hi: f32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            lo + (hi - lo) * (seed >> 8) as f32 / (1 << 24) as f32
        };
        for (w, h) in [(300, 200), (64, 700), (40, 9)] {
            let (wf, hf) = (w as f32, h as f32);
            let mut mesh = BodyMesh::default();
            for i in 0..900u32 {
                let c = Vec3::new(rnd(-20.0, wf + 20.0), rnd(-20.0, hf + 20.0), (rnd(0.0, 6.0)).floor() / 10.0);
                let size = [0.6, 6.0, 300.0][i as usize % 3];
                let d = Vec3::new(rnd(-size, size), rnd(-size, size), 0.0);
                let e = if i % 6 == 2 { d * 0.7 + Vec3::new(rnd(-0.4, 0.4), rnd(-0.4, 0.4), 0.0) } else { Vec3::new(rnd(-size, size), rnd(-size, size), rnd(-0.1, 0.1)) };
                for p in [c, c + d, c + e] {
                    mesh.positions.extend(p.to_array());
                }
                mesh.indices.extend([3 * i, 3 * i + 1, 3 * i + 2]);
            }
            let shade = |n: Vec3| 0.4 + 0.5 * n.x.abs();
            let at = |i: u32| Vec3::from_slice(&mesh.positions[3 * i as usize..]);
            let cols = [[200, 100, 50], [10, 250, 90]];
            let pose = Pose::default();
            let items = cols.map(|c| (&mesh, pose, c));
            let tris: Vec<Tri> = cols
                .iter()
                .flat_map(|c| mesh.indices.chunks(3).map(move |t| (c, [at(t[0]), at(t[1]), at(t[2])])))
                .map(|(c, p)| {
                    let l = shade((p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero());
                    Tri { p, col: c.map(|v| (v as f32 * l).min(255.0) as u8) }
                })
                .collect();
            let mut point = || Vec3::new(rnd(-90.0, wf + 90.0), rnd(-90.0, hf + 90.0), rnd(0.0, 0.6));
            let mut lines: Vec<Line> = (0..200).map(|i| Line { a: point(), b: point(), col: [i as u8, 0, 255], test: i % 4 != 0 }).collect();
            for i in 0..20 {
                let a = point();
                lines.push(Line { a, b: a + Vec3::new(if i % 2 == 0 { 50.0 } else { 0.0 }, if i % 2 == 0 { 0.3 } else { 80.0 }, 0.0), col: [9, 9, i], test: false });
            }
            let mut c = Canvas::new(w, h, [1, 2, 3]);
            c.meshes(&items, |p| p, shade);
            c.lines(&lines);
            let (px, depth) = plain(w, h, &tris, &lines);
            assert!(px.chunks(3).any(|p| p != [1, 2, 3]));
            assert!(c.depth == depth, "depths, {w}x{h}");
            assert!(c.px == px, "pixels, {w}x{h}");
        }
    }
}
