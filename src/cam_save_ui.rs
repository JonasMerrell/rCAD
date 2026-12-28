//! *G-code* and *Send to rcnc* in the Manufacture tab: the program goes to a file, or to the controller, only when the simulation of the very toolpaths in
//! it is clean, as the agents' `export_gcode` does it (`cam_export`). The simulation runs in the background
//! (or is taken from the runs kept on disk) while a small window says how far it is; a program with problems
//! isn't written or sent, and the refusal lists them. The one way round it is a copy marked UNSAFE in its name and
//! header. A program is sent as it was checked, and not at all when the setup or its parts have changed since.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use egui::RichText;

use crate::app::{App, ToastKind};
use crate::cam::Cam;
use crate::cam_export::{self, Program};
use crate::cam_paths::{Part, Toolpath};
use crate::cam_stock::StockMap;
use crate::cam_ui::fingerprint;
use crate::theme;

/// A program as it was when *G-code* was pressed: later edits don't get into a file that was checked without them.
pub(crate) struct Ask {
    pub cam: Cam,
    pub part: Arc<Part>,
    pub paths: Vec<Toolpath>,
    /// The stock the setups before this one leave.
    pub left: Option<Arc<StockMap>>,
    /// Folders with the simulations that ran before.
    pub dirs: Vec<PathBuf>,
}

/// How far the check is, and whether it is still wanted.
#[derive(Default)]
struct Progress {
    done: AtomicUsize,
    total: AtomicUsize,
    /// The simulation is done; the setup sheet for rcnc is being made.
    checked: AtomicBool,
    stop: AtomicBool,
}

/// Where the program goes once it is checked.
enum To {
    File(PathBuf),
    Rcnc(Rcnc),
}

/// The setup a program for rcnc was made from.
struct Rcnc {
    /// The program's name there.
    name: String,
    setup: usize,
    /// `cam_ui::fingerprint` when the check began.
    made_from: u64,
}

impl To {
    fn done(&self) -> &'static str {
        match self {
            To::File(_) => "saved",
            To::Rcnc(_) => "sent",
        }
    }
}

/// What rcnc gets besides the program: its tools and its setup sheet.
pub(crate) struct Extras {
    pub tools: serde_json::Value,
    pub sheet: String,
    /// Problems the sheet's own, coarser simulation lists on it.
    pub listed: usize,
}

type Checked = Option<(Program, Option<Extras>)>;

struct Check {
    name: String,
    to: To,
    progress: Arc<Progress>,
    /// None: stopped.
    rx: Receiver<Result<Checked, String>>,
}

/// A program that wasn't saved or sent.
struct Refused {
    name: String,
    to: To,
    program: Program,
    extras: Option<Extras>,
    /// There is a file from before where it was to be saved.
    old_file: bool,
}

#[derive(Default)]
pub struct SaveUi {
    check: Option<Check>,
    refused: Option<Refused>,
}

/// Simulate the program and work out what is wrong with it.
pub(crate) fn check(a: &Ask, go_on: &dyn Fn(usize, usize) -> bool) -> Result<Option<Program>, String> {
    let sim = cam_export::simulate(&a.cam, &a.part, &a.paths, a.left.as_deref(), cam_export::RESOLUTION, &a.dirs, go_on)?;
    Ok(sim.map(|sim| Program::new(&a.cam, &a.part, &a.paths, &sim, a.left.as_deref())))
}

/// The tools and the setup sheet that go to rcnc with the program.
pub(crate) fn extras(a: &Ask, others: Vec<crate::cam_sheet::SetupTools>) -> Extras {
    let sim = crate::cam_sheet::new_sim(&a.cam, &a.part, &a.paths, a.left.as_deref());
    let mut vis = crate::cam_sheet::visuals(&a.cam, &a.part, &a.paths, Some(sim));
    vis.others = others;
    Extras { tools: crate::rcnc::tools(&a.cam, &a.paths), sheet: crate::cam_sheet::html(&a.cam, &a.part, &a.paths, &vis), listed: vis.events.len() }
}

/// Why this setup's toolpaths can't be checked and posted as they are.
fn not_ready(app: &App) -> Option<String> {
    use crate::worker::KernelState;
    if app.cam.computing {
        return Some("Toolpaths are still being made".into());
    }
    if app.dirty_model || matches!(app.kernel.state, KernelState::Busy | KernelState::Loading) {
        return Some("The parts are still being rebuilt".into());
    }
    None
}

/// The open setup's program to check, or None after saying why it can't be. `done`: what doesn't happen to it then.
fn ask(app: &mut App, done: &str) -> Option<Ask> {
    let (Some(cam), Some(part)) = (crate::cam_ui::cam(app).cloned(), app.cam.part.clone()) else { return None };
    if app.cam.save.check.is_some() {
        app.flash_info("Still checking the last program", Some(Duration::from_secs(3)));
        return None;
    }
    if let Some(why) = not_ready(app) {
        app.flash(why, ToastKind::Info);
        return None;
    }
    // what stops export_gcode before it simulates anything
    let broken = app.cam.build_err.clone().or_else(|| part.tris.is_empty().then(|| "there are no parts to machine".to_string()));
    if let Some(e) = broken {
        app.flash(format!("G-code not {done}: {e}"), ToastKind::Error);
        return None;
    }
    Some(Ask { cam, part, paths: app.cam.paths.clone(), left: app.cam.stock_in.clone(), dirs: crate::cam_sim_cache::dirs(&app.kernel.cache_dirs) })
}

/// The setup's name as a file name.
fn file_name(cam: &Cam) -> String {
    cam.name.chars().map(|ch| if ch.is_ascii_alphanumeric() || "-_".contains(ch) { ch } else { '_' }).collect()
}

pub(crate) fn export_dialog(app: &mut App) {
    let Some(ask) = ask(app, "saved") else { return };
    let ext = match ask.cam.post.as_str() {
        "fanuc" => "nc",
        "linuxcnc" => "ngc",
        "mach3" => "tap",
        "rcnc" => "nc",
        _ => "gcode",
    };
    let name = file_name(&ask.cam);
    let Some(path) = app.save_file_dialog("G-code", &[ext, "nc", "gcode", "ngc", "tap"], format!("{name}.{ext}")) else { return };
    start(app, ask, To::File(path), None);
}

pub(crate) fn send_to_rcnc(app: &mut App) {
    // the Mach3 post probes and dwells on top of what rcnc's M6 and M3 already do, and posts G84
    if crate::cam_ui::cam(app).is_some_and(|c| c.post != "rcnc") {
        app.flash("Set the controller to rcnc in the machine settings first", ToastKind::Error);
        return;
    }
    let Some(ask) = ask(app, "sent") else { return };
    let crate::workspace::Tab::Cam(setup) = app.tab else { return };
    let Some(made_from) = fingerprint(app, setup, true) else {
        app.flash("Toolpaths are still being made", ToastKind::Info);
        return;
    };
    let to = To::Rcnc(Rcnc { name: format!("{}.nc", file_name(&ask.cam)), setup, made_from });
    let others = crate::cam_ui::sheet_others(app);
    start(app, ask, to, Some(others));
}

/// Check the program in the background; `others`: make what goes to rcnc with it too.
fn start(app: &mut App, ask: Ask, to: To, others: Option<Vec<crate::cam_sheet::SetupTools>>) {
    let progress = Arc::new(Progress::default());
    let (tx, rx) = std::sync::mpsc::channel();
    app.cam.save.check = Some(Check { name: ask.cam.name.clone(), to, progress: progress.clone(), rx });
    std::thread::spawn(move || {
        let r = check(&ask, &|done, total| {
            progress.done.store(done, Ordering::Relaxed);
            progress.total.store(total, Ordering::Relaxed);
            !progress.stop.load(Ordering::Relaxed)
        });
        progress.checked.store(true, Ordering::Relaxed);
        let _ = tx.send(r.map(|p| p.map(|p| (p, others.map(|o| extras(&ask, o))))));
    });
}

/// Every frame, whatever tab is open: the check in progress and what came of it.
pub fn frame(app: &mut App, ctx: &egui::Context) {
    if let Some(c) = &app.cam.save.check {
        // Cancel counts even when the check finished right after it
        let r = if c.progress.stop.load(Ordering::Relaxed) { Ok(Ok(None)) } else { c.rx.try_recv() };
        match r {
            Err(TryRecvError::Empty) => {
                checking_window(c, ctx);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            r => {
                let c = app.cam.save.check.take().unwrap();
                finished(app, c, r.unwrap_or_else(|_| Err("the simulation stopped unexpectedly".into())));
            }
        }
    }
    if app.cam.save.refused.is_some() {
        refused_window(app, ctx);
    }
}

fn finished(app: &mut App, c: Check, r: Result<Checked, String>) {
    let done = c.to.done();
    match r {
        Ok(None) => app.flash_info(format!("G-code not {done}: stopped before it was checked"), Some(Duration::from_secs(4))),
        Err(e) => app.flash(format!("G-code not {done}, it couldn't be checked: {e}"), ToastKind::Error),
        Ok(Some((program, extras))) => {
            if program.problems.is_empty() {
                deliver(app, &program, extras.as_ref(), &c.to, false);
            } else {
                let old_file = matches!(&c.to, To::File(p) if p.exists());
                app.cam.save.refused = Some(Refused { name: c.name, to: c.to, program, extras, old_file });
            }
        }
    }
}

fn deliver(app: &mut App, program: &Program, extras: Option<&Extras>, to: &To, allow: bool) {
    match (to, extras) {
        (To::File(path), _) => write(app, program, path, allow),
        (To::Rcnc(r), Some(extras)) => {
            let now = if not_ready(app).is_some() { None } else { fingerprint(app, r.setup, false) };
            match send(program, extras, &r.name, allow, r.made_from, now, &crate::rcnc::send) {
                Ok((msg, true)) => app.flash_info(msg, Some(Duration::from_secs(4))),
                Ok((msg, false)) => app.flash(msg, ToastKind::Error),
                Err(e) => app.flash(e, ToastKind::Error),
            }
        }
        (To::Rcnc(_), None) => app.flash("G-code not sent: its setup sheet wasn't made", ToastKind::Error),
    }
}

/// Send a checked program to rcnc with `post`: the text the check was made for, and only when nothing is wrong
/// with it or, with `allow`, marked UNSAFE. `made_from`, `now`: `cam_ui::fingerprint` when the check began and now
/// (None: the setup is gone or being rebuilt). Ok: what to say, and whether all is well.
pub(crate) fn send(program: &Program, extras: &Extras, name: &str, allow: bool, made_from: u64, now: Option<u64>, post: &dyn Fn(&serde_json::Value) -> Result<String, String>) -> Result<(String, bool), String> {
    if now != Some(made_from) {
        return Err("G-code not sent: the setup or its parts changed since the check began. Send it again to check it as it is now".into());
    }
    let (name, gcode) = program.file(name, allow)?;
    let msg = post(&serde_json::json!({"name": name, "gcode": gcode, "tools": extras.tools, "setup_sheet": extras.sheet}))?;
    Ok(match (program.problems.len(), extras.listed) {
        (0, 0) => (format!("{msg} · the simulation found no problems"), true),
        (0, n) => (format!("{msg} · the simulation found no problems, but the setup sheet's coarser one lists {n}: look at the sheet"), false),
        _ => (format!("{msg}, marked UNSAFE: only to look at, do not run it"), false),
    })
}

fn write(app: &mut App, program: &Program, path: &std::path::Path, allow: bool) {
    let r = program.file(&path.to_string_lossy(), allow).and_then(|(p, text)| std::fs::write(&p, text).map(|_| p).map_err(|e| e.to_string()));
    match r {
        Ok(p) if allow => app.flash(format!("Saved {p}, marked UNSAFE: only to look at, do not run it"), ToastKind::Error),
        Ok(p) => {
            app.flash_info(format!("Saved {p} · the simulation found no problems"), Some(Duration::from_secs(4)));
            // a button to look at the CNC's page, if the list has one with an address
            crate::web_pages::hint(app, "cnc");
        }
        Err(e) => app.flash(format!("Could not save: {e}"), ToastKind::Error),
    }
}

fn checking_window(c: &Check, ctx: &egui::Context) {
    egui::Window::new("Checking the G-code")
        .id(egui::Id::new("cam-save-check"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, 56.0))
        .show(ctx, |ui| {
            ui.set_width(300.0);
            let (does, nothing) = match c.to {
                To::File(_) => ("saved", "Stop, and save nothing"),
                To::Rcnc(_) => ("sent to rcnc", "Stop, and send nothing"),
            };
            ui.label(format!("{} is simulated before it is {does}.", c.name));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spinner();
                let (done, total) = (c.progress.done.load(Ordering::Relaxed), c.progress.total.load(Ordering::Relaxed));
                if c.progress.checked.load(Ordering::Relaxed) && matches!(c.to, To::Rcnc(_)) {
                    ui.label(RichText::new("Making the setup sheet").color(theme::muted()));
                } else if total > 0 {
                    ui.label(RichText::new(format!("Move {done} of {total}")).color(theme::muted()));
                }
                if ui.button("Cancel").on_hover_text(nothing).clicked() {
                    c.progress.stop.store(true, Ordering::Relaxed);
                }
            });
        });
}

fn refused_window(app: &mut App, ctx: &egui::Context) {
    let Some(r) = &app.cam.save.refused else { return };
    let (mut close, mut copy) = (false, false);
    let n = r.program.problems.len();
    egui::Modal::new(egui::Id::new("cam-save-refused")).show(ctx, |ui| {
        ui.set_width(480.0);
        ui.label(RichText::new(format!("G-code not {}", r.to.done())).family(theme::medium()).size(15.0));
        ui.add_space(4.0);
        ui.label(format!("The check of {} found {n} problem{}:", r.name, if n == 1 { "" } else { "s" }));
        ui.add_space(4.0);
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for p in &r.program.problems {
                ui.label(RichText::new(format!("• {}", cam_export::problem_text(p))).color(theme::error()).size(12.5));
            }
        });
        ui.add_space(6.0);
        let old = match &r.to {
            To::File(p) if r.old_file => format!(" The file that was already at {} is unchanged.", p.display()),
            _ => String::new(),
        };
        let again = if matches!(r.to, To::File(_)) { "save" } else { "send" };
        ui.label(RichText::new(format!("Positions are in work coordinates. Fix these and {again} again; Simulate shows where they are.{old}")).color(theme::muted()).size(12.5));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            let (label, to) = match &r.to {
                To::File(p) => ("Save an UNSAFE copy", crate::cam_verify::unsafe_path(&p.to_string_lossy())),
                To::Rcnc(t) => ("Send an UNSAFE copy", crate::cam_verify::unsafe_path(&t.name)),
            };
            if ui.button(label).on_hover_text(format!("Only to look at, never to run: {to}, with an UNSAFE line at its top")).clicked() {
                copy = true;
            }
        });
    });
    if copy {
        let r = app.cam.save.refused.take().unwrap();
        deliver(app, &r.program, r.extras.as_ref(), &r.to, true);
    } else if close {
        app.cam.save.refused = None;
    }
}
