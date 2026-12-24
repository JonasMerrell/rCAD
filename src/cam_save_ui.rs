//! *G-code* in the Manufacture tab: the program goes to a file only when the simulation of the very toolpaths in
//! it is clean, as the agents' `export_gcode` does it (`cam_export`). The simulation runs in the background
//! (or is taken from the runs kept on disk) while a small window says how far it is; a program with problems
//! isn't written, and the refusal lists them. The one way round it is a copy marked UNSAFE in its name and header.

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
    stop: AtomicBool,
}

struct Check {
    name: String,
    path: PathBuf,
    progress: Arc<Progress>,
    /// None: stopped.
    rx: Receiver<Result<Option<Program>, String>>,
}

/// A program that wasn't saved.
struct Refused {
    name: String,
    path: PathBuf,
    program: Program,
    /// There is a file at `path` from before.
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

/// Why this setup's toolpaths can't be checked and posted as they are.
fn not_ready(app: &App) -> Option<String> {
    use crate::worker::KernelState;
    if app.cam.computing {
        return Some("Toolpaths are still being made".into());
    }
    if matches!(app.kernel.state, KernelState::Busy | KernelState::Loading) {
        return Some("The parts are still being rebuilt".into());
    }
    None
}

pub(crate) fn export_dialog(app: &mut App) {
    let (Some(c), Some(part)) = (crate::cam_ui::cam(app).cloned(), app.cam.part.clone()) else { return };
    if app.cam.save.check.is_some() {
        app.flash_info("Still checking the last program", Some(Duration::from_secs(3)));
        return;
    }
    if let Some(why) = not_ready(app) {
        app.flash(why, ToastKind::Info);
        return;
    }
    // what stops export_gcode before it simulates anything
    let broken = app.cam.build_err.clone().or_else(|| part.tris.is_empty().then(|| "there are no parts to machine".to_string()));
    if let Some(e) = broken {
        app.flash(format!("G-code not saved: {e}"), ToastKind::Error);
        return;
    }
    let ext = match c.post.as_str() {
        "fanuc" => "nc",
        "linuxcnc" => "ngc",
        "mach3" => "tap",
        "rcnc" => "nc",
        _ => "gcode",
    };
    let name: String = c.name.chars().map(|ch| if ch.is_ascii_alphanumeric() || "-_".contains(ch) { ch } else { '_' }).collect();
    let Some(path) = app.save_file_dialog("G-code", &[ext, "nc", "gcode", "ngc", "tap"], format!("{name}.{ext}")) else { return };
    let ask = Ask { cam: c, part, paths: app.cam.paths.clone(), left: app.cam.stock_in.clone(), dirs: crate::cam_sim_cache::dirs(&app.kernel.cache_dirs) };
    let progress = Arc::new(Progress::default());
    let (tx, rx) = std::sync::mpsc::channel();
    app.cam.save.check = Some(Check { name: ask.cam.name.clone(), path, progress: progress.clone(), rx });
    std::thread::spawn(move || {
        let r = check(&ask, &|done, total| {
            progress.done.store(done, Ordering::Relaxed);
            progress.total.store(total, Ordering::Relaxed);
            !progress.stop.load(Ordering::Relaxed)
        });
        let _ = tx.send(r);
    });
}

/// Every frame, whatever tab is open: the check in progress and what came of it.
pub fn frame(app: &mut App, ctx: &egui::Context) {
    if let Some(c) = &app.cam.save.check {
        match c.rx.try_recv() {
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

fn finished(app: &mut App, c: Check, r: Result<Option<Program>, String>) {
    match r {
        Ok(None) => app.flash_info("G-code not saved: stopped before it was checked", Some(Duration::from_secs(4))),
        Err(e) => app.flash(format!("G-code not saved, it couldn't be checked: {e}"), ToastKind::Error),
        Ok(Some(program)) => {
            if program.problems.is_empty() {
                write(app, &program, &c.path, false);
            } else {
                app.cam.save.refused = Some(Refused { old_file: c.path.exists(), name: c.name, path: c.path, program });
            }
        }
    }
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
            ui.label(format!("{} is simulated before it is saved.", c.name));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spinner();
                let (done, total) = (c.progress.done.load(Ordering::Relaxed), c.progress.total.load(Ordering::Relaxed));
                if total > 0 {
                    ui.label(RichText::new(format!("Move {done} of {total}")).color(theme::muted()));
                }
                if ui.button("Cancel").on_hover_text("Stop, and save nothing").clicked() {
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
        ui.label(RichText::new("G-code not saved").family(theme::medium()).size(15.0));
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
        let old = if r.old_file { format!(" The file that was already at {} is unchanged.", r.path.display()) } else { String::new() };
        ui.label(RichText::new(format!("Positions are in work coordinates. Fix these and save again; Simulate shows where they are.{old}")).color(theme::muted()).size(12.5));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            let to = crate::cam_verify::unsafe_path(&r.path.to_string_lossy());
            if ui.button("Save an UNSAFE copy").on_hover_text(format!("Only to look at, never to run: {to}, with an UNSAFE line at its top")).clicked() {
                copy = true;
            }
        });
    });
    if copy {
        let r = app.cam.save.refused.take().unwrap();
        write(app, &r.program, &r.path, true);
    } else if close {
        app.cam.save.refused = None;
    }
}
