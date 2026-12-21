//! The machine manager: the installed CNC machines (`machine_file`), opened from a Manufacture tab's Machine
//! section. List, import and export `.rcadmachine` files, duplicate, rename, delete, and edit a machine's
//! identity, settings and tools; its geometry opens in the axes window (`cam_machine_ui`).

use egui::{RichText, Ui};

use crate::app::{App, ToastKind};
use crate::cam::{self, MachineSettings};
use crate::machine_file::{self as mf, MachineFile};
use crate::theme;

#[derive(Default)]
pub struct Manager {
    pub open: bool,
    /// The machine shown, and an editable copy of its machine.json (saved with Save).
    selected: Option<String>,
    draft: Option<MachineFile>,
    /// The id typed for Duplicate.
    new_id: String,
    confirm_delete: bool,
    /// Summaries, read when the window opens and after each change.
    list: Option<Vec<mf::Summary>>,
}

impl Manager {
    fn reload(&mut self) {
        self.list = Some(mf::summaries());
    }

    fn select(&mut self, id: Option<String>) {
        self.draft = id.as_deref().and_then(|i| mf::read(i).ok());
        self.selected = id;
        self.confirm_delete = false;
        self.new_id.clear();
    }
}

pub fn open(app: &mut App) {
    let m = &mut app.cam.machines;
    m.open = true;
    m.reload();
    // start on the machine the open setup uses
    let cur = crate::cam_ui::cam(app).and_then(|c| mf::resolve(&c.machine.model)).map(|r| r.id);
    let m = &mut app.cam.machines;
    let first = m.list.as_ref().and_then(|l| l.first()).map(|s| s.id.clone());
    if m.selected.is_none() || cur.is_some() {
        m.select(cur.or(first));
    }
}

enum Act {
    Sync,
    Import,
    Export(String),
    Duplicate(String, String),
    Delete(String),
    Save,
    Revert,
    TakeSettings,
    TakeTools,
    ToolsToSetup,
    UseInSetup(String),
    EditGeometry(String),
    MakeDefault(String),
}

fn heading(ui: &mut Ui, t: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(t).color(theme::muted()).size(11.0).strong());
}

fn kb(b: u64) -> String {
    if b >= 1 << 20 { format!("{:.1} MB", b as f64 / 1048576.0) } else { format!("{} kB", b.div_ceil(1024)) }
}

pub fn window(app: &mut App, ctx: &egui::Context) {
    if !app.cam.machines.open {
        return;
    }
    let setup = crate::cam_ui::cam(app).map(|c| (c.name.clone(), c.tools.len(), c.machine.model.clone()));
    let default = mf::default_id();
    let mut act = None;
    let mut open = true;
    let m = &mut app.cam.machines;
    if m.list.is_none() {
        m.reload();
    }
    egui::Window::new("Machines")
        .id(egui::Id::new("machine-manager"))
        .open(&mut open)
        .default_size([760.0, 600.0])
        .max_width(900.0)
        .default_pos(ctx.content_rect().center() - egui::vec2(380.0, 280.0))
        .constrain(true)
        .collapsible(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(host) = crate::remote::load_server().map(|s| s.label()) {
                    if ui
                        .button(format!("Sync with {host}"))
                        .on_hover_text("Send the machines changed here to the rCAD server and install the ones changed there, so every computer has the same machines")
                        .clicked()
                    {
                        act = Some(Act::Sync);
                    }
                }
                if ui.button("Import machine file…").on_hover_text("Install a .rcadmachine file: geometry, vise stations, settings and tools").clicked() {
                    act = Some(Act::Import);
                }
                let folder = mf::root().map(|r| r.display().to_string()).unwrap_or_default();
                let home = std::env::var("HOME").unwrap_or_default();
                let shown = if !home.is_empty() && folder.starts_with(&home) { format!("~{}", &folder[home.len()..]) } else { folder.clone() };
                ui.add(egui::Label::new(RichText::new(format!("Kept in {shown}")).color(theme::muted()).size(11.5)).truncate()).on_hover_text(folder);
            });
            ui.separator();
            ui.horizontal_top(|ui| {
                // the list
                ui.vertical(|ui| {
                    ui.set_width(200.0);
                    egui::ScrollArea::vertical().id_salt("machine-list").max_height(460.0).show(ui, |ui| {
                        let list = m.list.clone().unwrap_or_default();
                        if list.is_empty() {
                            ui.label(
                                RichText::new("No machines yet: import a machine file, or a STEP assembly of your machine from the Machine section.")
                                    .color(theme::muted())
                                    .size(12.0),
                            );
                        }
                        for s in &list {
                            let sel = m.selected.as_deref() == Some(s.id.as_str());
                            let mut text = RichText::new(&s.name).strong();
                            if sel {
                                text = text.color(theme::pal().accent);
                            }
                            let r = ui.add(egui::Button::selectable(sel, text).min_size(egui::vec2(190.0, 0.0)));
                            let sub = format!(
                                "{}{} · rev {} · {}{}",
                                if s.id != s.name { format!("{} · ", s.id) } else { String::new() },
                                if default.as_deref() == Some(s.id.as_str()) { "default" } else { "machine" },
                                s.revision,
                                kb(s.size),
                                if s.variants.is_empty() { String::new() } else { format!(" · {} states", s.variants.len() + 1) }
                            );
                            ui.label(RichText::new(sub).color(theme::muted()).size(11.0));
                            if r.clicked() && !sel {
                                m.select(Some(s.id.clone()));
                            }
                        }
                    });
                });
                ui.separator();
                // the machine
                ui.vertical(|ui| {
                    let Some(f) = m.draft.as_mut() else {
                        ui.label(RichText::new("Pick a machine.").color(theme::muted()));
                        return;
                    };
                    let id = f.id.clone();
                    egui::ScrollArea::vertical().id_salt("machine-detail").max_height(500.0).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&f.name).size(16.0).strong());
                            ui.label(RichText::new(format!("{id} · revision {} · format {}", f.revision, f.version)).color(theme::muted()).size(11.5));
                        });
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .button("Export…")
                                .on_hover_text("One .rcadmachine file with everything about this machine, to back up or give to someone (no personal paths)")
                                .clicked()
                            {
                                act = Some(Act::Export(id.clone()));
                            }
                            if let Some((_, _, model)) = &setup {
                                if mf::resolve(model).map(|r| r.id) != Some(id.clone())
                                    && !f.model.parts.is_empty()
                                    && ui.button("Use in this setup").on_hover_text("Make this machine the open setup's machine model").clicked()
                                {
                                    act = Some(Act::UseInSetup(id.clone()));
                                }
                            }
                            if default.as_deref() != Some(id.as_str())
                                && f.settings.is_some()
                                && ui.button("Make default").on_hover_text("New setups start from this machine's settings").clicked()
                            {
                                act = Some(Act::MakeDefault(id.clone()));
                            }
                            if m.confirm_delete {
                                ui.label(RichText::new("Delete it?").color(theme::error()));
                                if ui.button("Delete").clicked() {
                                    act = Some(Act::Delete(id.clone()));
                                }
                                if ui.button("Keep").clicked() {
                                    m.confirm_delete = false;
                                }
                            } else if ui.button("Delete…").on_hover_text("Moved to machines/.trash, from where it can be put back").clicked() {
                                m.confirm_delete = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut m.new_id).hint_text("new id").desired_width(140.0));
                            let ok = !m.new_id.trim().is_empty() && mf::valid_id(m.new_id.trim()).is_ok();
                            if ui.add_enabled(ok, egui::Button::new("Duplicate")).on_hover_text("A copy under another id, e.g. to try changes").clicked() {
                                act = Some(Act::Duplicate(id.clone(), m.new_id.trim().to_string()));
                            }
                        });

                        heading(ui, "IDENTITY");
                        let mut changed = false;
                        theme::row(ui, "Name", |ui| changed |= ui.text_edit_singleline(&mut f.name).changed());
                        theme::row(ui, "Maker", |ui| changed |= ui.text_edit_singleline(&mut f.maker).changed());
                        ui.label("Notes");
                        changed |= ui.add(egui::TextEdit::multiline(&mut f.notes).desired_rows(2).desired_width(f32::INFINITY)).changed();

                        heading(ui, "GEOMETRY");
                        ui.label(format!(
                            "{} parts · travel X {:.0}…{:.0}  Y {:.0}…{:.0}  Z {:.0}…{:.0} mm{}",
                            f.model.parts.len(),
                            f.model.travel[0][0],
                            f.model.travel[0][1],
                            f.model.travel[1][0],
                            f.model.travel[1][1],
                            f.model.travel[2][0],
                            f.model.travel[2][1],
                            if f.model.holders { " · holders below the spindle face" } else { "" }
                        ));
                        ui.horizontal_wrapped(|ui| {
                            if !f.model.parts.is_empty() && ui.button("Axes…").on_hover_text("Which axis carries each part, spindle, table, travel").clicked() {
                                act = Some(Act::EditGeometry(id.clone()));
                            }
                        });
                        if !f.variants.is_empty() {
                            egui::CollapsingHeader::new(format!("States ({})", f.variants.len())).id_salt("machine-variants").show(ui, |ui| {
                                for v in &f.variants {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&v.name).strong());
                                        let what = [
                                            v.parts.as_ref().map(|p| format!("{} parts", p.len())),
                                            v.vise.as_ref().map(|_| "own vise".to_string()),
                                            v.holders.map(|_| "holders".to_string()),
                                            v.spindle.map(|_| "spindle point".to_string()),
                                            v.travel.map(|_| "travel".to_string()),
                                        ];
                                        let what: Vec<String> = what.into_iter().flatten().collect();
                                        ui.label(RichText::new(if what.is_empty() { "as normal".into() } else { what.join(", ") }).color(theme::muted()).size(11.5));
                                        if !v.aliases.is_empty() {
                                            ui.label(RichText::new(format!("(was {})", v.aliases.join(", "))).color(theme::muted()).size(11.0));
                                        }
                                        if ui.small_button("Axes…").clicked() {
                                            act = Some(Act::EditGeometry(format!("{id}#{}", v.name)));
                                        }
                                    });
                                }
                            });
                        }

                        heading(ui, "WORK HOLDING");
                        if f.model.vise.is_empty() {
                            ui.label(RichText::new("No vise stations (cam_machine vise)").color(theme::muted()).size(12.0));
                        }
                        for s in &f.model.vise {
                            ui.label(format!(
                                "{}: fixed jaw at X {:.2} ({}), jaws' middle Y {:.2}, ledges Z {:.2}, grip {:.1} mm",
                                s.name,
                                s.fixed_face,
                                if s.side() > 0.0 { "+X side" } else { "−X side" },
                                s.y,
                                s.ledge_z,
                                s.grip
                            ));
                        }

                        heading(ui, "SETTINGS");
                        match f.settings.as_mut() {
                            None => {
                                ui.label(RichText::new("None yet: take them from a setup that runs on this machine.").color(theme::muted()).size(12.0));
                            }
                            Some(s) => changed |= settings_rows(ui, s),
                        }
                        if let Some((name, _, _)) = &setup {
                            if ui
                                .button(format!("Take from {name}"))
                                .on_hover_text("Post, spindle and its power curve, feeds, limits, probing, custom G-code and rcnc requests of the open setup")
                                .clicked()
                            {
                                act = Some(Act::TakeSettings);
                            }
                        }

                        heading(ui, "TOOLS");
                        let mut remove = None;
                        egui::Grid::new("machine-tools").striped(true).num_columns(5).show(ui, |ui| {
                            for (k, t) in f.tools.iter_mut().enumerate() {
                                changed |= ui.add(egui::DragValue::new(&mut t.number).prefix("T")).changed();
                                ui.label(&t.name);
                                ui.label(format!("Ø{}", crate::cam::fmt_mm(t.diameter)));
                                changed |= ui
                                    .add(egui::DragValue::new(&mut t.stickout).speed(0.1).max_decimals(2).suffix(" out"))
                                    .on_hover_text("Stick-out from the holder, mm")
                                    .changed();
                                if ui.small_button("Remove").on_hover_text("Remove from the machine").clicked() {
                                    remove = Some(k);
                                }
                                ui.end_row();
                            }
                        });
                        if let Some(k) = remove {
                            f.tools.remove(k);
                            changed = true;
                        }
                        if f.tools.is_empty() {
                            ui.label(RichText::new("No tools yet.").color(theme::muted()).size(12.0));
                        }
                        ui.horizontal_wrapped(|ui| {
                            if let Some((name, n, _)) = &setup {
                                if *n > 0 && ui.button(format!("Add {name}'s tools")).clicked() {
                                    act = Some(Act::TakeTools);
                                }
                                if !f.tools.is_empty()
                                    && ui.button("Put in this setup").on_hover_text("Add the machine's tools to the open setup (ones it has by number and name are left)").clicked()
                                {
                                    act = Some(Act::ToolsToSetup);
                                }
                            }
                        });
                        if changed {
                            m.confirm_delete = false;
                        }
                    });
                    ui.separator();
                    let saved = mf::read(&id).ok();
                    let dirty = saved.as_ref() != Some(&*f);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
                            act = Some(Act::Save);
                        }
                        if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                            act = Some(Act::Revert);
                        }
                        if dirty {
                            ui.label(RichText::new("unsaved changes").color(theme::warn()).size(11.5));
                        }
                    });
                });
            });
        });
    if !open {
        app.cam.machines.open = false;
    }
    if let Some(a) = act {
        run(app, a);
    }
}

/// The settings people change most; the rest stay as they are.
fn settings_rows(ui: &mut Ui, s: &mut MachineSettings) -> bool {
    let mut ch = false;
    let num = |ui: &mut Ui, v: &mut f64, suffix: &str, speed: f64| ui.add(egui::DragValue::new(v).speed(speed).max_decimals(3).suffix(suffix)).changed();
    theme::row(ui, "Post", |ui| {
        egui::ComboBox::from_id_salt("machine-post").selected_text(cam::POSTS.iter().find(|p| p.0 == s.post).map(|p| p.1).unwrap_or(&s.post)).show_ui(ui, |ui| {
            for (k, l) in cam::POSTS {
                ch |= ui.selectable_value(&mut s.post, k.to_string(), l).changed();
            }
        });
    });
    theme::row(ui, "Spindle rpm", |ui| {
        ch |= num(ui, &mut s.min_rpm, " min", 100.0);
        ch |= num(ui, &mut s.max_rpm, " max", 100.0);
    });
    let mc = &mut s.machine;
    theme::row(ui, "Spindle power", |ui| {
        ch |= num(ui, &mut mc.spindle_power, " W", 10.0);
        ch |= num(ui, &mut mc.spindle_efficiency, " eff", 0.01);
    });
    theme::row(ui, "Rated at", |ui| ch |= num(ui, &mut mc.spindle_rated_rpm, " rpm", 100.0));
    theme::row(ui, "Below rated", |ui| {
        ch |= num(ui, &mut mc.spindle_low_torque, " torque", 0.01);
        ui.label("at");
        ch |= num(ui, &mut mc.spindle_low_rpm, " rpm", 100.0);
    });
    theme::row(ui, "Above rated", |ui| ch |= num(ui, &mut mc.spindle_above_rated, " power", 0.01));
    theme::row(ui, "Load limits", |ui| {
        ch |= num(ui, &mut mc.spindle_never_exceed, " never", 0.01);
        ch |= num(ui, &mut mc.spindle_caution, " caution", 0.01);
    });
    theme::row(ui, "Feeds", |ui| {
        ch |= num(ui, &mut mc.max_feed, " max", 10.0);
        ch |= num(ui, &mut mc.link_feed, " link", 10.0);
    });
    theme::row(ui, "Rapids", |ui| {
        ch |= num(ui, &mut s.rapid_rate, " XY", 10.0);
        ch |= num(ui, &mut mc.rapid_z, " Z", 10.0);
    });
    theme::row(ui, "Max chamfer cut", |ui| ch |= num(ui, &mut mc.max_chamfer_cut, " mm", 0.01));
    theme::row(ui, "Spin-up", |ui| ch |= num(ui, &mut mc.spin_up, " s", 0.1));
    theme::row(ui, "Tool changer", |ui| {
        ch |= ui.checkbox(&mut mc.tool_changer, "").changed();
        if mc.tool_changer {
            ch |= ui
                .add(egui::DragValue::new(&mut mc.tool_pockets).range(0..=200).custom_formatter(|x, _| if x == 0.0 { "pockets?".into() } else { format!("{x} pockets") }))
                .on_hover_text("Pockets in the changer: the setup sheet flags a job that needs more, or a tool numbered past them. 0: not known")
                .changed();
        }
    });
    ui.label(RichText::new("Feeds mm/min. The power curve, limits and other settings are explained on the setup's Machine section.").color(theme::muted()).size(11.0));
    ch
}

fn run(app: &mut App, a: Act) {
    let done = |app: &mut App, msg: String| app.flash_info(msg, Some(std::time::Duration::from_secs(3)));
    let fail = |app: &mut App, e: String| app.flash(e, ToastKind::Error);
    match a {
        Act::Sync => match mf::sync() {
            Ok(r) => {
                let mut parts = vec![];
                for (what, v) in [("sent", &r.pushed), ("installed or updated", &r.pulled)] {
                    if !v.is_empty() {
                        parts.push(format!("{what}: {}", v.join(", ")));
                    }
                }
                for (id, copy) in &r.conflicts {
                    parts.push(format!("{id} changed on both: theirs is {copy}"));
                }
                parts.extend(r.errors.iter().cloned());
                if parts.is_empty() {
                    parts.push("all the same".into());
                }
                let msg = format!("Machines with {}: {}", r.host, parts.join("; "));
                if r.errors.is_empty() {
                    done(app, msg)
                } else {
                    fail(app, msg)
                }
                app.cam.machines.reload();
                let id = app.cam.machines.selected.clone();
                app.cam.machines.select(id);
            }
            Err(e) => fail(app, format!("Could not sync the machines: {e}")),
        },
        Act::Import => {
            let Some(p) = rfd::FileDialog::new().add_filter("rCAD machine", &[mf::EXT]).pick_file() else { return };
            match mf::import(&p, None, false) {
                Ok(r) => {
                    let extra =
                        if r.dropped_aliases.is_empty() { String::new() } else { format!(" (old names left to the machine that has them: {})", r.dropped_aliases.join(", ")) };
                    done(app, format!("Installed {} as {}{extra}", r.name, r.id));
                    app.cam.machines.reload();
                    app.cam.machines.select(Some(r.id));
                }
                Err(e) => fail(app, format!("Could not import the machine: {e}")),
            }
        }
        Act::Export(id) => {
            let Some(p) = rfd::FileDialog::new().add_filter("rCAD machine", &[mf::EXT]).set_file_name(format!("{id}.{}", mf::EXT)).save_file() else { return };
            let p = if p.extension().is_none() { p.with_extension(mf::EXT) } else { p };
            match mf::export(&id, &p) {
                Ok(n) => done(app, format!("Saved {} ({})", p.display(), kb(n))),
                Err(e) => fail(app, format!("Could not export: {e}")),
            }
        }
        Act::Duplicate(id, new) => match mf::duplicate(&id, &new, None) {
            Ok(n) => {
                done(app, format!("Copied {id} to {n}"));
                app.cam.machines.reload();
                app.cam.machines.select(Some(n));
            }
            Err(e) => fail(app, e),
        },
        Act::Delete(id) => match mf::delete(&id) {
            Ok(to) => {
                done(app, format!("Moved {id} to {}", to.display()));
                app.cam.machines.reload();
                let first = app.cam.machines.list.as_ref().and_then(|l| l.first()).map(|s| s.id.clone());
                app.cam.machines.select(first);
            }
            Err(e) => fail(app, e),
        },
        Act::Save => {
            let Some(mut f) = app.cam.machines.draft.clone() else { return };
            match mf::save(&mut f) {
                Ok(_) => {
                    done(app, format!("Saved {} (revision {})", f.name, f.revision));
                    app.cam.machines.draft = Some(f);
                    app.cam.machines.reload();
                }
                Err(e) => fail(app, e),
            }
        }
        Act::Revert => {
            let id = app.cam.machines.selected.clone();
            app.cam.machines.select(id);
        }
        Act::TakeSettings => {
            let Some(c) = crate::cam_ui::cam(app) else { return };
            let mut s = MachineSettings::of(c);
            s.machine.model = String::new();
            if let Some(f) = app.cam.machines.draft.as_mut() {
                f.settings = Some(s);
            }
        }
        Act::TakeTools => {
            let Some(c) = crate::cam_ui::cam(app) else { return };
            let tools = c.tools.clone();
            if let Some(f) = app.cam.machines.draft.as_mut() {
                for t in tools {
                    match f.tools.iter_mut().find(|x| x.number == t.number && x.name == t.name) {
                        Some(x) => *x = t,
                        None => f.tools.push(t),
                    }
                }
                f.tools.sort_by_key(|t| t.number);
            }
        }
        Act::ToolsToSetup => {
            let tools = app.cam.machines.draft.as_ref().map(|f| f.tools.clone()).unwrap_or_default();
            let Some(c) = crate::cam_ui::cam_mut(app) else { return };
            let mut n = 0;
            for mut t in tools {
                if c.tools.iter().any(|x| x.number == t.number && x.name == t.name) {
                    continue;
                }
                t.id = c.next_id;
                c.next_id += 1;
                c.tools.push(t);
                n += 1;
            }
            done(app, format!("Added {n} tools to the setup"));
        }
        Act::UseInSetup(id) => {
            if let Some(c) = crate::cam_ui::cam_mut(app) {
                c.machine.model = id.clone();
            }
            app.cam.sim = None;
            app.cam.scene_dirty = true;
            done(app, format!("The setup now runs on {id}"));
        }
        Act::EditGeometry(r) => crate::cam_machine_ui::edit(app, &r),
        Act::MakeDefault(id) => match mf::set_default(&id) {
            Ok(()) => done(app, format!("New setups start from {id}")),
            Err(e) => fail(app, e),
        },
    }
}
