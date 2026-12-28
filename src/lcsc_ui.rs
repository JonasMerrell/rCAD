//! The PCB tab's LCSC section: download the parts list, search it while typing, use a result for
//! the selected part or place it, and check the board's parts before a JLCPCB order.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{RichText, Ui};

use crate::app::{App, ToastKind};
use crate::lcsc::{self, CheckRow, Entry, Found, Job, Kind, List, Query, Status, Used};
use crate::pcb_ui::{self, Sel, Tool};
use crate::theme;

/// The list is let go of (about 100 MB of memory) after this long without a search.
const IDLE: Duration = Duration::from_secs(600);

type Answer = (Option<Arc<List>>, Result<Found, String>);

#[derive(Default)]
pub struct LcUi {
    /// What is on disk (None inside: nothing), read once and after each change.
    status: Option<Option<Status>>,
    job: Option<Job>,
    list: Option<Arc<List>>,
    used: Option<Instant>,
    pub query: Query,
    asked: Option<Query>,
    busy: Option<Receiver<Answer>>,
    found: Found,
    error: String,
    /// The result whose parameters are shown.
    open: Option<u32>,
    boards: u32,
    checking: Option<Receiver<(Option<Arc<List>>, Result<Vec<CheckRow>, String>)>>,
    check: Option<Vec<CheckRow>>,
    confirm_delete: bool,
    /// The entry to fill in on each part placed with the Place tool.
    pub placing: Option<Entry>,
}

fn size(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

fn poll(app: &mut App, ctx: &egui::Context) {
    let u = &mut app.pcb.lcsc;
    if let Some(job) = u.job.clone() {
        let g = job.progress.lock().map(|g| g.clone()).unwrap_or_default();
        if g.finished {
            let u = &mut app.pcb.lcsc;
            u.job = None;
            u.status = None;
            u.list = None;
            u.asked = None;
            u.check = None;
            match g.error {
                Some(_) if job.cancel.load(Ordering::Relaxed) => {}
                Some(e) => app.flash(format!("LCSC parts list: {e}"), ToastKind::Error),
                None => app.flash_info("LCSC parts list ready".to_string(), Some(Duration::from_secs(4))),
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
    let u = &mut app.pcb.lcsc;
    if let Some(rx) = &u.busy {
        match rx.try_recv() {
            Ok((list, r)) => {
                u.busy = None;
                u.list = list;
                u.error.clear();
                match r {
                    Ok(f) => u.found = f,
                    Err(e) => {
                        u.found = Found::default();
                        u.error = e;
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => u.busy = None,
        }
    }
    if let Some(rx) = &u.checking {
        match rx.try_recv() {
            Ok((list, r)) => {
                u.checking = None;
                u.list = list;
                match r {
                    Ok(v) => u.check = Some(v),
                    Err(e) => app.flash(e, ToastKind::Error),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => u.checking = None,
        }
    }
    let u = &mut app.pcb.lcsc;
    if u.list.is_some() {
        match u.used {
            Some(t) if t.elapsed() > IDLE => u.list = None,
            _ => ctx.request_repaint_after(IDLE),
        }
    }
}

/// Run `f` with the list (opened when it isn't yet) off the UI thread.
fn with_list<T: Send + 'static>(u: &mut LcUi, ctx: &egui::Context, f: impl FnOnce(&List) -> Result<T, String> + Send + 'static) -> Receiver<(Option<Arc<List>>, Result<T, String>)> {
    let (tx, rx) = channel();
    let (list, ctx) = (u.list.clone(), ctx.clone());
    u.used = Some(Instant::now());
    std::thread::spawn(move || {
        let list = match list {
            Some(l) => Ok(l),
            None => lcsc::list_dir().ok_or("no cache folder (HOME is not set)".to_string()).and_then(|d| List::open(&d)).map(Arc::new),
        };
        let _ = tx.send(match list {
            Ok(l) => {
                let r = f(&l);
                // a list that was replaced under it is opened again next time
                (r.is_ok().then_some(l), r)
            }
            Err(e) => (None, Err(e)),
        });
        ctx.request_repaint();
    });
    rx
}

/// The parts list: download it, how it goes, its date, update and delete.
fn list_ui(app: &mut App, ui: &mut Ui) -> bool {
    let Some(dir) = lcsc::list_dir() else {
        ui.label("No cache folder (HOME is not set)");
        return false;
    };
    let u = &mut app.pcb.lcsc;
    let status = u.status.get_or_insert_with(|| lcsc::status(&dir)).clone();
    if let Some(job) = &u.job {
        let g = job.progress.lock().map(|g| g.clone()).unwrap_or_default();
        ui.add(egui::ProgressBar::new(g.done).desired_height(10.0));
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&g.stage).color(theme::muted()).size(11.5));
            if ui.small_button("Stop").on_hover_text("What is downloaded stays, and the next download goes on from there").clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
        });
        return status.is_some();
    }
    let Some(s) = status else {
        ui.label(RichText::new("Search the parts JLCPCB has in stock for assembly, from a list kept on this computer. No account or key is needed.").color(theme::muted()).size(11.5));
        let partial = lcsc::partial_bytes(&dir);
        let label = if partial > 0 { format!("Go on downloading ({} of about {} MB done)", partial / 1_000_000, lcsc::DOWNLOAD_MB) } else { format!("Download the parts list ({} MB)", lcsc::DOWNLOAD_MB) };
        if ui.button(label).on_hover_text(format!("About {} MB to download, about {} MB on disk", lcsc::DOWNLOAD_MB, lcsc::DISK_MB)).clicked() {
            u.job = Some(lcsc::start(dir.clone()));
        }
        if partial > 0 && ui.small_button("Discard it").clicked() {
            if let Err(e) = lcsc::delete(&dir) {
                app.flash(e, ToastKind::Error);
            }
        }
        credit(ui);
        return false;
    };
    let mut failed = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("List of {} · {} parts", s.date, thousands(s.parts as u64))).color(theme::muted()).size(11.5)).on_hover_text(format!("{} on disk. {}", size(s.bytes), lcsc::as_of(&s.date)));
        if ui.small_button("Update").on_hover_text(format!("Download today's list (about {} MB)", lcsc::DOWNLOAD_MB)).clicked() {
            u.job = Some(lcsc::start(dir.clone()));
        }
        let ask = if u.confirm_delete { "Really delete?" } else { "Delete" };
        if ui.small_button(ask).on_hover_text(format!("Remove the list from this computer ({})", size(s.bytes))).clicked() {
            if u.confirm_delete {
                failed = lcsc::delete(&dir).err();
                *u = LcUi { boards: u.boards, ..Default::default() };
            } else {
                u.confirm_delete = true;
            }
        }
    });
    if let Some(e) = failed {
        app.flash(e, ToastKind::Error);
    }
    true
}

fn credit(ui: &mut Ui) {
    if ui.link(RichText::new(lcsc::CREDIT).size(11.0)).clicked() {
        crate::printing::open_url(lcsc::HOME);
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn part_ref(app: &App, i: usize) -> String {
    match app.tab {
        crate::workspace::Tab::Pcb(pi) => app.ws.pcbs.get(pi).and_then(|p| p.parts.get(i)).map(|x| x.reference.clone()).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Say what filling part `r` did.
fn report(app: &mut App, r: &str, e: &Entry, used: &Used) {
    if !used.footprint_note.is_empty() {
        app.flash(format!("{r} is {}. {}", e.product.mpn, used.footprint_note), ToastKind::Error);
        if let Some(t) = &mut app.toast {
            // more to read than an ordinary message
            t.until = Some(Instant::now() + Duration::from_secs(15));
        }
    } else if used.changed.is_empty() {
        app.flash_info(format!("{r} already matches {}", e.number()), Some(Duration::from_secs(5)));
    } else {
        app.flash_info(format!("{r}: set {} from {}", used.changed.join(", "), e.number()), Some(Duration::from_secs(8)));
    }
}

/// Fill a part just placed with the Place tool; `placed` then tells about it.
pub fn fill_placed(pcb: &mut crate::pcb::Pcb, i: usize, e: &Entry) -> Used {
    lcsc::place_from(pcb, i, e)
}

pub fn placed(app: &mut App, i: usize, e: &Entry, used: &Used) {
    if !used.footprint_note.is_empty() {
        let r = part_ref(app, i);
        report(app, &r, e, used);
    }
}

/// The part being placed (for the hint).
pub fn placing_name(app: &App) -> Option<String> {
    match (&app.pcb.tool, &app.pcb.lcsc.placing) {
        (Tool::Place(_), Some(e)) => Some(format!("{} {}", e.number(), e.product.mpn)),
        _ => None,
    }
}

pub fn section_ui(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    poll(app, &ctx);
    theme::field_style(ui);
    if !list_ui(app, ui) {
        return;
    }
    check_ui(app, ui, &ctx);
    let u = &mut app.pcb.lcsc;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 24.0).max(80.0);
        ui.add(egui::TextEdit::singleline(&mut u.query.text).hint_text("C number, MPN or 100nF 50V 0603").desired_width(w));
        if u.busy.is_some() {
            ui.spinner();
        }
    });
    ui.horizontal_wrapped(|ui| {
        for k in Kind::ALL {
            let tip = match k {
                Kind::Basic => "On JLCPCB's machines already: no loading fee",
                Kind::Preferred => "Extended, but with no loading fee in economic assembly",
                Kind::Extended => "JLCPCB charges a loading fee for each of these part types",
            };
            ui.checkbox(&mut u.query.kinds[k as usize], k.label()).on_hover_text(tip);
        }
    });
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut u.query.package).hint_text("Package").desired_width(80.0));
        ui.label(RichText::new("In stock ≥").color(theme::muted()).size(11.5));
        ui.add(egui::DragValue::new(&mut u.query.min_stock).range(1..=10_000_000).speed(10.0)).on_hover_text("As of the list's date. The list has only parts that were in stock");
    });
    if u.busy.is_none() && u.asked.as_ref() != Some(&u.query) {
        let q = u.query.clone();
        u.asked = Some(q.clone());
        if q.text.trim().is_empty() && q.package.trim().is_empty() {
            u.found = Found::default();
            u.error.clear();
        } else {
            u.busy = Some(with_list(u, &ctx, move |l| l.search(&q, 25)));
        }
    }
    let empty = u.query.text.trim().is_empty() && u.query.package.trim().is_empty();
    if !u.error.is_empty() {
        ui.label(RichText::new(&u.error).color(theme::warn()).size(11.5));
    } else if !empty && u.busy.is_none() {
        let f = &u.found;
        let mut s = match f.total {
            0 if f.note.is_empty() => "Nothing found with these filters".to_string(),
            0 => String::new(),
            1 => "1 part".into(),
            n if n > f.entries.len() => format!("{} parts, the first {}", thousands(n as u64), f.entries.len()),
            n => format!("{n} parts"),
        };
        if let (true, Some(Some(d))) = (f.total > 0, &u.status) {
            s += &format!(" · stock and prices as of {}", d.date);
        }
        if !f.note.is_empty() {
            s = if s.is_empty() { f.note.clone() } else { format!("{s} · {}", f.note) };
        }
        ui.label(RichText::new(s).color(theme::muted()).size(11.5));
    }
    results_ui(app, ui);
    credit(ui);
}

fn results_ui(app: &mut App, ui: &mut Ui) {
    let sel = match app.pcb.sel {
        Some(Sel::Part(i)) => Some(i),
        _ => None,
    };
    let sel_ref = sel.map(|i| part_ref(app, i));
    let mut act: Option<(usize, bool)> = None;
    let mut toggle = None;
    for (k, e) in app.pcb.lcsc.found.entries.iter().enumerate() {
        let p = &e.product;
        ui.add_space(3.0);
        egui::Frame::new().stroke(egui::Stroke::new(1.0, theme::border())).corner_radius(4.0).inner_margin(egui::Margin::same(5)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("{}  ·  {}", p.mpn, p.manufacturer)).strong().size(12.5));
            ui.label(RichText::new(&p.description).size(11.5));
            let mut meta = vec![e.number(), e.kind.label().to_string(), format!("{} in stock", thousands(e.stock() as u64))];
            if let Some(v) = p.price {
                meta.push(format!("${v} each"));
            }
            let sym = lcsc::symbol_for(e);
            let land = lcsc::footprint_for(e, sym).map(|l| l.name().to_string()).unwrap_or_else(|| format!("(footprint for {}: pick one)", p.package));
            meta.push(format!("→ {sym} {} {land}", lcsc::value_for(e, sym)));
            ui.label(RichText::new(meta.join(" · ")).color(theme::muted()).size(11.0));
            ui.horizontal_wrapped(|ui| {
                if let Some(r) = &sel_ref {
                    let tip = "Fill the selected part: value, footprint, MPN, manufacturer, description, datasheet, LCSC number and BOM fields";
                    if ui.small_button(format!("Use for {r}")).on_hover_text(tip).clicked() {
                        act = Some((k, false));
                    }
                }
                if ui.small_button("Place").on_hover_text("Place it on the schematic as a new part").clicked() {
                    act = Some((k, true));
                }
                if p.datasheet.starts_with("http") && ui.small_button("Datasheet ↗").clicked() {
                    crate::printing::open_url(&p.datasheet);
                }
                if ui.small_button("JLCPCB ↗").on_hover_text("Its page at JLCPCB, with today's stock and price").clicked() {
                    crate::printing::open_url(&p.url);
                }
                if ui.small_button(if app.pcb.lcsc.open == Some(e.lcsc) { "Less" } else { "More" }).clicked() {
                    toggle = Some(e.lcsc);
                }
            });
            if app.pcb.lcsc.open == Some(e.lcsc) {
                egui::Grid::new(("lcsc-params", e.lcsc)).num_columns(2).spacing([8.0, 2.0]).show(ui, |ui| {
                    let prices = e.prices.iter().map(|(q, v)| (format!("From {q}"), format!("${v}")));
                    for (n, v) in p.params.iter().cloned().chain(prices) {
                        ui.label(RichText::new(n).color(theme::muted()).size(11.0));
                        ui.label(RichText::new(v).size(11.0));
                        ui.end_row();
                    }
                });
            }
        });
    }
    let u = &mut app.pcb.lcsc;
    if let Some(n) = toggle {
        u.open = if u.open == Some(n) { None } else { Some(n) };
    }
    let Some((k, place)) = act else { return };
    let e = u.found.entries[k].clone();
    if place {
        if app.pcb.view != pcb_ui::View::Schematic {
            pcb_ui::set_view(app, pcb_ui::View::Schematic);
        }
        pcb_ui::start_place(app, lcsc::symbol_for(&e));
        app.pcb.lcsc.placing = Some(e);
    } else if let Some(i) = sel {
        let mut used = Used::default();
        pcb_ui::edit(app, |pcb| used = lcsc::use_on(pcb, i, &e, true));
        let r = part_ref(app, i);
        report(app, &r, &e, &used);
    }
}

/// The board's parts against the list, before a JLCPCB order.
fn check_ui(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let crate::workspace::Tab::Pcb(pi) = app.tab else { return };
    ui.horizontal(|ui| {
        let u = &mut app.pcb.lcsc;
        u.boards = u.boards.max(1);
        let go = ui.add_enabled(u.checking.is_none(), egui::Button::new("Check parts for JLCPCB")).on_hover_text("Lists parts without an LCSC number, out of stock, extended, or whose number is another part's");
        ui.add(egui::DragValue::new(&mut u.boards).range(1..=100_000)).on_hover_text("Boards to order");
        ui.label("boards");
        if go.clicked() {
            if let Some(p) = app.ws.pcbs.get(pi).cloned() {
                let n = app.pcb.lcsc.boards;
                let rx = with_list(&mut app.pcb.lcsc, ctx, move |l| lcsc::check(&p, l, n));
                app.pcb.lcsc.checking = Some(rx);
            }
        }
    });
    let mut pick = None;
    let mut close = false;
    if let Some(rows) = &app.pcb.lcsc.check {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(lcsc::check_summary(rows)).size(11.5));
            close = ui.small_button("Close").clicked();
        });
        for r in rows.iter().filter(|r| !r.problems.is_empty() || !r.notes.is_empty()) {
            let who = if r.lcsc.is_empty() { r.refs.join(", ") } else { format!("{} · {} {}", r.refs.join(", "), r.lcsc, r.mpn) };
            if ui.link(RichText::new(who).size(11.5)).clicked() {
                pick = r.refs.first().cloned();
            }
            for t in &r.problems {
                ui.label(RichText::new(t).color(theme::warn()).size(11.0));
            }
            for t in &r.notes {
                ui.label(RichText::new(t).color(theme::muted()).size(11.0));
            }
        }
        if let Some(Some(s)) = &app.pcb.lcsc.status {
            ui.label(RichText::new(format!("{}. Look at JLCPCB's own parts page before ordering.", lcsc::as_of(&s.date))).color(theme::muted()).size(11.0));
        }
    }
    if close {
        app.pcb.lcsc.check = None;
    }
    if let Some(i) = pick.and_then(|r| app.ws.pcbs.get(pi)?.part_index(&r)) {
        app.pcb.sel = Some(Sel::Part(i));
    }
}
