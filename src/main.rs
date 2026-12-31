// No console window behind the editor on Windows; the CLI modes attach to the parent console.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![recursion_limit = "256"]
// A build that leaves out one of the optional areas (see [features] in Cargo.toml) leaves the core's
// helpers for that area unused: warn about dead code only in the full build.
#![cfg_attr(not(all(feature = "cam", feature = "fea", feature = "pcb", feature = "gsim", feature = "photo", feature = "claude")), allow(dead_code))]

mod agent;
mod app;
mod layout;
mod asm_anim;
mod asm_anim_ui;
mod asm_ui;
mod build_cache;
mod cache_sync;
#[cfg(feature = "cam")]
mod cam_build_cache;
mod assembly;
#[cfg(feature = "cam")]
mod cam;
#[cfg(feature = "cam")]
mod cam_3d;
#[cfg(feature = "cam")]
mod cam_compare;
#[cfg(feature = "cam")]
mod cam_contour;
#[cfg(feature = "cam")]
mod cam_engrave;
#[cfg(feature = "cam")]
mod cam_feed_schedule;
#[cfg(feature = "cam")]
mod cam_jaws;
#[cfg(feature = "cam")]
mod cam_job;
#[cfg(feature = "cam")]
mod cam_machine;
#[cfg(feature = "cam")]
mod machine_file;
#[cfg(feature = "cam")]
mod machine_cli;
#[cfg(feature = "cam")]
mod machine_ui;
#[cfg(feature = "cam")]
mod cam_machine_ui;
#[cfg(feature = "cam")]
mod cam_save_ui;
#[cfg(feature = "cam")]
mod cam_sheet;
#[cfg(feature = "cam")]
mod cam_template;
#[cfg(feature = "cam")]
mod cam_tool_import;
#[cfg(feature = "cam")]
mod cam_part_job;
#[cfg(feature = "cam")]
mod cam_paths;
#[cfg(feature = "cam")]
mod cam_export;
#[cfg(feature = "cam")]
mod cam_post;
#[cfg(feature = "cam")]
mod cam_probe;
#[cfg(feature = "cam")]
mod cam_cutting;
#[cfg(feature = "cam")]
mod cam_hd;
#[cfg(feature = "cam")]
mod cam_hd_mesh;
#[cfg(feature = "cam")]
mod cam_hd_dev;
#[cfg(feature = "cam")]
mod cam_hd_ui;
#[cfg(feature = "cam")]
mod cam_sim;
#[cfg(feature = "cam")]
mod cam_sim_cache;
#[cfg(feature = "cam")]
mod cam_sim_saves;
#[cfg(feature = "cam")]
mod cam_verify;
#[cfg(feature = "cam")]
mod cam_vise;
#[cfg(feature = "cam")]
mod cam_web;
#[cfg(feature = "cam")]
mod cam_stock;
#[cfg(feature = "cam")]
mod cam_ui;
mod palette;
mod raster;
mod parasolid;
mod camera;
#[cfg(feature = "claude")]
mod claude;
#[cfg(feature = "claude")]
mod claude_attach;
mod section_gizmo;
mod claude_chats;
#[cfg(feature = "claude")]
mod claude_cli;
mod github_cli;
#[cfg(feature = "claude")]
mod claude_ui;
mod dialog;
mod disk_files;
mod doc;
mod drawing;
mod drawing_export;
mod drawing_ui;
mod expr;
#[cfg(feature = "fea")]
mod fea;
#[cfg(feature = "fea")]
mod fea_adv;
#[cfg(feature = "fea")]
mod fea_contact;
#[cfg(feature = "fea")]
mod fea_mesh;
#[cfg(feature = "fea")]
mod fea_print;
#[cfg(feature = "fea")]
mod fea_solve;
#[cfg(feature = "fea")]
mod fea_ui;
#[cfg(feature = "fea")]
mod fea_web;
#[cfg(feature = "fea")]
mod topopt;
mod feature_handles;
#[cfg(feature = "pcb")]
mod circuit;
#[cfg(feature = "pcb")]
mod circuit_mcu;
#[cfg(feature = "pcb")]
mod circuit_mech;
#[cfg(feature = "pcb")]
mod circuit_plot;
#[cfg(feature = "pcb")]
mod circuit_solve;
#[cfg(feature = "pcb")]
mod circuit_wave;
#[cfg(feature = "pcb")]
mod circuit_wave_ui;
#[cfg(feature = "pcb")]
mod circuit_ui;
mod mcmaster;
mod mcmaster_ui;
#[cfg(feature = "pcb")]
mod mcu_cm0;
#[cfg(feature = "pcb")]
mod mcu_rom;
#[cfg(feature = "pcb")]
mod mcu_rp2040;
mod measure;
mod notes;
mod remote;
mod remote_ui;
#[cfg(feature = "pcb")]
mod pcb;
mod photo_mesh;
#[cfg(feature = "photo")]
mod photo_ui;
#[cfg(feature = "photo")]
mod photogrammetry;
#[cfg(feature = "pcb")]
mod pcb_cpl;
#[cfg(feature = "pcb")]
mod pcb_erc;
#[cfg(feature = "pcb")]
mod pcb_export;
#[cfg(feature = "pcb")]
mod pcb_fab;
#[cfg(feature = "pcb")]
mod pcb_ipc;
#[cfg(feature = "pcb")]
mod pcb_kicad;
#[cfg(feature = "pcb")]
mod kicad_legacy;
#[cfg(feature = "pcb")]
mod kicad_libs;
#[cfg(feature = "pcb")]
mod kicad_lib_ui;
#[cfg(feature = "pcb")]
mod pcb_annotate;
#[cfg(feature = "pcb")]
mod pcb_tools_ui;
#[cfg(feature = "pcb")]
mod pcb_lib;
#[cfg(feature = "pcb")]
mod pcb_route;
#[cfg(feature = "pcb")]
mod pcb_sheet;
#[cfg(feature = "pcb")]
mod pcb_shove;
#[cfg(feature = "pcb")]
mod pcb_tune;
#[cfg(feature = "pcb")]
mod pcb_trace;
#[cfg(feature = "pcb")]
mod pcb_trace_ui;
#[cfg(feature = "pcb")]
mod pcb_ui;
#[cfg(feature = "pcb")]
mod digikey;
#[cfg(feature = "pcb")]
mod digikey_ui;
#[cfg(feature = "pcb")]
mod lcsc;
#[cfg(feature = "pcb")]
mod lcsc_ui;
mod grabcad;
mod home;
mod icon_paths;
mod icons;
mod import;
mod kernel;
mod wire;
mod occ;
mod orca;
mod regions;
mod plugin;
mod plugin_cli;
mod plugin_proc;
mod plugin_ui;
mod printing;
mod project;
#[cfg(feature = "cam")]
mod rcnc;
mod render;
mod script;
mod script_api;
mod script_doc;
mod script_num;
mod script_ui;
mod sketch;
mod sketch_import;
mod sketch_infer;
mod serve;
mod serve_http;
mod session;
mod sketcher;
mod stdparts;
mod stock_parts;
mod stock_size;
// the flow solver (Simulation tabs with analysis flow); parts of it are for the tab's view, next
#[allow(dead_code)]
#[cfg(feature = "fea")]
mod cfd;
#[cfg(feature = "gsim")]
mod gsim;
mod stdparts_ui;
mod text;
mod theme;
mod tree_ui;
mod units_switch;
mod value_step;
mod github_ui;
mod vcs;
mod vcs_ui;
mod viewport;
mod web_asm;
mod web_export;
mod web_pages;
mod worker;
mod workspace;

/// Command line help; `prog` is the name the program was started as (normally rcad).
fn usage(prog: &str) -> String {
    format!(
        "{prog} {}\n\nusage:\n  {prog} [part.json]                         open the editor\n  {prog} part.json --studio S [--part P]     open it on that Part Studio and part (OrcaSlicer's Edit in rCAD)\n  {prog} mcp                                 Model Context Protocol server on stdio (for AI agents)\n  {prog} run [--stop-on-error] [--defer] [--no-parts] script.json\n                                             run a JSON list of tool calls (see AGENTS.md)\n  {prog} script file.rhai [args…]            run a Rhai script with no window (see SCRIPTING.md)\n  {prog} chat --doc part.json --prompt TEXT  one request to Claude about a document, no window (JSON lines out)\n  {prog} github status|repos|clone|sync …     the GitHub account and projects, no window (JSON out)\n  {prog} serve [--port N] [--projects DIR]   serve this computer's projects to rCAD on the network (rcad serve --help)\n  {prog} web [NAME | URL]                    open a web page (the printer's Mainsail, ...) in rCAD's viewer; no NAME lists them\n  {prog} plugin list|install|new|test|run|…  plugins: manage, scaffold and test them (rcad plugin --help)\n  {prog} machine list|export|import|migrate|…  CNC machine files (.rcadmachine): back up, share, install (rcad machine --help)\n  {prog} --version | --help",
        env!("CARGO_PKG_VERSION")
    )
}

fn main() -> eframe::Result {
    #[cfg(target_os = "macos")]
    extend_path_macos();
    let args: Vec<String> = std::env::args().collect();
    let prog = args.first().and_then(|a| std::path::Path::new(a).file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "rcad".into());
    #[cfg(windows)]
    if matches!(args.get(1).map(|s| s.as_str()), Some("run") | Some("script") | Some("chat") | Some("github") | Some("serve") | Some("web") | Some("plugin") | Some("machine") | Some("--help") | Some("-h") | Some("--version") | Some("-V")) || args.get(1).map(|a| a.starts_with('-') && a != "--kernel-worker").unwrap_or(false) {
        // print to the terminal that started us (the MCP server talks over pipes and needs no console)
        unsafe {
            windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
        }
    }
    match args.get(1).map(|s| s.as_str()) {
        Some("mcp") => {
            agent::mcp_main();
            // simulation states still being written (`cam_sim_saves`)
            #[cfg(feature = "cam")]
            cam_sim_saves::flush(std::time::Duration::from_secs(120));
            return Ok(());
        }
        Some("run") => {
            const FLAGS: [&str; 3] = ["--stop-on-error", "--defer", "--no-parts"];
            let has = |f: &str| args[2..].iter().any(|a| a == f);
            let rest: Vec<&String> = args[2..].iter().filter(|a| !FLAGS.contains(&a.as_str())).collect();
            let (Some(path), 1) = (rest.first(), rest.len()) else {
                eprintln!("usage: {prog} run [--stop-on-error] [--defer] [--no-parts] script.json");
                std::process::exit(2);
            };
            if path.starts_with('-') {
                eprintln!("unknown option {path}\nusage: {prog} run [--stop-on-error] [--defer] [--no-parts] script.json");
                std::process::exit(2);
            }
            let code = agent::run_script(path, has("--stop-on-error"), has("--defer"), has("--no-parts"));
            // simulation states still being written (`cam_sim_saves`)
            #[cfg(feature = "cam")]
            cam_sim_saves::flush(std::time::Duration::from_secs(120));
            std::process::exit(code);
        }
        #[cfg(feature = "claude")]
        Some("chat") => {
            opencascade_sys::extra::ex_messages_to_stderr();
            std::process::exit(claude_cli::main(&args[2..]));
        }
        #[cfg(not(feature = "claude"))]
        Some("chat") => {
            eprintln!("{prog} chat: {}", missing_feature("claude"));
            std::process::exit(2);
        }
        Some("github") => std::process::exit(github_cli::main(&args[2..])),
        Some("serve") => std::process::exit(serve::main(&args[2..])),
        Some("web") => std::process::exit(web_pages::cli(&args[2..])),
        Some("plugin") | Some("plugins") => std::process::exit(plugin_cli::main(&args[2..])),
        #[cfg(feature = "cam")]
        Some("machine") | Some("machines") => std::process::exit(machine_cli::main(&args[2..])),
        Some("script") => {
            let Some(path) = args.get(2) else {
                eprintln!("usage: {prog} script file.rhai [args…]");
                std::process::exit(2);
            };
            // stdout carries the script's prints and result: keep OpenCascade's chatter off it
            opencascade_sys::extra::ex_messages_to_stderr();
            match script_api::run_file(path, &args[3..]) {
                Ok(v) => {
                    if !v.is_null() {
                        println!("{}", serde_json::to_string(&v).unwrap_or_default());
                    }
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        Some("--help") | Some("-h") | Some("help") => {
            println!("{}", usage(&prog));
            return Ok(());
        }
        Some("--version") | Some("-V") | Some("version") => {
            println!("{prog} {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--kernel-worker") => {}
        // (the machine importer reads STEP assemblies in a child process, see cam_machine::import_step)
        #[cfg(feature = "cam")]
        Some("--step-parts") if args.len() == 4 => std::process::exit(cam_machine::step_parts_main(&args[2], &args[3])),
        // (-psn_… is what older macOS Finder passes)
        Some(a) if a.starts_with('-') && !a.starts_with("-psn") => {
            eprintln!("unknown option {a}\n\n{}", usage(&prog));
            std::process::exit(2);
        }
        // how the slicer's "Edit in rCAD" starts rCAD: the document and the part to show
        Some(_) if args.len() <= 6 && orca::request_from_args(&args).is_some() => {}
        Some(a) if args.len() > 2 => {
            eprintln!("unexpected arguments after {a}\n\n{}", usage(&prog));
            std::process::exit(2);
        }
        _ => {}
    }
    if std::env::args().any(|a| a == "--kernel-worker") {
        worker::worker_main();
        return Ok(());
    }
    env_logger::init();
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        multisampling: render::MSAA as u16,
        // depth plus stencil: the stencil finds where a section view cuts through solid parts
        depth_buffer: 24,
        stencil_buffer: 8,
        // the window opens at the size it had last time
        viewport: egui::ViewportBuilder::default().with_inner_size(session::load_prefs().window.unwrap_or([1600.0, 1000.0])).with_min_inner_size([320.0, 400.0]).with_title("rCAD").with_app_id("rcad").with_icon(app_icon()),
        ..Default::default()
    };
    eframe::run_native("rCAD", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

/// The error for something that needs an optional part of the program this build left out.
pub(crate) fn missing_feature(feature: &str) -> String {
    format!("this rcad was built without the `{feature}` feature (rebuild with `cargo build --release --features {feature}`)")
}

/// rCAD.app started from the Finder or the Dock gets only /usr/bin:/bin:/usr/sbin:/sbin, where git, gh,
/// claude and slicers installed by Homebrew or their own installers aren't. Add the places a login shell
/// would have, after the ones already there. Called first thing, before any other thread exists.
#[cfg(target_os = "macos")]
fn extend_path_macos() {
    use std::path::PathBuf;
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    // what path_helper reads for login shells
    let mut more: Vec<PathBuf> = vec![];
    let mut lists = vec![PathBuf::from("/etc/paths")];
    let mut extra: Vec<PathBuf> = std::fs::read_dir("/etc/paths.d").into_iter().flatten().flatten().map(|e| e.path()).collect();
    extra.sort();
    lists.extend(extra);
    for f in lists {
        if let Ok(text) = std::fs::read_to_string(&f) {
            more.extend(text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(PathBuf::from));
        }
    }
    more.extend(["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"].map(PathBuf::from));
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        more.extend([home.join(".local/bin"), home.join(".cargo/bin")]);
    }
    let before = dirs.len();
    for d in more {
        if !dirs.contains(&d) && d.is_dir() {
            dirs.push(d);
        }
    }
    if dirs.len() > before {
        if let Ok(p) = std::env::join_paths(dirs) {
            // SAFETY: no other thread is running yet
            unsafe { std::env::set_var("PATH", p) };
        }
    }
}

/// The window/taskbar icon: the sketched "r" alone, since title bars and taskbars show it at 16-32 px where
/// the full "rCAD" word can't be read. Menus and docks get every size from rcad.desktop (Linux) and the
/// rcad.ico embedded in the exe (Windows, see build.rs).
fn app_icon() -> std::sync::Arc<egui::IconData> {
    std::sync::Arc::new(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/rcad-small-256.png")).unwrap_or_default())
}
