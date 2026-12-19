//! `rcad machine …`: the installed CNC machines (`machine_file`) from the command line: list them, export one
//! as a `.rcadmachine` file, import one, migrate the old machine files.

use std::path::Path;

use serde_json::json;

use crate::machine_file as mf;

const USAGE: &str = "usage:
  rcad machine list [--json]                     the installed machines (and any old machine file not migrated)
  rcad machine show ID                           a machine's machine.json (without its meshes)
  rcad machine export ID OUT.rcadmachine         one file with everything about the machine, to back up or hand on
  rcad machine import FILE [--id ID] [--replace] install a .rcadmachine file (or a machine folder); --replace
                                                 puts it in place of the installed machine of that id (kept in
                                                 machines/.trash)
  rcad machine duplicate ID NEW_ID [--name NAME]
  rcad machine rename ID [--name NAME] [--maker MAKER] [--notes TEXT]
  rcad machine delete ID                         (moved to machines/.trash)
  rcad machine sync                              with the paired rCAD server: send machines changed here, install
                                                 ones changed there (both changed: theirs is installed beside yours)
  rcad machine migrate [--dry-run]               move old machines/<name>.json files and machine.json into machine
                                                 folders (rCAD does this by itself; the old files are left as they were)";

pub fn main(args: &[String]) -> i32 {
    match run(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn opt(args: &[String], f: &str) -> Option<String> {
    args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned()
}

fn positional(args: &[String]) -> Vec<String> {
    let with_value = ["--id", "--name", "--maker", "--notes"];
    let mut out = vec![];
    let mut skip = false;
    for a in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        if with_value.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(a.clone());
        }
    }
    out
}

fn kb(b: u64) -> String {
    if b >= 1 << 20 { format!("{:.1} MB", b as f64 / 1048576.0) } else { format!("{} kB", b.div_ceil(1024)) }
}

fn run(args: &[String]) -> Result<(), String> {
    let has = |f: &str| args.iter().any(|a| a == f);
    let pos = positional(args);
    let need = |i: usize, what: &str| pos.get(i).cloned().ok_or_else(|| format!("{what} missing\n{USAGE}"));
    match pos.first().map(String::as_str) {
        Some("list") | None if !has("--help") && !has("-h") => {
            let s = mf::summaries();
            let legacy = mf::legacy_names();
            if has("--json") {
                println!("{}", serde_json::to_string_pretty(&json!({"machines": s, "legacy": legacy})).unwrap_or_default());
                return Ok(());
            }
            if s.is_empty() && legacy.is_empty() {
                println!("no machines (import one with rcad machine import FILE, or a STEP assembly with the cam_machine tool)");
            }
            for m in &s {
                println!(
                    "{}  {}{}  rev {}  {} parts, {} tools{}{}  {}",
                    m.id,
                    m.name,
                    if m.maker.is_empty() { String::new() } else { format!(" ({})", m.maker) },
                    m.revision,
                    m.parts,
                    m.tools,
                    if m.settings { ", settings" } else { "" },
                    if m.vise_stations.is_empty() { String::new() } else { format!(", vise {}", m.vise_stations.join("/")) },
                    kb(m.size)
                );
                if !m.variants.is_empty() {
                    println!("    variants: {}", m.variants.join(", "));
                }
            }
            for l in &legacy {
                println!("{l}  (old machine file, not migrated)");
            }
            Ok(())
        }
        Some("show") => {
            let f = mf::read(&need(1, "ID")?)?;
            println!("{}", serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?);
            Ok(())
        }
        Some("export") => {
            let id = need(1, "ID")?;
            let out = need(2, "OUT.rcadmachine")?;
            let n = mf::export(&id, Path::new(&out))?;
            println!("{}", json!({"id": id, "path": out, "bytes": n}));
            Ok(())
        }
        Some("import") => {
            let file = need(1, "FILE")?;
            let r = mf::import(Path::new(&file), opt(args, "--id").as_deref(), has("--replace"))?;
            println!("{}", serde_json::to_string(&r).unwrap_or_default());
            Ok(())
        }
        Some("duplicate") => {
            let id = mf::duplicate(&need(1, "ID")?, &need(2, "NEW_ID")?, opt(args, "--name").as_deref())?;
            println!("{}", json!({"id": id}));
            Ok(())
        }
        Some("rename") => {
            let f = mf::rename(&need(1, "ID")?, opt(args, "--name").as_deref(), opt(args, "--maker").as_deref(), opt(args, "--notes").as_deref())?;
            println!("{}", json!({"id": f.id, "name": f.name, "maker": f.maker, "revision": f.revision}));
            Ok(())
        }
        Some("delete") => {
            let to = mf::delete(&need(1, "ID")?)?;
            println!("{}", json!({"trash": to}));
            Ok(())
        }
        Some("sync") => {
            let r = mf::sync()?;
            println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
            if r.errors.is_empty() { Ok(()) } else { Err(format!("{} error(s)", r.errors.len())) }
        }
        Some("migrate") => {
            let r = mf::migrate(has("--dry-run"))?;
            println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
            if r.errors.is_empty() { Ok(()) } else { Err(format!("{} error(s)", r.errors.len())) }
        }
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}
