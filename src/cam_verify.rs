//! The post's safety stamp and its check: a program goes out only when rCAD's stock simulation of the very
//! toolpaths in it finds nothing wrong (`export_gcode`), and says so in its header with a hash of those
//! toolpaths; `verify_gcode` reads a program back (as posted, or after it was edited: pauses, dwells added),
//! simulates its moves against the setup and checks the stamp.

use crate::cam::{Cam, ToolKind};
use crate::cam_paths::{Move, Toolpath};
use glam::DVec3;

/// What the stamp line starts with when the simulation was clean.
pub const OK: &str = "(SIM OK:";
/// And when the program was written anyway (`allow_problems`).
pub const UNSAFE: &str = "(UNSAFE:";

/// A hash of the toolpaths' moves (FNV-1a over their exact values), tying a program to the toolpaths that
/// were simulated.
pub fn toolpath_hash(paths: &[Toolpath]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= *x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for tp in paths {
        eat(&tp.op.to_le_bytes());
        eat(&tp.tool.to_le_bytes());
        for m in &tp.moves {
            match *m {
                Move::Rapid(p) => {
                    eat(&[0]);
                    p.iter().for_each(|v| eat(&v.to_bits().to_le_bytes()));
                }
                Move::Feed(p, f) => {
                    eat(&[1]);
                    p.iter().for_each(|v| eat(&v.to_bits().to_le_bytes()));
                    eat(&f.to_bits().to_le_bytes());
                }
                Move::Tap { z, r, pitch } => {
                    eat(&[2]);
                    [z, r, pitch].iter().for_each(|v| eat(&v.to_bits().to_le_bytes()));
                }
                Move::Dwell(s) => {
                    eat(&[3]);
                    eat(&s.to_bits().to_le_bytes());
                }
            }
        }
    }
    h
}

/// The stamp line for a program whose simulation found `problems` problems.
pub fn stamp(problems: usize, hash: u64) -> String {
    if problems == 0 {
        format!("{OK} 0 problems in rCAD's stock simulation of these toolpaths, hash {hash:016x})")
    } else {
        format!("{UNSAFE} {problems} SIM PROBLEMS in rCAD's stock simulation of these toolpaths [rapids into stock, gouges, crashes or overloads] - DO NOT RUN, hash {hash:016x})")
    }
}

/// Whether a program may be written: with no problems, at `path` with the SIM OK stamp; with problems, not at
/// all (the error says what the simulation found), or with `allow` at `<name>.UNSAFE.<ext>` with the UNSAFE
/// stamp. Gives the path to write and the stamp line.
pub fn gate(problems: usize, first: &[String], allow: bool, path: &str, hash: u64) -> Result<(String, String), String> {
    if problems == 0 {
        return Ok((path.to_string(), stamp(0, hash)));
    }
    if !allow {
        return Err(format!(
            "not exported: rCAD's simulation of these toolpaths finds {problems} problem(s): {}. Fix them; or, only to look at it, export with allow_problems: true, which writes an UNSAFE copy",
            first.join("; ")
        ));
    }
    Ok((unsafe_path(path), stamp(problems, hash)))
}

/// The program with its stamp as the second line (after the title).
pub fn stamped(text: &str, line: &str) -> String {
    // (Fanuc: under the program number, which has to come right after the %)
    let first = if text.starts_with("%\n") { 2 } else { 0 };
    match text[first..].find('\n').map(|i| i + first) {
        Some(i) => format!("{}\n{line}\n{}", &text[..i], &text[i + 1..]),
        None => format!("{text}\n{line}\n"),
    }
}

/// `prog.nc` -> `prog.UNSAFE.nc`.
pub fn unsafe_path(path: &str) -> String {
    let p = std::path::Path::new(path);
    if p.file_name().map(|n| n.to_string_lossy().contains(".UNSAFE")).unwrap_or(false) {
        return path.to_string();
    }
    match (p.file_stem(), p.extension()) {
        (Some(s), Some(e)) => p.with_file_name(format!("{}.UNSAFE.{}", s.to_string_lossy(), e.to_string_lossy())).display().to_string(),
        _ => format!("{path}.UNSAFE"),
    }
}

/// The stamp in a program: clean or not, and the hash.
pub fn read_stamp(text: &str) -> Option<(bool, Option<u64>)> {
    for l in text.lines().take(40) {
        let l = l.trim();
        let ok = l.starts_with(OK);
        if ok || l.starts_with(UNSAFE) {
            let hash = l.rsplit("hash ").next().and_then(|h| u64::from_str_radix(h.trim_end_matches(')').trim(), 16).ok());
            return Some((ok, hash));
        }
    }
    None
}

/// What a program read back says: its toolpaths (setup coordinates), the line (from 1) each move was read from
/// (the moves of all toolpaths in order: a simulation of them has a problem at move `step` on line `lines[step]`),
/// and what is wrong with the program besides its moves (line, what): the spindle stopped in a cut, another tool's
/// length offset, no end.
#[derive(Debug, Default)]
pub struct Read {
    pub paths: Vec<Toolpath>,
    pub lines: Vec<usize>,
    pub problems: Vec<(usize, String)>,
    /// Where the program leaves the tool (setup coordinates).
    pub end: DVec3,
}

/// A program read back as toolpaths in setup coordinates (work coordinates + `origin`), one per operation
/// (its `(name - Kind)` comment) and tool (`T<n> M6`, or the GRBL post's `(load T<n> ...)` and `(change to
/// T<n> ...)`). `G53 G0 Z0` and `G91 G28 Z0` (the machine's top) go to `safe` (setup Z).
/// Arcs (G2/G3, centre from I/J relative to the start, XY plane) become short lines. Anything that would make the
/// machine go somewhere else than read here (inches, another work offset, incremental moves, canned cycles other
/// than tapping, G92, subprograms, ...) is refused.
#[cfg(test)]
pub fn parse(text: &str, cam: &Cam, origin: DVec3, safe: f64) -> Result<Vec<Toolpath>, String> {
    parse_lines(text, cam, origin, safe).map(|r| r.paths)
}

/// `parse`, with the moves' lines and the program's own problems.
pub fn parse_lines(text: &str, cam: &Cam, origin: DVec3, safe: f64) -> Result<Read, String> {
    parse_with(text, cam, origin, safe, None, None)
}

/// `parse_lines` of a stretch of a program that starts with the tool at `start` (setup coordinates): where the
/// stretch before it, in another station's work offset, left it.
pub fn parse_from(text: &str, cam: &Cam, origin: DVec3, safe: f64, start: Option<DVec3>) -> Result<Read, String> {
    parse_with(text, cam, origin, safe, None, start)
}

/// `parse_lines`, with each arc cut into lines no further than `sag` mm from it (the high-detail simulation reads
/// the program at micrometres; `parse` steps arcs 0.1 mm along).
pub fn parse_fine(text: &str, cam: &Cam, origin: DVec3, safe: f64, sag: f64) -> Result<Read, String> {
    parse_with(text, cam, origin, safe, Some(sag), None)
}

/// The tool number in a manual tool change's comment (posts without T words, e.g. GRBL): "load T1: D6 flat
/// end mill ..." or "change to T2: ...".
pub fn manual_change(comment: &str) -> Option<u32> {
    let c = comment.trim_start();
    let t = c.strip_prefix("load T").or_else(|| c.strip_prefix("change to T"))?;
    let digits: String = t.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if !t[digits.len()..].starts_with(':') {
        return None;
    }
    digits.parse().ok()
}

/// Whether a program ends (M30 or M2): one cut short in copying stops wherever its last line leaves the tool.
pub fn ends(text: &str) -> bool {
    text.lines().any(|l| words_of(&code_of(l)).is_ok_and(|w| w.iter().any(|w| w.0 == 'M' && (w.1 == 30.0 || w.1 == 2.0))))
}

/// The words of a line that set the state later moves run in (tool length offset, spindle, absolute or
/// incremental, feed), without its moves: what a stretch of a program starts from.
pub fn state_words(line: &str) -> Option<String> {
    let w = words_of(&code_of(line)).ok()?;
    let keep: Vec<String> = w
        .iter()
        .filter(|(l, v)| match l {
            'G' => [43.0, 49.0, 90.0, 91.0].contains(v),
            'M' => [3.0, 4.0, 5.0].contains(v),
            'S' | 'H' | 'F' => true,
            _ => false,
        })
        .map(|(l, v)| format!("{l}{v}"))
        .collect();
    (!keep.is_empty()).then(|| keep.join(" "))
}

/// What the simulation of one setup can't see but the machine would crash on: two different tools with one
/// number (the program never changes from the one to the other, and measures or offsets only one of them),
/// and tools that cut with the spindle at 0 rpm. `stations`: each setup of the program and its toolpaths.
pub fn tool_problems(stations: &[(&Cam, &[Toolpath])]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut seen: Vec<(&str, &crate::cam::Tool)> = vec![];
    for (c, paths) in stations {
        for tp in paths.iter().filter(|p| !p.moves.is_empty()) {
            if let Some(t) = c.path_tool(tp.op, tp.tool) {
                let stopped = format!("T{} ({}) has no spindle speed: it would cut with the spindle stopped", t.number, t.describe());
                if t.kind != ToolKind::Probe && !(c.spindle_rpm(&t).round() > 0.0) && !out.contains(&stopped) {
                    out.push(stopped);
                }
            }
            let Some(t) = c.tool(tp.tool) else { continue };
            if seen.iter().any(|s| std::ptr::eq(s.1, t)) {
                continue;
            }
            if let Some((n, o)) = seen.iter().find(|s| s.1.number == t.number) {
                let place = |a: &str| if stations.len() > 1 { format!(" in {a}") } else { String::new() };
                if !crate::cam_sheet::same_tool(o, t) {
                    out.push(format!("T{} is {}{} and {}{}: give them their own numbers, the program can't change between them", t.number, o.describe(), place(n), t.describe(), place(&c.name)));
                } else if (o.stickout - t.stickout).abs() > 0.5 {
                    out.push(format!(
                        "T{} sticks out {} mm{} and {} mm{}: it is one tool in the machine, simulated at two lengths",
                        t.number,
                        crate::cam_post::num(o.stickout),
                        place(n),
                        crate::cam_post::num(t.stickout),
                        place(&c.name)
                    ));
                }
            }
            seen.push((&c.name, t));
        }
    }
    out
}

/// A line's code without its comments, upper case.
pub(crate) fn code_of(line: &str) -> String {
    let mut code = String::new();
    // comments don't nest: the first ) ends one
    let mut comment = false;
    for ch in line.trim().chars() {
        match ch {
            '(' => comment = true,
            ')' => comment = false,
            ';' if !comment => break,
            _ if !comment => code.push(ch.to_ascii_uppercase()),
            _ => {}
        }
    }
    code
}

/// The words of a line of code; the error names one that isn't a letter and a number.
pub(crate) fn words_of(code: &str) -> Result<Vec<(char, f64)>, String> {
    let c: Vec<char> = code.chars().collect();
    let mut words = vec![];
    let mut i = 0;
    while i < c.len() {
        if !c[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < c.len() && c[j] == ' ' {
            j += 1;
        }
        let s = j;
        while j < c.len() && (c[j].is_ascii_digit() || matches!(c[j], '.' | '-' | '+')) {
            j += 1;
        }
        let v: f64 = c[s..j].iter().collect::<String>().parse().map_err(|_| format!("can't read '{}'", c[i..j].iter().collect::<String>()))?;
        words.push((c[i], v));
        i = j;
    }
    Ok(words)
}

/// How far a program's arc may end from the circle it started on, mm: more, and controllers refuse the arc.
const ARC_END_TOL: f64 = 0.01;

fn parse_with(text: &str, cam: &Cam, origin: DVec3, safe: f64, sag: Option<f64>, start: Option<DVec3>) -> Result<Read, String> {
    let mut paths: Vec<Toolpath> = vec![];
    let mut lines: Vec<Vec<usize>> = vec![];
    let mut problems: Vec<(usize, String)> = vec![];
    // each thing once per operation: a stopped spindle is one problem, not one per move
    let mut said: Vec<(u64, &'static str)> = vec![];
    let mut problem = |line: usize, op: u64, key: &'static str, what: String| {
        if !said.contains(&(op, key)) {
            said.push((op, key));
            problems.push((line, what));
        }
    };
    let mut pos = start.map(|s| s - origin).unwrap_or(DVec3::new(0.0, 0.0, safe - origin.z));
    let (mut motion, mut feed, mut tool, mut op) = (0u8, None::<f64>, 0u64, 0u64);
    // the modal state the moves depend on: the work offset in force (G54 at the start), incremental moves, the
    // T word waiting for its M6, the spindle (+1 M3, -1 M4, 0 stopped) and its speed, the length offset (H)
    let (mut wcs, mut incremental) = (1u8, false);
    let (mut number, mut waiting) = (None::<f64>, None::<f64>);
    let (mut spindle, mut rpm, mut length) = (0i8, 0.0f64, None::<f64>);
    // changed by hand, as the GRBL post does it (no M6, no length offsets)
    let mut by_hand = false;
    // posts that pick up each tool's length offset after its M6 (the others measure it, or have none)
    let offsets = matches!(cam.post.as_str(), "linuxcnc" | "fanuc" | "haas" | "mach3" | "mach4") && cam.probe.mode == "off" && cam.post_text.tool_change.trim().is_empty();
    let cur = |paths: &mut Vec<Toolpath>, op: u64, tool: u64| -> usize {
        if paths.last().map(|p| p.op != op || p.tool != tool).unwrap_or(true) {
            paths.push(Toolpath { op, tool, ..Default::default() });
        }
        paths.len() - 1
    };
    // as the post writes them in its comments
    let ops: Vec<(String, u64)> = cam.ops.iter().map(|o| (format!("{} - {}", crate::cam_post::ascii(&o.name), o.kind.label()), o.id)).collect();
    let mut ops_seen: Vec<u64> = vec![];
    for (n, raw) in text.lines().enumerate() {
        let n1 = n + 1;
        let bad = |what: String| Err(format!("line {n1}: {what}"));
        let line = raw.trim();
        // a whole-line comment naming an operation: "(Rough the slots - Pocket)"
        if let Some(c) = line.strip_prefix('(').and_then(|c| c.strip_suffix(')')) {
            if let Some(t) = manual_change(c) {
                tool = cam.tools.iter().find(|x| x.number == t).map(|x| x.id).unwrap_or(0);
                (number, spindle, by_hand) = (Some(t as f64), 0, true);
                continue;
            }
            // of two operations with the same name, the one that hasn't come yet
            let named = || ops.iter().filter(|(o, _)| o == c.trim());
            if let Some((_, id)) = named().find(|(_, id)| !ops_seen.contains(id)).or_else(|| named().last()) {
                op = *id;
                ops_seen.push(op);
            }
            continue;
        }
        let code = code_of(line);
        if code.is_empty() || code.starts_with('%') {
            continue;
        }
        let words = words_of(&code).map_err(|e| format!("line {n1}: {e}"))?;
        let get = |l: char| words.iter().find(|w| w.0 == l).map(|w| w.1);
        let g: Vec<f64> = words.iter().filter(|w| w.0 == 'G').map(|w| w.1).collect();
        let has = |v: f64| g.contains(&v);
        let m = |v: f64| words.iter().any(|w| w.0 == 'M' && w.1 == v);
        // what would move the machine other than as read here
        for &v in &g {
            let why = match v {
                20.0 => "inches (G20) aren't read back",
                18.0 | 19.0 => "arcs outside the XY plane (G18, G19) aren't read back",
                90.1 => "absolute arc centres (G90.1) aren't read back",
                31.0 | 38.2 | 38.3 | 38.4 | 38.5 => "where a probing move stops isn't known, so a program that probes can't be read back",
                0.0 | 1.0 | 2.0 | 3.0 | 4.0 | 17.0 | 21.0 | 28.0 | 33.1 | 40.0 | 43.0 | 49.0 | 53.0 | 54.0 | 55.0 | 56.0 | 57.0 | 58.0 | 59.0 | 61.0 | 61.1 | 64.0 | 80.0 | 84.0 | 90.0 | 91.0 | 91.1 | 94.0
                | 98.0 | 99.0 => continue,
                _ => "it isn't read back, and the moves after it may go somewhere else",
            };
            return bad(format!("G{}: {why}", crate::cam_post::num(v)));
        }
        if m(97.0) || m(98.0) || m(99.0) {
            return bad("subprograms aren't read back".into());
        }
        if has(90.0) {
            incremental = false;
        }
        if has(91.0) {
            incremental = true;
        }
        if let Some(v) = g.iter().find(|v| (54.0..=59.0).contains(*v)) {
            wcs = (*v - 53.0) as u8;
        }
        if let Some(t) = get('T') {
            waiting = Some(t);
        }
        if m(6.0) {
            let Some(t) = waiting else { return bad("M6 without a tool number".into()) };
            tool = cam.tools.iter().find(|x| x.number as f64 == t).map(|x| x.id).unwrap_or(0);
            (number, spindle, length, by_hand) = (Some(t), 0, None, false);
        }
        if has(49.0) {
            length = None;
        }
        if has(43.0) {
            length = get('H').or(number);
            if let (Some(h), Some(t)) = (length, number) {
                if h != t {
                    problem(n1, op, "length", format!("tool length offset H{} with T{} in the spindle", crate::cam_post::num(h), crate::cam_post::num(t)));
                }
            }
        }
        if let Some(s) = get('S') {
            rpm = s;
        }
        if m(3.0) {
            spindle = 1;
        }
        if m(4.0) {
            spindle = -1;
        }
        if m(5.0) {
            spindle = 0;
        }
        if let Some(f) = get('F') {
            feed = Some(f);
        }
        // up to the machine's top, straight up (its X and Y in machine coordinates aren't followed)
        let top = if has(28.0) {
            if !incremental || words.iter().any(|w| matches!(w.0, 'X' | 'Y' | 'Z') && w.1 != 0.0) {
                return bad("G28 is only read back as G91 G28 Z0".into());
            }
            Some(get('Z').is_some())
        } else if has(53.0) {
            if get('Z').is_some_and(|z| z != 0.0) {
                return bad("a machine height (G53 Z) other than Z0 can't be placed over the work".into());
            }
            Some(get('Z').is_some())
        } else {
            None
        };
        if let Some(up) = top {
            if up {
                pos.z = safe - origin.z;
                // before the first tool there is nothing to simulate
                if tool != 0 {
                    let k = cur(&mut paths, op, tool);
                    paths[k].moves.push(Move::Rapid((pos + origin).to_array()));
                    lines.resize(paths.len(), vec![]);
                    lines[k].push(n1);
                }
            }
            continue;
        }
        if has(4.0) {
            continue;
        }
        let cycle = g.iter().copied().find(|v| *v == 84.0 || *v == 33.1);
        for &v in &g {
            match v {
                0.0 => motion = 0,
                1.0 => motion = 1,
                2.0 => motion = 2,
                3.0 => motion = 3,
                _ => {}
            }
        }
        let axes = words.iter().any(|w| matches!(w.0, 'X' | 'Y' | 'Z' | 'I' | 'J' | 'R'));
        if axes && incremental {
            return bad("incremental moves (G91) aren't read back".into());
        }
        let to = DVec3::new(get('X').unwrap_or(pos.x), get('Y').unwrap_or(pos.y), get('Z').unwrap_or(pos.z));
        let arc = motion >= 2 && cycle.is_none();
        if cycle.is_none() && to == pos && !(arc && (get('I').is_some() || get('J').is_some())) {
            if m(30.0) || m(2.0) {
                break;
            }
            continue;
        }
        if wcs != cam.wcs() {
            return bad(format!("moves in G{}, but {} is set up in G{}", 53 + wcs as u32, cam.name, 53 + cam.wcs() as u32));
        }
        let k = cur(&mut paths, op, tool);
        lines.resize(paths.len(), vec![]);
        let before = paths[k].moves.len();
        let held = cam.path_tool(op, tool);
        if let Some(t) = &held {
            if offsets && !by_hand && length.is_none() {
                problem(n1, op, "length", format!("T{} moves with no tool length offset (G43 H{})", t.number, t.number));
            }
            // cutting: the spindle on, at the speed the setup's cutting loads are worked out for
            let tapping = t.kind == ToolKind::Tap;
            if (motion > 0 || cycle.is_some()) && t.kind != ToolKind::Probe {
                let want = cam.spindle_rpm(t).round();
                if spindle == 0 || rpm <= 0.0 {
                    problem(n1, op, "spindle", format!("T{} cuts with the spindle stopped", t.number));
                } else if spindle < 0 && !tapping {
                    problem(n1, op, "spindle", format!("T{} cuts with the spindle running backwards (M4)", t.number));
                } else if (rpm - want).abs() > 1.0 {
                    problem(n1, op, "speed", format!("the spindle runs at {} rpm, not the setup's {} the cuts are checked at", crate::cam_post::num(rpm), crate::cam_post::num(want)));
                }
            }
        }
        if motion > 0 && cycle.is_none() && !feed.is_some_and(|f| f > 0.0) {
            return bad("a cutting move with no feed (F)".into());
        }
        let f = feed.unwrap_or(0.0);
        let at = |p: DVec3| (p + origin).to_array();
        if let Some(c) = cycle {
            // tapping: down to Z and back out, at the pitch the feed and speed (or K) give
            let (r, pitch) = if c == 84.0 { (get('R').unwrap_or(pos.z), f / rpm.max(1.0)) } else { (pos.z, get('K').unwrap_or(0.0)) };
            if get('Z').is_none() || !(pitch > 0.0) {
                return bad("a tapping cycle without its depth, feed or speed".into());
            }
            if let Some(t) = &held {
                if t.kind == ToolKind::Tap && (pitch - t.pitch).abs() > 0.01 * t.pitch {
                    problem(n1, op, "pitch", format!("taps {} mm per turn with a {} mm pitch tap", crate::cam_post::num(pitch), crate::cam_post::num(t.pitch)));
                }
            }
            let back = pos.z.max(r);
            for p in [DVec3::new(to.x, to.y, pos.z), DVec3::new(to.x, to.y, r)] {
                if p != pos {
                    paths[k].moves.push(Move::Rapid(at(p)));
                    pos = p;
                }
            }
            paths[k].moves.push(Move::Tap { z: to.z + origin.z, r: r + origin.z, pitch });
            // G98: back up to where the cycle started
            if back > r {
                paths[k].moves.push(Move::Rapid(at(DVec3::new(to.x, to.y, back))));
            }
            let added = paths[k].moves.len() - before;
            lines[k].extend(std::iter::repeat_n(n1, added));
            pos = DVec3::new(to.x, to.y, back);
            continue;
        }
        match motion {
            0 => paths[k].moves.push(Move::Rapid(at(to))),
            1 => paths[k].moves.push(Move::Feed(at(to), f)),
            _ => {
                if get('I').is_none() && get('J').is_none() {
                    return bad("only arcs with a centre (I, J) are read back".into());
                }
                let c = glam::DVec2::new(pos.x + get('I').unwrap_or(0.0), pos.y + get('J').unwrap_or(0.0));
                let r = (pos.truncate() - c).length();
                let off = ((to.truncate() - c).length() - r).abs();
                if off > ARC_END_TOL {
                    problem(n1, op, "arc", format!("an arc that ends {} mm off its own circle: the controller refuses it", crate::cam_post::num(off)));
                }
                let a0 = (pos.y - c.y).atan2(pos.x - c.x);
                let mut a1 = (to.y - c.y).atan2(to.x - c.x);
                let cw = motion == 2;
                if cw {
                    while a1 >= a0 - 1e-12 {
                        a1 -= std::f64::consts::TAU;
                    }
                } else {
                    while a1 <= a0 + 1e-12 {
                        a1 += std::f64::consts::TAU;
                    }
                }
                // a full circle when it ends where it starts
                let sweep = a1 - a0;
                let steps = match sag {
                    // the angle whose chord stays within sag of the arc
                    Some(e) if r > e => (sweep.abs() / (2.0 * (1.0 - e / r).acos())).ceil().max(1.0) as usize,
                    Some(_) => 1,
                    None => ((sweep.abs() * r) / 0.1).ceil().max(((sweep.abs()) / 0.1).ceil()).max(1.0) as usize,
                };
                for s in 1..=steps {
                    let u = s as f64 / steps as f64;
                    let a = a0 + sweep * u;
                    let p = if s == steps { to } else { DVec3::new(c.x + r * a.cos(), c.y + r * a.sin(), pos.z + (to.z - pos.z) * u) };
                    paths[k].moves.push(Move::Feed(at(p), f));
                }
            }
        }
        let added = paths[k].moves.len() - before;
        lines[k].extend(std::iter::repeat_n(n1, added));
        pos = to;
        if m(30.0) || m(2.0) {
            break;
        }
    }
    // a move read with no tool would simulate nothing: refuse rather than call the program clean
    if let Some(p) = paths.iter().find(|p| p.tool == 0 && p.moves.iter().any(|m| !matches!(m, Move::Rapid(_)))) {
        return Err(format!("can't tell which tool cuts in '{}': no T<n> M6 or (load T<n>) of one of the setup's tools before its moves", cam.op(p.op).map(|o| o.name.as_str()).unwrap_or("the program")));
    }
    Ok(Read { paths, lines: lines.concat(), problems, end: pos + origin })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stamp_reads_back_and_unsafe_programs_get_their_own_name() {
        let h = 0x1234_5678_9abc_def0;
        let t = stamped("(Op 1 - made by rCAD)\nG21\n", &stamp(0, h));
        assert_eq!(t.lines().nth(1).unwrap(), "(SIM OK: 0 problems in rCAD's stock simulation of these toolpaths, hash 123456789abcdef0)");
        assert_eq!(read_stamp(&t), Some((true, Some(h))));
        assert_eq!(read_stamp(&stamped("(x)\n", &stamp(3, h))), Some((false, Some(h))));
        assert_eq!(read_stamp("(x)\nG0 X0\n"), None);
        // compared as paths: on Windows the file name is joined with a backslash
        assert_eq!(std::path::Path::new(&unsafe_path("/jobs/op2-bottom.nc")), std::path::Path::new("/jobs/op2-bottom.UNSAFE.nc"));
        assert_eq!(unsafe_path("/jobs/op2-bottom.UNSAFE.nc"), "/jobs/op2-bottom.UNSAFE.nc");
    }

    #[test]
    fn a_program_with_problems_is_refused_unless_asked_for_and_then_marked() {
        let first = vec!["rapid move into stock in 'Rough' at [1, 2, 3] (0.7 mm)".to_string()];
        let e = gate(6, &first, false, "op2.nc", 7).unwrap_err();
        assert!(e.starts_with("not exported") && e.contains("6 problem(s)") && e.contains("rapid move into stock"), "{e}");
        let (p, l) = gate(6, &first, true, "op2.nc", 7).unwrap();
        assert_eq!(p, "op2.UNSAFE.nc");
        assert!(l.starts_with("(UNSAFE: 6 SIM PROBLEMS") && l.contains("DO NOT RUN"), "{l}");
        let (p, l) = gate(0, &[], false, "op2.nc", 7).unwrap();
        assert_eq!((p.as_str(), read_stamp(&format!("(t)\n{l}\n"))), ("op2.nc", Some((true, Some(7)))));
    }

    #[test]
    fn the_hash_follows_the_moves() {
        let a = Toolpath { op: 1, tool: 2, moves: vec![Move::Rapid([0.0, 0.0, 5.0]), Move::Feed([1.0, 0.0, -1.0], 300.0)], ..Default::default() };
        let mut b = a.clone();
        assert_eq!(toolpath_hash(&[a.clone()]), toolpath_hash(&[b.clone()]));
        b.moves[1] = Move::Feed([1.0, 0.0, -1.001], 300.0);
        assert_ne!(toolpath_hash(&[a]), toolpath_hash(&[b]));
    }

    #[test]
    fn a_program_reads_back_as_its_moves() {
        let mut c = Cam::default();
        c.tools.push(crate::cam::Tool { id: 4, number: 24, diameter: 6.0, ..Default::default() });
        let op = c.add_op(crate::cam::OpKind::Trace, 4);
        c.ops.iter_mut().find(|o| o.id == op).unwrap().name = "Line (both ways)".into();
        let o = DVec3::new(10.0, 20.0, 5.0);
        let text = "(Line [both ways] - Trace)\nG53 G0 Z0\nT24 M6\nS9000 M3\nG4 P3\nG0 X1 Y2\nZ1\nG1 Z-1 F300\nX5 F1000\nG2 X5 Y6 I0 J2\nG0 Z5\n";
        let p = parse(text, &c, o, 40.0).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].op, p[0].tool), (op, 4));
        let m = &p[0].moves;
        assert_eq!(m[0], Move::Rapid([11.0, 22.0, 40.0]));
        assert_eq!(m[1], Move::Rapid([11.0, 22.0, 6.0]));
        assert_eq!(m[2], Move::Feed([11.0, 22.0, 4.0], 300.0));
        assert_eq!(m[3], Move::Feed([15.0, 22.0, 4.0], 1000.0));
        // the half circle round (5, 4), clockwise from (5, 2) to (5, 6): by way of (3, 4)
        let arc: Vec<DVec3> = m[4..m.len() - 1].iter().map(|x| x.end(DVec3::ZERO) - o).collect();
        assert!((arc.last().unwrap() - DVec3::new(5.0, 6.0, -1.0)).length() < 1e-9);
        assert!(arc.iter().all(|q| ((q.x - 5.0).hypot(q.y - 4.0) - 2.0).abs() < 1e-9));
        assert!(arc.iter().any(|q| (q.x - 3.0).abs() < 0.05));
        assert_eq!(*m.last().unwrap(), Move::Rapid([15.0, 26.0, 10.0]));
    }

    /// A setup with two end mills and a pocket for each: T1 (Ø6, 8000 rpm) and T2 (Ø3, 12000 rpm).
    fn two_tools(post: &str) -> Cam {
        let mut c = Cam { post: post.into(), ..Default::default() };
        for (id, d, rpm) in [(4, 6.0, 8000.0), (5, 3.0, 12000.0)] {
            c.tools.push(crate::cam::Tool { id, number: id as u32 - 3, diameter: d, rpm, feed: 500.0, plunge_feed: 200.0, ..Default::default() });
        }
        for (t, name) in [(4, "Rough Ø6 à la carte"), (5, "Fine")] {
            let op = c.add_op(crate::cam::OpKind::Pocket, t);
            c.ops.iter_mut().find(|o| o.id == op).unwrap().name = name.into();
        }
        c
    }

    fn cuts(c: &Cam) -> Vec<Toolpath> {
        let m = |x: f64| vec![Move::Rapid([x, 0.0, 10.0]), Move::Rapid([x, 0.0, 1.0]), Move::Feed([x, 0.0, -1.0], 200.0), Move::Feed([x + 5.0, 0.0, -1.0], 500.0), Move::Rapid([x + 5.0, 0.0, 10.0])];
        c.ops.iter().enumerate().map(|(i, o)| Toolpath { op: o.id, tool: o.tool, moves: m(i as f64 * 20.0), ..Default::default() }).collect()
    }

    #[test]
    fn every_posts_program_reads_back_with_its_tools_and_operations() {
        for post in ["grbl", "linuxcnc", "fanuc", "mach3", "rcnc"] {
            for changer in [false, true] {
                let mut c = two_tools(post);
                c.machine.tool_changer = changer;
                let g = crate::cam_post::gcode(&c, &cuts(&c), DVec3::ZERO, 10.0);
                let r = parse_lines(&g, &c, DVec3::ZERO, 40.0).unwrap_or_else(|e| panic!("{post}: {e}\n{g}"));
                assert!(r.problems.is_empty(), "{post}: {:?}\n{g}", r.problems);
                // each cut with its own tool, under its own operation (whose name the post wrote in ASCII)
                let cut: Vec<(u64, u64)> = r.paths.iter().filter(|p| p.moves.iter().any(|m| matches!(m, Move::Feed(..)))).map(|p| (p.op, p.tool)).collect();
                assert_eq!(cut, vec![(c.ops[0].id, 4), (c.ops[1].id, 5)], "{post}\n{g}");
                assert_eq!(r.lines.len(), r.paths.iter().map(|p| p.moves.len()).sum::<usize>());
                assert!(ends(&g));
            }
        }
    }

    #[test]
    fn what_would_move_the_machine_elsewhere_is_refused() {
        let c = two_tools("linuxcnc");
        let g = crate::cam_post::gcode(&c, &cuts(&c), DVec3::ZERO, 10.0);
        let err = |from: &str, to: &str| {
            let t = g.replacen(from, to, 1);
            assert_ne!(t, g, "{from} isn't in\n{g}");
            parse(&t, &c, DVec3::ZERO, 40.0).expect_err(&format!("{from} -> {to}"))
        };
        assert!(err("G21", "G20").contains("inches"));
        assert!(err("\nG54\n", "\nG55\n").contains("G55"));
        assert!(err("G17", "G18").contains("XY plane"));
        assert!(err("G91.1", "G90.1").contains("arc centres"));
        assert!(err("\nG54\n", "\nG54\nG92 X10\n").contains("G92"));
        assert!(err("\nG54\n", "\nG54\nG52 X10\n").contains("G52"));
        assert!(err("\nG54\n", "\nG54\nG93\n").contains("G93"));
        assert!(err("\nG54\n", "\nG54\nG91\n").contains("G91"));
        assert!(err("M30", "G81 X5 Y5 Z-3 R1 F100\nM30").contains("G81"));
        assert!(err("M30", "G3 X50 Y5 R10\nM30").contains("centre"));
        assert!(err("M30", "G53 G0 Z-50\nM30").contains("machine height"));
        assert!(err("M30", "M98 P100\nM30").contains("subprogram"));
        assert!(err("T1 M6", "T9 M6").contains("which tool"));
    }

    #[test]
    fn a_program_the_moves_dont_show_is_wrong_has_problems() {
        let c = two_tools("linuxcnc");
        let g = crate::cam_post::gcode(&c, &cuts(&c), DVec3::ZERO, 10.0);
        let wrong = |from: &str, to: &str| -> (usize, String) {
            let t = g.replacen(from, to, 1);
            assert_ne!(t, g, "{from} isn't in\n{g}");
            let p = parse_lines(&t, &c, DVec3::ZERO, 40.0).unwrap().problems;
            assert_eq!(p.len(), 1, "{from} -> {to}: {p:?}");
            p[0].clone()
        };
        let (line, what) = wrong("S8000 M3\n", "");
        assert!(what.contains("T1 cuts with the spindle stopped"), "{what}");
        assert!(g.replacen("S8000 M3\n", "", 1).lines().nth(line - 1).unwrap().contains("Z-1"), "{line}");
        // the spindle stopped for the tool change and never started again
        assert!(wrong("S12000 M3\n", "").1.contains("T2 cuts with the spindle stopped"));
        assert!(wrong("S12000 M3\n", "S12000\n").1.contains("stopped"));
        assert!(wrong("S8000 M3", "S8000 M4").1.contains("backwards"));
        assert!(wrong("S8000 M3", "S800 M3").1.contains("800 rpm"));
        assert!(wrong("G43 H2", "G43 H1").1.contains("H1 with T2"));
        assert!(wrong("G43 H2\n", "").1.contains("no tool length offset"));
        assert!(!ends(&g.replace("M30", "")) && !ends("(ends with M30)\nG0 X1\n") && ends("G0 X1\nM2\n"));
        // an arc that misses its end
        let t = "(Fine - Pocket)\nT2 M6\nG43 H2\nS12000 M3\nG0 X0 Y0\nZ0\nG2 X10 Y0 I5 J0 F100\nG2 X0 Y0 I-4 J0\nM30\n";
        let p = parse_lines(t, &c, DVec3::ZERO, 40.0).unwrap().problems;
        assert!(p.len() == 1 && p[0].0 == 8 && p[0].1.contains("off its own circle"), "{p:?}");
    }

    #[test]
    fn nothing_after_the_end_is_read() {
        let c = two_tools("linuxcnc");
        let g = crate::cam_post::gcode(&c, &cuts(&c), DVec3::ZERO, 10.0);
        let n = parse(&g, &c, DVec3::ZERO, 40.0).unwrap().iter().map(|p| p.moves.len()).sum::<usize>();
        // M30 in the middle: the machine stops there
        let t = g.replace("(Fine - Pocket)", "M30\n(Fine - Pocket)");
        assert!(parse(&t, &c, DVec3::ZERO, 40.0).unwrap().iter().map(|p| p.moves.len()).sum::<usize>() < n);
    }

    #[test]
    fn taps_read_back_as_taps() {
        for post in ["linuxcnc", "fanuc", "mach3"] {
            let mut c = Cam { post: post.into(), ..Default::default() };
            c.tools.push(crate::cam::Tool { id: 4, number: 7, kind: ToolKind::Tap, diameter: 5.0, pitch: 0.8, rpm: 500.0, ..Default::default() });
            let op = c.add_op(crate::cam::OpKind::Drill, 4);
            let moves = vec![Move::Rapid([3.0, 4.0, 10.0]), Move::Rapid([3.0, 4.0, 2.0]), Move::Tap { z: -8.0, r: 2.0, pitch: 0.8 }, Move::Rapid([3.0, 4.0, 10.0])];
            let g = crate::cam_post::gcode(&c, &[Toolpath { op, tool: 4, moves, ..Default::default() }], DVec3::ZERO, 10.0);
            let r = parse_lines(&g, &c, DVec3::ZERO, 40.0).unwrap_or_else(|e| panic!("{post}: {e}\n{g}"));
            assert!(r.problems.is_empty(), "{post}: {:?}\n{g}", r.problems);
            assert!(r.paths.iter().flat_map(|p| &p.moves).any(|m| matches!(m, Move::Tap { z, pitch, .. } if (*z + 8.0).abs() < 1e-9 && (*pitch - 0.8).abs() < 1e-6)), "{post}\n{g}");
        }
    }

    #[test]
    fn two_tools_with_one_number_or_no_speed_are_problems() {
        let mut c = two_tools("rcnc");
        assert_eq!(tool_problems(&[(&c, &cuts(&c))]), Vec::<String>::new());
        c.tools[1].number = 1;
        // the program has one tool change for both: the Ø3's cuts run with the Ø6
        let g = crate::cam_post::gcode(&c, &cuts(&c), DVec3::ZERO, 10.0);
        assert_eq!(g.matches("M6").count(), 1, "{g}");
        let p = tool_problems(&[(&c, &cuts(&c))]);
        assert!(p.len() == 1 && p[0].starts_with("T1 is"), "{p:?}");
        // the same cutter listed twice (other feeds) is one tool
        c.tools[1].diameter = 6.0;
        c.tools[1].stickout = c.tools[0].stickout;
        assert!(tool_problems(&[(&c, &cuts(&c))]).is_empty());
        c.tools[1].stickout += 5.0;
        assert!(tool_problems(&[(&c, &cuts(&c))])[0].contains("sticks out"));
        let mut c = two_tools("rcnc");
        c.tools[0].rpm = 0.0;
        let p = tool_problems(&[(&c, &cuts(&c))]);
        assert!(p.len() == 1 && p[0].contains("no spindle speed"), "{p:?}");
    }
}
