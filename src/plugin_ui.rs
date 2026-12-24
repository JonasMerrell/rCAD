//! Plugins in the editor (see `plugin`): their features on the toolbar and in the command palette,
//! their commands (with a form) and exporters, the "trust this plugin?" question, the offer to update
//! a document's copy of a plugin feature, and the plugin manager.
//!
//! Commands and exporters run in a child process (`rcad plugin run`) on a copy of the document, so a
//! slow or broken script never stops the editor; a command's result comes back as one undo step.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{RichText, Ui};
use serde_json::{Value, json};

use crate::app::{App, ToastKind};
use crate::plugin::{self, Plugin, Store};
use crate::theme;

#[derive(Default)]
pub struct PluginUi {
    /// The manager window.
    pub open: bool,
    list: Vec<Plugin>,
    broken: Vec<(PathBuf, String)>,
    scanned: Option<Instant>,
    /// What the install field holds.
    source: String,
    index: Option<Result<plugin::Index, String>>,
    index_rx: Option<Receiver<Result<plugin::Index, String>>>,
    /// An install or a run going on in the background: what it is, and its outcome.
    busy: Option<(String, Receiver<Job>)>,
    /// Plugins to ask "trust this plugin?" about, in turn.
    ask: Vec<String>,
    asked_at_start: bool,
    /// Plugins asked about since a copy from another source replaced them, with that source.
    asked_moved: std::collections::HashSet<(String, Option<String>)>,
    form: Option<Form>,
    /// Plugin features the user chose to keep at the document's version, this session.
    kept: std::collections::HashSet<String>,
    updates: Vec<plugin::Update>,
    updates_for: Option<(u64, Instant)>,
    /// What each trusted process plugin offers (from plugins.json; its program isn't started for this).
    caps: std::collections::HashMap<String, crate::plugin_proc::Caps>,
    /// Process plugins' form panels that are open.
    panels: Vec<OpenPanel>,
}

struct OpenPanel {
    plugin: String,
    panel: crate::plugin_proc::Panel,
    values: Vec<String>,
    message: String,
}

/// A command anywhere: a Rhai one from plugin.toml or a process plugin's.
#[derive(Clone)]
struct AnyCommand {
    name: String,
    description: String,
    inputs: Vec<plugin::ParamDecl>,
    toolbar: bool,
}

enum Job {
    Installed(Result<Plugin, String>),
    Ran { what: String, studio: usize, panel: Option<(String, String)>, out: Result<(Option<PathBuf>, Value), String> },
}

/// A command's or exporter's form.
struct Form {
    plugin: String,
    name: String,
    exporter: Option<String>,
    /// A process plugin's panel button: the action's id (`name` is the panel's).
    action: Option<String>,
    inputs: Vec<plugin::ParamDecl>,
    values: Vec<String>,
}

fn store() -> Store {
    Store::user()
}

impl PluginUi {
    /// The installed plugins, read from disk at most every few seconds.
    fn refresh(&mut self, force: bool) {
        if force || self.scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            let s = store();
            (self.list, self.broken) = s.scan();
            self.caps = self.list.iter().filter(|p| p.active()).filter_map(|p| s.capabilities(p).map(|c| (p.id().to_string(), c))).collect();
            self.scanned = Some(Instant::now());
        }
    }

    pub fn active(&mut self) -> Vec<Plugin> {
        self.refresh(false);
        self.list.iter().filter(|p| p.active()).cloned().collect()
    }

    /// A plugin's commands: from its plugin.toml, or what its program offers.
    fn commands(&self, p: &Plugin) -> Vec<AnyCommand> {
        let mut v: Vec<AnyCommand> =
            p.manifest.commands.iter().map(|c| AnyCommand { name: c.name.clone(), description: c.description.clone(), inputs: c.inputs.clone(), toolbar: c.toolbar }).collect();
        if let Some(c) = self.caps.get(p.id()) {
            v.extend(c.commands.iter().map(|c| AnyCommand { name: c.name.clone(), description: c.description.clone(), inputs: c.inputs.clone(), toolbar: c.toolbar }));
        }
        v
    }

    fn panels(&self, p: &Plugin) -> Vec<crate::plugin_proc::Panel> {
        self.caps.get(p.id()).map(|c| c.panels.clone()).unwrap_or_default()
    }
}

// ---------------------------------------------------------------- toolbar and palette

/// A "Plugins" menu with every active plugin's features and commands, plus a button for each command
/// that asked for one. Features already in the document have their own buttons (`script_ui::toolbar`).
pub fn toolbar(app: &mut App, ui: &mut Ui, ready: bool) {
    let plugins = app.plugins.active();
    if plugins.is_empty() {
        return;
    }
    let mut pick: Option<(String, Option<String>)> = None;
    let mut panel_pick: Option<(String, String)> = None;
    let r = ui.add_enabled_ui(ready, |ui| {
        ui.menu_image_text_button(crate::icons::image("wand", 16.0).tint(theme::icon()), "Plugins", |ui| {
            ui.set_min_width(220.0);
            for p in plugins.iter().filter(|p| !p.manifest.features.is_empty() || !app.plugins.commands(p).is_empty() || !app.plugins.panels(p).is_empty()) {
                ui.label(RichText::new(&p.manifest.plugin.name).color(theme::muted()).size(11.0));
                for f in &p.manifest.features {
                    if ui.add(egui::Button::image_and_text(crate::icons::image("wand", 15.0).tint(theme::icon()), &f.name)).on_hover_text(&f.description).clicked() {
                        pick = Some((f.name.clone(), None));
                        ui.close();
                    }
                }
                for c in app.plugins.commands(p) {
                    if ui.add(egui::Button::image_and_text(crate::icons::image("play", 15.0).tint(theme::icon()), format!("{}…", c.name))).on_hover_text(&c.description).clicked()
                    {
                        pick = Some((c.name.clone(), Some(p.id().to_string())));
                        ui.close();
                    }
                }
                for x in app.plugins.panels(p) {
                    let icon = if x.kind == "web" { "globe" } else { "settings" };
                    if ui.add(egui::Button::image_and_text(crate::icons::image(icon, 15.0).tint(theme::icon()), x.shown())).on_hover_text("a panel of this plugin").clicked() {
                        panel_pick = Some((p.id().to_string(), x.id.clone()));
                        ui.close();
                    }
                }
            }
            ui.separator();
            if ui.button("Manage plugins…").clicked() {
                pick = Some((String::new(), Some(String::new())));
                ui.close();
            }
        });
    });
    r.response.on_hover_text("Features and commands from installed plugins");
    if let Some((id, pn)) = panel_pick {
        open_panel(app, &id, &pn);
    }
    for p in &plugins {
        for c in app.plugins.commands(p).into_iter().filter(|c| c.toolbar) {
            let tip = format!("{}\n{} · plugin {}", c.description, c.name, p.id());
            if app.tool_button(ui, "play", &c.name, tip.trim(), false, false, ready).clicked() {
                pick = Some((c.name.clone(), Some(p.id().to_string())));
            }
        }
    }
    match pick {
        Some((n, None)) => start_feature(app, &n),
        Some((n, Some(id))) if n.is_empty() && id.is_empty() => app.plugins.open = true,
        Some((n, Some(id))) => palette_run(app, PaletteAct::Command(id, n)),
        None => {}
    }
}

/// Start a plugin feature: the document gets its copy of the script, then the feature dialog opens.
pub fn start_feature(app: &mut App, name: &str) {
    if !app.kernel_ready() {
        return;
    }
    match plugin::embed(&store(), &mut app.doc, name) {
        Ok(Some(i)) => crate::script_ui::start(app, i),
        Ok(None) => app.flash(format!("No installed plugin has {name}"), ToastKind::Error),
        Err(e) => app.flash(e, ToastKind::Error),
    }
}

/// What the command palette offers from plugins: (label, group, icon, what to do).
pub fn palette_entries(app: &App) -> Vec<(String, &'static str, &'static str, PaletteAct)> {
    let mut v = vec![(String::from("Plugins…"), "Plugins", "settings", PaletteAct::Manager)];
    if !matches!(app.tab, crate::workspace::Tab::Studio(_)) || app.sketch.is_some() {
        return v;
    }
    for p in app.plugins.list.iter().filter(|p| p.active()) {
        for f in &p.manifest.features {
            v.push((f.name.clone(), "Feature", "wand", PaletteAct::Feature(f.name.clone())));
        }
        for c in app.plugins.commands(p) {
            v.push((c.name.clone(), "Plugin", "play", PaletteAct::Command(p.id().to_string(), c.name.clone())));
        }
        for x in app.plugins.panels(p) {
            v.push((x.shown().to_string(), "Plugin", "settings", PaletteAct::Panel(p.id().to_string(), x.id.clone())));
        }
        for x in &p.manifest.exporters {
            v.push((format!("Export {}…", x.name), "Export", "export", PaletteAct::Exporter(p.id().to_string(), x.name.clone())));
        }
    }
    v
}

#[derive(Clone, Debug)]
pub enum PaletteAct {
    Manager,
    Feature(String),
    Command(String, String),
    Exporter(String, String),
    Panel(String, String),
}

pub fn palette_run(app: &mut App, a: PaletteAct) {
    match a {
        PaletteAct::Manager => app.plugins.open = true,
        PaletteAct::Feature(n) => start_feature(app, &n),
        PaletteAct::Panel(id, pn) => open_panel(app, &id, &pn),
        PaletteAct::Command(id, n) | PaletteAct::Exporter(id, n) => {
            let Some(p) = app.plugins.active().into_iter().find(|p| p.id() == id) else { return };
            if let Some(c) = app.plugins.commands(&p).into_iter().find(|c| c.name == n) {
                let inputs = c.inputs.clone();
                open_form(app, &p, &n, None, &inputs);
            } else if let Some(x) = p.manifest.exporters.iter().find(|x| x.name == n) {
                let (inputs, ext) = (x.inputs.clone(), x.extension.clone());
                open_form(app, &p, &n, Some(ext), &inputs);
            }
        }
    }
}

/// File → Export entries for plugin exporters.
pub fn export_menu(app: &mut App, ui: &mut Ui) {
    for p in app.plugins.active() {
        for x in &p.manifest.exporters {
            if ui.button(format!("{} (.{})", x.name, x.extension)).on_hover_text(format!("{}\nplugin {}", x.description, p.id())).clicked() {
                let (inputs, ext) = (x.inputs.clone(), x.extension.clone());
                open_form(app, &p, &x.name, Some(ext), &inputs);
                ui.close();
            }
        }
    }
}

// ---------------------------------------------------------------- running commands and exporters

fn open_form(app: &mut App, p: &Plugin, name: &str, exporter: Option<String>, inputs: &[plugin::ParamDecl]) {
    let form =
        Form { plugin: p.id().to_string(), name: name.to_string(), exporter, action: None, inputs: inputs.to_vec(), values: inputs.iter().map(|i| i.default_text()).collect() };
    if inputs.is_empty() {
        run(app, form);
    } else {
        app.plugins.form = Some(form);
    }
}

fn run(app: &mut App, form: Form) {
    if app.plugins.busy.is_some() {
        app.flash("A plugin is still running", ToastKind::Info);
        return;
    }
    let out = match &form.exporter {
        Some(ext) => {
            let Some(p) = app.save_file_dialog(
                &form.name,
                &[ext.as_str()],
                format!("{}.{ext}", app.path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "part".into())),
            ) else {
                return;
            };
            Some(p)
        }
        None => None,
    };
    // the document as it is now, for the child process
    let mut ws = app.ws.clone();
    if let Some(s) = ws.studios.get_mut(app.cur_studio) {
        s.doc = app.doc.clone();
    }
    let dir = std::env::temp_dir().join(format!("rcad-plugin-run-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let input = dir.join("in.json");
    if let Err(e) = std::fs::write(&input, ws.to_json()) {
        app.flash(format!("Can't run {}: {e}", form.name), ToastKind::Error);
        return;
    }
    let result = out.clone().unwrap_or_else(|| dir.join("out.json"));
    let mut vals = serde_json::Map::new();
    for (d, v) in form.inputs.iter().zip(&form.values) {
        vals.insert(d.name.clone(), json!(v));
    }
    let studio = app.cur_studio;
    let (tx, rx) = channel();
    let what = form.name.clone();
    let is_export = form.exporter.is_some();
    let panel = form.action.as_ref().map(|_| (form.plugin.clone(), form.name.clone()));
    let mut args: Vec<String> = vec![
        "plugin".into(),
        "run".into(),
        form.plugin.clone(),
        form.name.clone(),
        "--doc".into(),
        input.display().to_string(),
        "--studio".into(),
        studio.to_string(),
        "--inputs".into(),
        Value::Object(vals).to_string(),
        "--out".into(),
        result.display().to_string(),
    ];
    if let Some(a) = &form.action {
        args.extend(["--action".into(), a.clone()]);
    }
    std::thread::spawn(move || {
        let exe = std::env::current_exe().unwrap_or_else(|_| "rcad".into());
        let r = std::process::Command::new(exe).args(&args).output();
        let out = match r {
            Ok(o) if o.status.success() => {
                let last = String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("{}").to_string();
                Ok((if is_export { None } else { Some(result) }, serde_json::from_str(&last).unwrap_or(json!({}))))
            }
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("it failed").to_string()),
            Err(e) => Err(e.to_string()),
        };
        let _ = tx.send(Job::Ran { what: what.clone(), studio, panel, out });
    });
    app.plugins.busy = Some((format!("Running {}…", form.name), rx));
}

fn finish(app: &mut App, job: Job) {
    match job {
        Job::Installed(Ok(p)) => {
            app.plugins.refresh(true);
            app.flash_info(format!("Installed {} {}", p.manifest.plugin.name, p.manifest.plugin.version), Some(Duration::from_secs(3)));
            if !p.trusted {
                app.plugins.ask.push(p.id().to_string());
            }
        }
        Job::Installed(Err(e)) => app.flash(format!("Couldn't install: {e}"), ToastKind::Error),
        Job::Ran { what, out: Err(e), .. } => app.flash(format!("{what}: {e}"), ToastKind::Error),
        Job::Ran { what, studio, panel, out: Ok((doc, v)) } => {
            // a panel's button: the plugin may send the panel back changed, and a message for it
            if let Some((id, pn)) = &panel {
                if let Some(op) = app.plugins.panels.iter_mut().find(|o| o.plugin == *id && o.panel.id == *pn) {
                    if let Ok(new) = serde_json::from_value::<crate::plugin_proc::Panel>(v["result"]["panel"].clone()) {
                        let keep: std::collections::HashMap<String, String> = op.panel.fields.iter().map(|f| f.name.clone()).zip(op.values.iter().cloned()).collect();
                        op.values = new.fields.iter().map(|f| keep.get(&f.name).cloned().unwrap_or_else(|| f.default_text())).collect();
                        op.panel = new;
                    }
                    op.message = v["result"]["message"].as_str().unwrap_or("").to_string();
                }
            }
            let said = match &v["result"] {
                Value::String(s) if !s.is_empty() => format!(": {s}"),
                _ => String::new(),
            };
            match doc {
                None => app.flash_info(format!("{what}: saved {}", v["saved"].as_str().unwrap_or("")), Some(Duration::from_secs(4))),
                Some(path) => {
                    let ws = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| crate::workspace::Workspace::from_json(&t));
                    match ws {
                        Ok(ws) if studio == app.cur_studio => {
                            if app.sketch.is_some() {
                                crate::sketcher::finish(app);
                            }
                            app.dialog = None;
                            let grew = ws.studios.len() > app.ws.studios.len();
                            app.ws_checkpoint(format!("plugin command {what}"), None, grew);
                            app.ws = ws;
                            app.asm.carried = None;
                            app.doc = app.ws.studios.get(app.cur_studio).map(|s| s.doc.clone()).unwrap_or_default();
                            app.changed();
                            app.ws_mark();
                            app.flash_info(format!("{what}{said}"), Some(Duration::from_secs(4)));
                        }
                        Ok(_) => app.flash("The Part Studio changed while the command ran; its result was dropped", ToastKind::Error),
                        Err(e) => app.flash(format!("{what}: {e}"), ToastKind::Error),
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- every frame

pub fn frame(app: &mut App, ctx: &egui::Context) {
    app.plugins.refresh(false);
    if !app.plugins.asked_at_start {
        app.plugins.asked_at_start = true;
        app.plugins.refresh(true);
        // installed elsewhere (a copied folder, `rcad plugin install` without --trust): ask once
        let ids: Vec<String> = app.plugins.list.iter().filter(|p| p.enabled && !p.trusted).map(|p| p.id().to_string()).collect();
        app.plugins.ask.extend(ids);
    }
    // a trusted plugin was replaced by one from elsewhere (by an agent, say): ask again, once
    let moved: Vec<(String, Option<String>)> = app.plugins.list.iter().filter(|p| p.enabled && p.trusted_from.is_some()).map(|p| (p.id().to_string(), p.source.clone())).collect();
    for m in moved {
        if !app.plugins.ask.contains(&m.0) && !app.plugins.asked_moved.contains(&m) {
            app.plugins.ask.push(m.0.clone());
        }
        app.plugins.asked_moved.insert(m);
    }
    if let Some((_, rx)) = &app.plugins.busy {
        ctx.request_repaint_after(Duration::from_millis(200));
        if let Ok(job) = rx.try_recv() {
            app.plugins.busy = None;
            finish(app, job);
        }
    }
    if let Some(rx) = &app.plugins.index_rx {
        if let Ok(r) = rx.try_recv() {
            app.plugins.index = Some(r);
            app.plugins.index_rx = None;
        }
    }
    trust_dialog(app, ctx);
    form_window(app, ctx);
    panel_windows(app, ctx);
    manager(app, ctx);
    update_offer(app, ctx);
}

fn trust_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(id) = app.plugins.ask.first().cloned() else { return };
    app.plugins.refresh(false);
    let Some(p) = app.plugins.list.iter().find(|p| p.id() == id).cloned() else {
        app.plugins.ask.remove(0);
        return;
    };
    if p.trusted {
        app.plugins.ask.remove(0);
        return;
    }
    let i = &p.manifest.plugin;
    let mut decided: Option<Option<bool>> = None;
    egui::Window::new("Trust this plugin?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(format!("{} {}", i.name, i.version)).strong().size(15.0));
        let by = [if i.author.is_empty() { None } else { Some(format!("by {}", i.author)) }, if i.license.is_empty() { None } else { Some(i.license.clone()) }]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        if !by.is_empty() {
            ui.label(RichText::new(by).color(theme::muted()));
        }
        if !i.description.is_empty() {
            ui.label(&i.description);
        }
        ui.add_space(6.0);
        ui.label(RichText::new("IT ADDS").color(theme::muted()).size(11.0).strong());
        for l in p.manifest.provides() {
            ui.label(format!("• {l}"));
        }
        ui.add_space(6.0);
        ui.label(RichText::new("IT MAY").color(theme::muted()).size(11.0).strong());
        if !p.manifest.features.is_empty() {
            ui.label("• build shapes in your documents (feature scripts never reach files or the network)");
        }
        if !p.manifest.commands.is_empty() || !p.manifest.exporters.is_empty() {
            ui.label("• change the open document when you run one of its commands");
        }
        for perm in &i.permissions {
            let what = plugin::PERMISSIONS.iter().find(|(k, _)| k == perm).map(|(_, d)| *d).unwrap_or("");
            ui.label(RichText::new(format!("• {perm}: {what}")).color(theme::error_soft()));
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = p.dir.display().to_string();
        let dir = if !home.is_empty() && dir.starts_with(&home) { format!("~{}", &dir[home.len()..]) } else { dir };
        if let Some(was) = &p.trusted_from {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("You trusted {} from {was}. This copy comes from somewhere else.", i.id)).color(theme::error_soft()));
        }
        ui.label(RichText::new(match &p.source {
            Some(s) => format!("From {s}, in {dir}"),
            None => format!("In {dir}"),
        }).color(theme::muted()).size(11.0));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Trust").strong()).clicked() {
                decided = Some(Some(true));
            }
            if ui.button("Disable it").clicked() {
                decided = Some(Some(false));
            }
            if ui.button("Not now").clicked() {
                decided = Some(None);
            }
        });
    });
    if let Some(d) = decided {
        app.plugins.ask.remove(0);
        // (installed anew from somewhere else while the question was open: it was about another copy)
        let same = store().get(&id).is_some_and(|now| now.source == p.source && now.manifest.plugin.permissions == i.permissions);
        let r = match d {
            Some(true) if !same => {
                app.plugins.ask.insert(0, id.clone());
                Ok(())
            }
            Some(true) => store().trust(&id),
            Some(false) => store().set_enabled(&id, false),
            None => Ok(()),
        };
        if let Err(e) = r {
            app.flash(e, ToastKind::Error);
        }
        app.plugins.refresh(true);
    }
}

fn form_window(app: &mut App, ctx: &egui::Context) {
    let Some(f) = &mut app.plugins.form else { return };
    let mut go = false;
    let mut shown = true;
    egui::Window::new(&f.name).open(&mut shown).collapsible(false).resizable(false).show(ctx, |ui| {
        egui::Grid::new("plugin-form").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for (d, v) in f.inputs.iter().zip(f.values.iter_mut()) {
                ui.label(d.shown());
                match d.kind.as_str() {
                    "bool" => {
                        let mut b = matches!(v.trim(), "true" | "1" | "yes");
                        if ui.checkbox(&mut b, "").changed() {
                            *v = b.to_string();
                        }
                    }
                    "image" => {
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(v).desired_width(180.0).hint_text("a photo"));
                            if ui.button("…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg"]).pick_file() {
                                    *v = p.display().to_string();
                                }
                            }
                        });
                    }
                    _ => {
                        ui.add(egui::TextEdit::singleline(v).desired_width(180.0));
                    }
                }
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        if ui.button(RichText::new(if f.exporter.is_some() { "Export…" } else { "Run" }).strong()).clicked() {
            go = true;
        }
    });
    if go {
        if let Some(f) = app.plugins.form.take() {
            run(app, f);
        }
    } else if !shown {
        app.plugins.form = None;
    }
}

/// A banner offering the installed plugin's copy of features this document has an older copy of.
fn update_offer(app: &mut App, ctx: &egui::Context) {
    if !matches!(app.tab, crate::workspace::Tab::Studio(_)) || app.sketch.is_some() || app.dialog.is_some() {
        return;
    }
    let h = app.session.cur_hash;
    if app.plugins.updates_for.is_none_or(|(k, t)| k != h || t.elapsed() > Duration::from_secs(5)) {
        app.plugins.updates_for = Some((h, Instant::now()));
        app.plugins.updates = if app.doc.custom_features.iter().any(|d| d.plugin.is_some()) { plugin::updates(&store(), &app.doc) } else { vec![] };
    }
    let kept = &app.plugins.kept;
    let Some(u) = app.plugins.updates.iter().find(|u| !kept.contains(&format!("{}@{}", u.feature, u.installed_version))).cloned() else { return };
    let mut act = None;
    let r = app.viewport_rect;
    egui::Area::new(egui::Id::new("plugin-update")).fixed_pos(egui::pos2(r.center().x - 230.0, r.top() + 10.0)).order(egui::Order::Foreground).show(ctx, |ui| {
        egui::Frame::new().fill(theme::window()).stroke(egui::Stroke::new(1.0, theme::border())).corner_radius(8).inner_margin(10).show(ui, |ui| {
            ui.set_width(460.0);
            let same = u.document_version == u.installed_version;
            ui.label(if same {
                format!("{} in this document differs from the installed plugin {} {}.", u.feature, u.plugin, u.installed_version)
            } else {
                format!("{} in this document is from {} {}; {} is installed.", u.feature, u.plugin, u.document_version, u.installed_version)
            });
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("Use the installed version").strong())
                    .on_hover_text("Replace the document's copy of the script; its features rebuild (one undo step)")
                    .clicked()
                {
                    act = Some(true);
                }
                if ui.button("Keep this document's").clicked() {
                    act = Some(false);
                }
            });
        });
    });
    match act {
        Some(true) => {
            app.checkpoint();
            match plugin::apply_update(&store(), &mut app.doc, &u.feature) {
                Ok(_) => {
                    app.changed();
                    app.flash_info(format!("{} updated to {} {}", u.feature, u.plugin, u.installed_version), Some(Duration::from_secs(3)));
                }
                Err(e) => app.flash(e, ToastKind::Error),
            }
            app.plugins.updates_for = None;
        }
        Some(false) => {
            app.plugins.kept.insert(format!("{}@{}", u.feature, u.installed_version));
        }
        None => {}
    }
}

// ---------------------------------------------------------------- the manager

fn manager(app: &mut App, ctx: &egui::Context) {
    if !app.plugins.open {
        return;
    }
    app.plugins.refresh(false);
    let mut shown = true;
    let mut action: Option<(String, &'static str)> = None;
    let mut install: Option<String> = None;
    let mut fetch = false;
    let newer: Vec<(String, String, String)> = match &app.plugins.index {
        Some(Ok(ix)) => plugin::newer_in_index(&app.plugins.list, ix),
        _ => vec![],
    };
    let busy = app.plugins.busy.as_ref().map(|b| b.0.clone());
    let screen = ctx.content_rect();
    egui::Window::new("Plugins").open(&mut shown).default_size([620f32.min(screen.width() - 16.0), 520f32.min(screen.height() - 100.0)]).constrain(true).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} installed", app.plugins.list.len())).color(theme::muted()));
            if ui.small_button("Open the plugins folder").clicked() {
                let d = store().dir;
                let _ = std::fs::create_dir_all(&d);
                crate::printing::open_url(&d.display().to_string());
            }
        });
        egui::ScrollArea::vertical().max_height(280.0).id_salt("installed").show(ui, |ui| {
            for p in app.plugins.list.clone() {
                let i = &p.manifest.plugin;
                egui::Frame::new().stroke(egui::Stroke::new(1.0, theme::border())).corner_radius(6).inner_margin(8).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let mut on = p.enabled;
                        if ui.checkbox(&mut on, RichText::new(&i.name).strong()).on_hover_text("Enabled: its features and commands are offered").changed() {
                            action = Some((p.id().to_string(), if on { "enable" } else { "disable" }));
                        }
                        ui.label(RichText::new(format!("{} · {}", i.version, i.id)).color(theme::muted()));
                        if !p.trusted {
                            ui.label(RichText::new("not trusted").color(theme::error_soft()));
                        }
                        if !p.manifest.fits_rcad() {
                            ui.label(RichText::new(format!("needs rCAD {}", i.min_rcad)).color(theme::error_soft()));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Remove").on_hover_text("Documents that use its features keep their own copies").clicked() {
                                action = Some((p.id().to_string(), "remove"));
                            }
                            if !p.trusted && ui.small_button("Trust…").clicked() {
                                action = Some((p.id().to_string(), "ask"));
                            }
                            if let Some((_, _, v)) = newer.iter().find(|n| n.0 == p.id()) {
                                if ui.small_button(format!("Update to {v}")).clicked() {
                                    action = Some((p.id().to_string(), "update"));
                                }
                            }
                        });
                    });
                    if !i.description.is_empty() {
                        ui.label(&i.description);
                    }
                    let mut meta = vec![];
                    if !i.author.is_empty() {
                        meta.push(format!("by {}", i.author));
                    }
                    if !i.license.is_empty() {
                        meta.push(i.license.clone());
                    }
                    meta.push(if i.permissions.is_empty() { "no permissions".into() } else { format!("permissions: {}", i.permissions.join(", ")) });
                    ui.label(RichText::new(meta.join(" · ")).color(theme::muted()).size(11.0));
                    ui.label(RichText::new(p.manifest.provides().join(" · ")).color(theme::muted()).size(11.0));
                    if let Some(s) = &p.source {
                        ui.label(RichText::new(format!("from {s}")).color(theme::muted()).size(11.0));
                    }
                });
            }
            for (d, e) in &app.plugins.broken {
                ui.label(RichText::new(format!("{}: {e}", d.display())).color(theme::error_soft()));
            }
        });
        ui.separator();
        ui.label(RichText::new("INSTALL").color(theme::muted()).size(11.0).strong());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut app.plugins.source).desired_width(380.0).hint_text("a git URL, a .zip, a folder, or a plugin id"));
            if ui.add_enabled(busy.is_none() && !app.plugins.source.trim().is_empty(), egui::Button::new("Install")).clicked() {
                install = Some(app.plugins.source.trim().to_string());
            }
            if ui.button("Folder…").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    app.plugins.source = d.display().to_string();
                }
            }
        });
        if let Some(b) = &busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(b);
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("FROM RCAD-PLUGINS").color(theme::muted()).size(11.0).strong());
            if ui.small_button(if app.plugins.index.is_some() { "Refresh" } else { "Look" }).clicked() {
                fetch = true;
            }
            if app.plugins.index_rx.is_some() {
                ui.spinner();
            }
        });
        match &app.plugins.index {
            None => {
                ui.label(RichText::new("The public plugin collection: github.com/JonasMerrell/rcad-plugins").color(theme::muted()));
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::error_soft()));
            }
            Some(Ok(ix)) => {
                egui::ScrollArea::vertical().max_height(180.0).id_salt("index").show(ui, |ui| {
                    for e in &ix.plugins {
                        ui.horizontal(|ui| {
                            let have = app.plugins.list.iter().any(|p| p.id() == e.id);
                            if ui.add_enabled(!have && busy.is_none(), egui::Button::new(if have { "Installed" } else { "Install" })).clicked() {
                                install = Some(e.id.clone());
                            }
                            ui.label(RichText::new(format!("{} {}", e.name, e.version)).strong());
                            ui.label(RichText::new(&e.description).color(theme::muted()));
                        });
                    }
                });
            }
        }
    });
    if !shown {
        app.plugins.open = false;
    }
    if fetch {
        let (tx, rx) = channel();
        let url = store().index_url();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(plugin::fetch_index(&url));
            ctx.request_repaint();
        });
        app.plugins.index_rx = Some(rx);
    }
    if let Some(src) = install {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let what = format!("Installing {src}…");
        std::thread::spawn(move || {
            let _ = tx.send(Job::Installed(store().install(&src, false)));
            ctx.request_repaint();
        });
        app.plugins.busy = Some((what, rx));
    }
    if let Some((id, a)) = action {
        let s = store();
        let r = match a {
            "enable" => s.set_enabled(&id, true),
            "disable" => s.set_enabled(&id, false),
            "remove" => s.remove(&id),
            "ask" => {
                app.plugins.ask.insert(0, id.clone());
                Ok(())
            }
            "update" => s.install_from_index(&id, false).map(|p| {
                if !p.trusted {
                    app.plugins.ask.insert(0, id.clone());
                }
            }),
            _ => Ok(()),
        };
        if let Err(e) = r {
            app.flash(e, ToastKind::Error);
        }
        app.plugins.refresh(true);
    }
}

// ---------------------------------------------------------------- process plugins' panels

fn open_panel(app: &mut App, id: &str, panel: &str) {
    app.plugins.refresh(true);
    let Some(p) = app.plugins.active().into_iter().find(|p| p.id() == id) else { return };
    let Some(x) = app.plugins.panels(&p).into_iter().find(|x| x.id == panel) else { return };
    if x.kind == "web" {
        match x.address(&p) {
            Some(url) => crate::web_pages::open_page(app, crate::web_pages::WebPage { name: x.shown().to_string(), url }),
            None => app.flash(format!("{}: the panel has no page", x.shown()), ToastKind::Error),
        }
        return;
    }
    if !app.plugins.panels.iter().any(|o| o.plugin == id && o.panel.id == panel) {
        let values = x.fields.iter().map(|f| f.default_text()).collect();
        app.plugins.panels.push(OpenPanel { plugin: id.to_string(), panel: x, values, message: String::new() });
    }
}

fn panel_windows(app: &mut App, ctx: &egui::Context) {
    let mut close = None;
    let mut press: Option<(usize, String)> = None;
    let busy = app.plugins.busy.is_some();
    for (i, op) in app.plugins.panels.iter_mut().enumerate() {
        let mut shown = true;
        egui::Window::new(op.panel.shown()).id(egui::Id::new(("plugin-panel", &op.plugin, &op.panel.id))).open(&mut shown).resizable(false).show(ctx, |ui| {
            if !op.panel.text.is_empty() {
                ui.label(&op.panel.text);
            }
            egui::Grid::new(("panel-fields", i)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                for (d, v) in op.panel.fields.iter().zip(op.values.iter_mut()) {
                    ui.label(d.shown());
                    if d.kind == "bool" {
                        let mut b = matches!(v.trim(), "true" | "1" | "yes");
                        if ui.checkbox(&mut b, "").changed() {
                            *v = b.to_string();
                        }
                    } else {
                        ui.add(egui::TextEdit::singleline(v).desired_width(160.0));
                    }
                    ui.end_row();
                }
            });
            ui.horizontal(|ui| {
                for a in &op.panel.actions {
                    if ui.add_enabled(!busy, egui::Button::new(if a.label.is_empty() { &a.id } else { &a.label })).clicked() {
                        press = Some((i, a.id.clone()));
                    }
                }
            });
            if !op.message.is_empty() {
                ui.label(RichText::new(&op.message).color(theme::muted()));
            }
            ui.label(RichText::new(format!("plugin {}", op.plugin)).color(theme::muted()).size(10.0));
        });
        if !shown {
            close = Some(i);
        }
    }
    if let Some((i, action)) = press {
        let op = &app.plugins.panels[i];
        let form = Form { plugin: op.plugin.clone(), name: op.panel.id.clone(), exporter: None, action: Some(action), inputs: op.panel.fields.clone(), values: op.values.clone() };
        run(app, form);
    }
    if let Some(i) = close {
        app.plugins.panels.remove(i);
    }
}
