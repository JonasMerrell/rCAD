//! What stands between a setup's toolpaths and a G-code file: the simulation of the very toolpaths that are
//! posted, what is wrong with them, and the gate (`cam_verify::gate`). The window's *G-code* button and the
//! agents' `export_gcode` both go through here, so they refuse the same programs and write the same text.

use std::path::PathBuf;

use glam::{DVec2, DVec3};
use serde_json::{Value, json};

use crate::cam::Cam;
use crate::cam_paths::{self, Part, Toolpath};
use crate::cam_sim::Sim;
use crate::cam_stock::StockMap;

/// The simulation grid's cells along the stock's longer side, unless a call asks for another.
pub const RESOLUTION: usize = 500;

fn round(v: f64) -> f64 {
    // + 0.0 turns -0.0 into 0
    (v * 1e4).round() / 1e4 + 0.0
}

/// The setup's simulation (its machine too, when it has one), run to the end or taken from the runs kept in
/// `dirs` (`cam_sim_cache`). `left`: the stock the setups before this one leave. `go_on` hears how far it is
/// (moves done, of how many) and stops it by saying false: then there is no result (None).
pub fn simulate(c: &Cam, part: &Part, paths: &[Toolpath], left: Option<&StockMap>, resolution: usize, dirs: &[PathBuf], go_on: &dyn Fn(usize, usize) -> bool) -> Result<Option<Sim>, String> {
    let stock = cam_paths::stock_box(c, part);
    let mut sim = Sim::new(c, part, stock, paths, resolution);
    if let Some(m) = left {
        sim.start_from(m);
    }
    if !c.machine.model.is_empty() {
        let l = crate::cam_vise::machine_for(c)?;
        let placed = std::sync::Arc::new(Sim::place_machine(c, part, stock, l));
        sim.set_machine(c, part, placed);
    }
    // simulated before, in this session or an earlier one: the run kept on disk, or picked up from where the
    // toolpaths it shares with an earlier run end
    crate::cam_sim_saves::keep_ops(&mut sim, c, paths, 0);
    let disk = crate::cam_sim_cache::key(c, part, stock, paths, left, resolution, 0);
    Ok(crate::cam_sim_cache::run_while(dirs, disk, &mut sim, go_on).then_some(sim))
}

/// The simulation's problems, placed in work coordinates.
pub fn sim_problems(c: &Cam, part: &Part, sim: &Sim) -> Vec<Value> {
    let o = cam_paths::work_origin(c, part);
    let names = |id: u64| c.op(id).map(|o| o.name.clone()).unwrap_or_default();
    sim.events
        .iter()
        .map(|e| json!({"kind": e.kind.key(), "what": if e.what.is_empty() { e.kind.label() } else { e.what.as_str() }, "operation": names(e.op), "op_id": e.op, "at": [round(e.at[0] - o.x), round(e.at[1] - o.y), round(e.at[2] - o.z)], "depth": round(e.depth)}))
        .collect()
}

/// Something wrong with a program or its setup that isn't at one place of the simulation, as a problem of it.
pub fn setup_problem(what: String) -> Value {
    json!({"kind": "program", "what": what, "operation": "", "depth": 0.0})
}

/// A problem in a line: what, in which operation, where and how deep.
pub fn problem_text(p: &Value) -> String {
    let what = p["what"].as_str().unwrap_or("");
    match p.get("at") {
        Some(at) => format!("{what} in '{}' at {at} ({} mm)", p["operation"].as_str().unwrap_or(""), p["depth"]),
        None => what.to_string(),
    }
}

/// A setup's program with what the checks say of it.
pub struct Program {
    pub problems: Vec<Value>,
    pub hash: u64,
    /// The program without its stamp.
    text: String,
}

impl Program {
    /// `sim`: the finished simulation of these toolpaths (`simulate`). `found`: the stock's outline rcnc's Find
    /// stock looks for, where it isn't the setup's box.
    pub fn new(c: &Cam, part: &Part, paths: &[Toolpath], sim: &Sim, found: Option<(DVec2, DVec2)>) -> Program {
        let mut problems = sim_problems(c, part, sim);
        problems.extend(crate::cam_verify::tool_problems(&[(c, paths)]).into_iter().map(setup_problem));
        Program { problems, hash: crate::cam_verify::toolpath_hash(paths), text: gcode(c, part, paths, found) }
    }

    /// The file to write and what goes in it (`cam_verify::gate`): the program at `path` when nothing is wrong
    /// with it; otherwise the reasons, or with `allow` a copy marked UNSAFE in its name and header.
    pub fn file(&self, path: &str, allow: bool) -> Result<(String, String), String> {
        let first: Vec<String> = self.problems.iter().take(5).map(problem_text).collect();
        let (path, line) = crate::cam_verify::gate(self.problems.len(), &first, allow, path, self.hash)?;
        Ok((path, crate::cam_verify::stamped(&self.text, &line)))
    }
}

/// The setup's G-code, with rcnc's Find stock looking for `found` (the stock's outline at the height it touches
/// the sides, from what the setups before left) in place of the setup's stock box.
pub fn gcode(c: &Cam, part: &Part, paths: &[Toolpath], found: Option<(DVec2, DVec2)>) -> String {
    let ctx = cam_paths::Ctx::new(c, part);
    // a tilted block's bounding box isn't the stock rcnc would find
    let stock = cam_paths::tilted_block(c, part).is_none().then_some(ctx.stock).map(|(lo, hi): (DVec3, DVec3)| match found {
        Some((a, b)) => (a.extend(lo.z), b.extend(hi.z)),
        None => (lo, hi),
    });
    crate::cam_post::gcode_noted(c, paths, ctx.origin, ctx.safe(), Some(cam_paths::work_zero_note(c, part)), stock)
}
