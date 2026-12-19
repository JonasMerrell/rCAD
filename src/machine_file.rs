//! Machine files: everything rCAD knows about one CNC machine in one place, so it can be backed up, moved to
//! another computer or given to someone else as one `.rcadmachine` file.
//!
//! An installed machine is a folder `~/.config/cad-rust-app/machines/<id>/` holding
//!
//! - `machine.json`: identity (name, maker, notes), the format version and a revision that goes up with every
//!   save, the machine settings (`cam::MachineSettings`: post, spindle speeds and power curve, motion limits,
//!   cutting limits, probing, custom G-code, rcnc requests), the tools it has (`cam::Tool`, with their numbers,
//!   holders and stick-outs), the model's kinematics and vise stations, its states (variants: the ATC fitted,
//!   the drawer out, a job's blanks in the vises …) and the list of its parts. Pretty-printed, so it diffs.
//! - `parts/<hash>.bin`: each part's triangles, compressed (the same bytes `cam_machine::MachinePart::mesh`
//!   holds as base64), named by their SHA-256, so states that share a part share its file.
//!
//! The `.rcadmachine` file is a ZIP of exactly that folder. Machine references in documents
//! (`cam::Machine::model`) are `<id>` (the machine as it normally is), `<id>#<variant>`, or a name the machine
//! answers to (`aliases`: the old one-file-per-state names, `DMC2-carabiner`), so old documents still find
//! their machine.
//!
//! The old layout (one `machines/<name>.json` per state, `machine.json` beside `tools.json`) is migrated into
//! this one the first time rCAD looks at the machines: the old files are left exactly where they were (older
//! rCAD builds still read them), `machines/migrated.json` records what each became, and a migration is only
//! kept when every old file reads back from the new layout identical to how it was.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::cam::{MachineSettings, Tool};
use crate::cam_machine::{Carrier, MachineModel, MachinePart};
use crate::cam_vise::ViseStation;

pub const FORMAT: &str = "rcad-machine";
/// The schema version this build writes. Files from a newer rCAD (a higher version) are refused rather than
/// half read.
pub const VERSION: u32 = 1;
pub const EXT: &str = "rcadmachine";
const MANIFEST: &str = "migrated.json";
const TRASH: &str = ".trash";

/// A machine: one `machine.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MachineFile {
    /// Always "rcad-machine".
    pub format: String,
    pub version: u32,
    /// Its folder's name, and what documents call it.
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub maker: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Goes up by one with every save, so a document can tell which version of the machine it was made with.
    pub revision: u64,
    /// The machine side of a setup: post, spindle and its power curve, feeds and rapids, cutting limits,
    /// probing, custom G-code, rcnc requests. None: a machine that only has its geometry so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<MachineSettings>,
    /// The tools the machine has (tool numbers, holders, stick-outs, measured modes).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    /// The machine as it normally is.
    pub model: State,
    /// Other states of the same machine (accessories fitted, a job's blanks in the vises), each given by what
    /// differs from `model`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<Variant>,
    /// Every part any state uses.
    pub parts: Vec<PartEntry>,
}

impl Default for MachineFile {
    fn default() -> Self {
        MachineFile {
            format: FORMAT.into(),
            version: VERSION,
            id: String::new(),
            name: String::new(),
            maker: String::new(),
            notes: String::new(),
            revision: 0,
            settings: None,
            tools: vec![],
            model: State::default(),
            variants: vec![],
            parts: vec![],
        }
    }
}

/// The model's kinematics, vise stations and parts (by id), as `cam_machine::MachineModel` has them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct State {
    pub rides: [Carrier; 3],
    pub travel: [[f64; 2]; 3],
    pub spindle: [f64; 3],
    pub spindle_on: Carrier,
    pub holders: bool,
    pub table_on: Carrier,
    pub table: [f64; 3],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vise: Vec<ViseStation>,
    pub parts: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        let m = MachineModel::default();
        State {
            rides: m.rides,
            travel: m.travel,
            spindle: m.spindle,
            spindle_on: m.spindle_on,
            holders: m.holders,
            table_on: m.table_on,
            table: m.table,
            vise: vec![],
            parts: vec![],
        }
    }
}

/// Another state of the machine: only what differs from the normal one is given.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Variant {
    pub name: String,
    /// Other names documents may use for it (the file it was migrated from).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// The model's name in this state, when it isn't "<machine> <variant>".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rides: Option<[Carrier; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub travel: Option<[[f64; 2]; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spindle: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spindle_on: Option<Carrier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holders: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_on: Option<Carrier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vise: Option<Vec<ViseStation>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<String>>,
}

/// One solid of the machine; its triangles are in `mesh` (a path in the machine's folder).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PartEntry {
    pub id: String,
    pub name: String,
    pub carrier: Carrier,
    pub color: [u8; 3],
    pub mesh: String,
}

fn sha(b: &[u8]) -> String {
    crate::remote::sha256_hex(b)
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

// ---------------------------------------------------------------- where machines are

/// `~/.config/cad-rust-app/machines`.
pub fn root() -> Option<PathBuf> {
    crate::cam::library_path().map(|p| p.with_file_name("machines"))
}

/// A folder name for an id: no separators or dots at the start.
pub fn valid_id(id: &str) -> Result<(), String> {
    let bad = id.trim().is_empty()
        || id != id.trim()
        || id.starts_with('.')
        || id.chars().any(|c| matches!(c, '/' | '\\' | '#' | ':' | '\0' | '*' | '?' | '"' | '<' | '>' | '|'))
        || id.len() > 80;
    if bad { Err(format!("{id:?} can't be a machine id (letters, digits, spaces, - _ . and no / \\ # : at most 80 characters)")) } else { Ok(()) }
}

/// An id made from a name.
pub fn id_from(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '_' }).collect();
    let s = s.trim_start_matches('.').trim().to_string();
    let s: String = s.chars().take(80).collect();
    if s.is_empty() { "Machine".into() } else { s }
}

/// Is there an installed machine with this id (in `root`)?
fn installed_in(root: &Path, id: &str) -> bool {
    root.join(id).join("machine.json").is_file()
}

/// An id not yet used in `root`: `id`, `id 2`, `id 3` …
fn free_id_in(root: &Path, id: &str) -> String {
    if !installed_in(root, id) && !root.join(id).exists() {
        return id.to_string();
    }
    (2..).map(|k| format!("{id} {k}")).find(|n| !root.join(n).exists()).unwrap_or_default()
}

/// The ids of the installed machines, sorted.
fn ids_in(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root)
        .map(|r| r.flatten().filter(|e| e.path().join("machine.json").is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect())
        .unwrap_or_default();
    v.sort();
    v
}

pub fn ids() -> Vec<String> {
    ensure_migrated();
    root().map(|r| ids_in(&r)).unwrap_or_default()
}

fn read_file(dir: &Path) -> Result<MachineFile, String> {
    let p = dir.join("machine.json");
    let text = std::fs::read_to_string(&p).map_err(|e| format!("can't read {}: {e}", p.display()))?;
    parse(&text)
}

/// A `machine.json`, checked.
pub fn parse(text: &str) -> Result<MachineFile, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("the machine file is damaged: {e}"))?;
    if v.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err("not an rCAD machine file (no \"format\": \"rcad-machine\")".into());
    }
    let ver = v.get("version").and_then(|f| f.as_u64()).unwrap_or(0);
    if ver > VERSION as u64 {
        return Err(format!("this machine file is version {ver}, made by a newer rCAD (this one reads up to {VERSION}): update rCAD"));
    }
    serde_json::from_value(v).map_err(|e| format!("the machine file is damaged: {e}"))
}

/// An installed machine.
pub fn read(id: &str) -> Result<MachineFile, String> {
    ensure_migrated();
    let r = root().ok_or("no config folder (HOME isn't set)")?;
    if !installed_in(&r, id) {
        return Err(format!("no machine {id:?} (installed: {})", ids_in(&r).join(", ")));
    }
    read_file(&r.join(id))
}

// ---------------------------------------------------------------- references

/// What a machine reference (`cam::Machine::model`) points at: an installed machine and one of its variants
/// (None: as it normally is).
#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    pub id: String,
    pub variant: Option<String>,
}

impl Ref {
    /// How documents write it: `id` or `id#variant`.
    pub fn text(&self) -> String {
        match &self.variant {
            Some(v) => format!("{}#{v}", self.id),
            None => self.id.clone(),
        }
    }
}

/// Is `name` a path to a file rather than a library name?
pub fn is_path(name: &str) -> bool {
    name.ends_with(".json") || name.ends_with(&format!(".{EXT}")) || name.contains('/') || name.contains('\\')
}

/// Find an installed machine for a reference in `root`: `id`, `id#variant`, or an alias of a variant.
fn resolve_in(root: &Path, name: &str) -> Option<Ref> {
    if name.is_empty() || is_path(name) {
        return None;
    }
    let (id, variant) = match name.split_once('#') {
        Some((i, v)) => (i, Some(v.to_string())),
        None => (name, None),
    };
    if installed_in(root, id) {
        if let Some(v) = &variant {
            let f = read_file(&root.join(id)).ok()?;
            f.variants.iter().find(|x| &x.name == v)?;
        }
        return Some(Ref { id: id.to_string(), variant });
    }
    if variant.is_some() {
        return None;
    }
    // an old name: the variant that answers to it
    for id in ids_in(root) {
        if let Ok(f) = read_file(&root.join(&id)) {
            if let Some(v) = f.variants.iter().find(|v| v.aliases.iter().any(|a| a == name)) {
                return Some(Ref { id, variant: Some(v.name.clone()) });
            }
        }
    }
    None
}

pub fn resolve(name: &str) -> Option<Ref> {
    ensure_migrated();
    resolve_in(&root()?, name)
}

/// The model of machine `f` (in `dir`) in `variant` (None: as it normally is).
fn model_in(dir: &Path, f: &MachineFile, variant: Option<&str>) -> Result<MachineModel, String> {
    let s = &f.model;
    let mut m = MachineModel {
        name: f.name.clone(),
        parts: vec![],
        rides: s.rides,
        travel: s.travel,
        spindle: s.spindle,
        spindle_on: s.spindle_on,
        holders: s.holders,
        table_on: s.table_on,
        table: s.table,
        vise: s.vise.clone(),
    };
    let mut parts = &s.parts;
    if let Some(vn) = variant {
        let v = f
            .variants
            .iter()
            .find(|v| v.name == vn)
            .ok_or_else(|| format!("machine {} has no variant {vn:?} (it has: {})", f.id, f.variants.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")))?;
        m.name = v.model_name.clone().unwrap_or_else(|| format!("{} {}", f.name, v.name));
        if let Some(x) = v.rides {
            m.rides = x;
        }
        if let Some(x) = v.travel {
            m.travel = x;
        }
        if let Some(x) = v.spindle {
            m.spindle = x;
        }
        if let Some(x) = v.spindle_on {
            m.spindle_on = x;
        }
        if let Some(x) = v.holders {
            m.holders = x;
        }
        if let Some(x) = v.table_on {
            m.table_on = x;
        }
        if let Some(x) = v.table {
            m.table = x;
        }
        if let Some(x) = &v.vise {
            m.vise = x.clone();
        }
        if let Some(x) = &v.parts {
            parts = x;
        }
    }
    let by_id: HashMap<&str, &PartEntry> = f.parts.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut meshes: HashMap<&str, String> = HashMap::new();
    for pid in parts {
        let e = by_id.get(pid.as_str()).ok_or_else(|| format!("machine {}: part {pid} is listed but not in its parts", f.id))?;
        if !meshes.contains_key(e.mesh.as_str()) {
            let p = safe_join(dir, &e.mesh)?;
            let b = std::fs::read(&p).map_err(|err| format!("machine {}: can't read {}: {err}", f.id, p.display()))?;
            meshes.insert(e.mesh.as_str(), base64::Engine::encode(&b64(), &b));
        }
        m.parts.push(MachinePart { name: e.name.clone(), carrier: e.carrier, color: e.color, mesh: meshes[e.mesh.as_str()].clone() });
    }
    Ok(m)
}

/// `rel` inside `dir`, refusing anything that would leave it.
fn safe_join(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let ok = !rel.is_empty() && !rel.starts_with('/') && !rel.contains('\\') && rel.split('/').all(|c| !c.is_empty() && c != "." && c != "..") && !rel.contains(':');
    if !ok {
        return Err(format!("bad file name in a machine file: {rel:?}"));
    }
    Ok(dir.join(rel))
}

/// The model of the machine folder `dir` (given by its path) in `variant`.
pub fn model_at(dir: &Path, variant: Option<&str>) -> Result<MachineModel, String> {
    model_in(dir, &read_file(dir)?, variant)
}

/// The model a reference points at.
pub fn model(r: &Ref) -> Result<MachineModel, String> {
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    let dir = root.join(&r.id);
    model_in(&dir, &read_file(&dir)?, r.variant.as_deref())
}

// ---------------------------------------------------------------- saving

/// Put `m` into `f` as `variant` (None: the normal state): its parts go into the pool (new meshes into
/// `new_meshes`, by file name), the variant keeps only what differs from the normal state.
fn put_model(f: &mut MachineFile, variant: Option<&str>, m: &MachineModel, new_meshes: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let mut ids = vec![];
    for p in &m.parts {
        let bytes = base64::Engine::decode(&b64(), p.mesh.trim()).map_err(|e| format!("part {}: damaged mesh: {e}", p.name))?;
        let mesh = format!("parts/{}.bin", &sha(&bytes)[..20]);
        let id = sha(format!("{}\0{:?}\0{:?}\0{mesh}", p.name, p.carrier, p.color).as_bytes())[..12].to_string();
        if !f.parts.iter().any(|e| e.id == id) {
            f.parts.push(PartEntry { id: id.clone(), name: p.name.clone(), carrier: p.carrier, color: p.color, mesh: mesh.clone() });
        }
        new_meshes.entry(mesh).or_insert(bytes);
        ids.push(id);
    }
    match variant {
        None => {
            f.model = State {
                rides: m.rides,
                travel: m.travel,
                spindle: m.spindle,
                spindle_on: m.spindle_on,
                holders: m.holders,
                table_on: m.table_on,
                table: m.table,
                vise: m.vise.clone(),
                parts: ids,
            };
            if f.name.is_empty() {
                f.name = m.name.clone();
            }
        }
        Some(vn) => {
            let b = f.model.clone();
            let default_name = format!("{} {vn}", f.name);
            let i = match f.variants.iter().position(|v| v.name == vn) {
                Some(i) => i,
                None => {
                    f.variants.push(Variant { name: vn.to_string(), ..Default::default() });
                    f.variants.len() - 1
                }
            };
            let v = &mut f.variants[i];
            fn diff<T: PartialEq + Clone>(a: &T, base: &T) -> Option<T> {
                if a == base { None } else { Some(a.clone()) }
            }
            v.model_name = diff(&m.name, &default_name);
            v.rides = diff(&m.rides, &b.rides);
            v.travel = diff(&m.travel, &b.travel);
            v.spindle = diff(&m.spindle, &b.spindle);
            v.spindle_on = diff(&m.spindle_on, &b.spindle_on);
            v.holders = diff(&m.holders, &b.holders);
            v.table_on = diff(&m.table_on, &b.table_on);
            v.table = diff(&m.table, &b.table);
            v.vise = diff(&m.vise, &b.vise);
            v.parts = diff(&ids, &b.parts);
        }
    }
    Ok(())
}

/// Drop pool parts no state uses any more.
fn prune(f: &mut MachineFile) {
    let used: HashSet<String> = f.model.parts.iter().chain(f.variants.iter().flat_map(|v| v.parts.iter().flatten())).cloned().collect();
    f.parts.retain(|p| used.contains(&p.id));
}

/// Write machine `f` into `dir` (made if missing): new mesh files first, then `machine.json` (through a temporary
/// file, so a reader never sees half of it), then remove mesh files nothing uses. Bumps the revision.
fn write_dir(dir: &Path, f: &mut MachineFile, new_meshes: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    prune(f);
    f.format = FORMAT.into();
    f.version = VERSION;
    f.revision += 1;
    std::fs::create_dir_all(dir.join("parts")).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    let used: HashSet<&str> = f.parts.iter().map(|p| p.mesh.as_str()).collect();
    for (rel, bytes) in new_meshes.iter().filter(|(r, _)| used.contains(r.as_str())) {
        let p = safe_join(dir, rel)?;
        if !p.is_file() {
            write_atomic(&p, bytes)?;
        }
    }
    for e in &f.parts {
        if !safe_join(dir, &e.mesh)?.is_file() {
            return Err(format!("machine {}: part {} has no mesh file {}", f.id, e.name, e.mesh));
        }
    }
    let text = serde_json::to_string_pretty(f).map_err(|e| e.to_string())?;
    write_atomic(&dir.join("machine.json"), text.as_bytes())?;
    if let Ok(rd) = std::fs::read_dir(dir.join("parts")) {
        for e in rd.flatten() {
            let rel = format!("parts/{}", e.file_name().to_string_lossy());
            if rel.ends_with(".bin") && !used.contains(rel.as_str()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    crate::cam_machine::forget_cached();
    Ok(())
}

fn write_atomic(p: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, p).map_err(|e| format!("can't write {}: {e}", p.display()))
}

/// Save machine file `f` (its id is its folder) as it is, e.g. after changing its settings, tools or notes.
pub fn save(f: &mut MachineFile) -> Result<PathBuf, String> {
    valid_id(&f.id)?;
    let dir = root().ok_or("no config folder (HOME isn't set)")?.join(&f.id);
    write_dir(&dir, f, &BTreeMap::new())?;
    Ok(dir)
}

/// Keep model `m` where reference `name` points (an installed machine or one of its variants); a name that
/// points nowhere becomes a new machine of that id. Returns the reference to it.
pub fn store_model(name: &str, m: &MachineModel) -> Result<Ref, String> {
    ensure_migrated();
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    let r = match resolve_in(&root, name) {
        Some(r) => r,
        None => match name.split_once('#') {
            Some((id, v)) if installed_in(&root, id) => Ref { id: id.into(), variant: Some(v.into()) },
            _ => {
                let id = id_from(name);
                valid_id(&id)?;
                Ref { id, variant: None }
            }
        },
    };
    let dir = root.join(&r.id);
    let mut f = if installed_in(&root, &r.id) { read_file(&dir)? } else { MachineFile { id: r.id.clone(), name: m.name.clone(), ..Default::default() } };
    let mut meshes = BTreeMap::new();
    put_model(&mut f, r.variant.as_deref(), m, &mut meshes)?;
    write_dir(&dir, &mut f, &meshes)?;
    Ok(r)
}

// ---------------------------------------------------------------- listing

/// A line about an installed machine.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub maker: String,
    pub revision: u64,
    pub parts: usize,
    pub variants: Vec<String>,
    pub settings: bool,
    pub tools: usize,
    pub vise_stations: Vec<String>,
    /// Bytes on disk (machine.json and meshes).
    pub size: u64,
}

pub fn summaries() -> Vec<Summary> {
    ensure_migrated();
    let Some(root) = root() else { return vec![] };
    ids_in(&root)
        .into_iter()
        .filter_map(|id| {
            let dir = root.join(&id);
            let f = read_file(&dir).ok()?;
            let size = dir_size(&dir);
            Some(Summary {
                id,
                name: f.name.clone(),
                maker: f.maker.clone(),
                revision: f.revision,
                parts: f.model.parts.len(),
                variants: f.variants.iter().map(|v| v.name.clone()).collect(),
                settings: f.settings.is_some(),
                tools: f.tools.len(),
                vise_stations: f.model.vise.iter().map(|s| s.name.clone()).collect(),
                size,
            })
        })
        .collect()
}

fn dir_size(d: &Path) -> u64 {
    std::fs::read_dir(d).map(|r| r.flatten().map(|e| if e.path().is_dir() { dir_size(&e.path()) } else { e.metadata().map(|m| m.len()).unwrap_or(0) }).sum()).unwrap_or(0)
}

/// Every model reference the installed machines answer to by their own names: `id` and `id#variant`
/// (machines without geometry are left out).
pub fn model_refs() -> Vec<String> {
    let Some(root) = root() else { return vec![] };
    ensure_migrated();
    let mut v = vec![];
    for id in ids_in(&root) {
        let Ok(f) = read_file(&root.join(&id)) else { continue };
        if !f.model.parts.is_empty() {
            v.push(id.clone());
        }
        v.extend(f.variants.iter().map(|x| format!("{id}#{}", x.name)));
    }
    v
}

/// Old `machines/<name>.json` files that weren't migrated (still read as before).
pub fn legacy_names() -> Vec<String> {
    let Some(root) = root() else { return vec![] };
    ensure_migrated();
    let done = read_manifest(&root).files;
    legacy_files(&root).into_iter().filter(|(f, _)| !done.contains_key(f)).map(|(_, stem)| stem).collect()
}

// ---------------------------------------------------------------- export, import, duplicate, rename, delete

/// The `.rcadmachine` bytes of an installed machine: a ZIP of its folder, made safe to hand on.
pub fn export_bytes(id: &str) -> Result<Vec<u8>, String> {
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    export_in(&root, id)
}

fn export_in(root: &Path, id: &str) -> Result<Vec<u8>, String> {
    let dir = root.join(id);
    let mut f = read_file(&dir)?;
    scrub(&mut f);
    let mut entries = vec![("machine.json".to_string(), serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?.into_bytes())];
    let mut seen = HashSet::new();
    for p in &f.parts {
        if seen.insert(p.mesh.clone()) {
            let b = std::fs::read(safe_join(&dir, &p.mesh)?).map_err(|e| format!("can't read {}: {e}", p.mesh))?;
            entries.push((p.mesh.clone(), b));
        }
    }
    crate::project::zip(&entries)
}

pub fn export(id: &str, out: &Path) -> Result<u64, String> {
    let b = export_bytes(id)?;
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(out, &b).map_err(|e| format!("can't write {}: {e}", out.display()))?;
    Ok(b.len() as u64)
}

/// This computer's home folder: `HOME`, or `USERPROFILE` on Windows.
fn home_dir() -> Option<String> {
    std::env::var("HOME").ok().or_else(|| std::env::var("USERPROFILE").ok())
}

/// Make a machine file fit to give away: the settings' model reference points at the machine itself, and
/// anything naming this computer's home folder or carrying a token is taken out.
fn scrub(f: &mut MachineFile) {
    if let Some(s) = &mut f.settings {
        s.machine.model = String::new();
    }
    let home = home_dir().filter(|h| h.len() > 1);
    let mut v = serde_json::to_value(&*f).unwrap_or_default();
    fn walk(v: &mut serde_json::Value, home: Option<&str>) {
        match v {
            serde_json::Value::String(s) => {
                if let Some(h) = home {
                    if s.contains(h) {
                        *s = s.replace(h, "~");
                    }
                }
                let low = s.to_lowercase();
                if low.contains("bearer ") || low.contains("token=") || low.contains("api_key") || low.contains("client_secret") {
                    *s = "(removed: looked like a secret)".into();
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(|x| walk(x, home)),
            serde_json::Value::Object(o) => o.values_mut().for_each(|x| walk(x, home)),
            _ => {}
        }
    }
    walk(&mut v, home.as_deref());
    if let Ok(g) = serde_json::from_value(v) {
        *f = g;
    }
}

/// What an import did.
#[derive(Clone, Debug, Serialize)]
pub struct Imported {
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub replaced: bool,
    /// Aliases dropped because another installed machine already answers to them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dropped_aliases: Vec<String>,
}

/// Install a `.rcadmachine` file (or a machine folder, or its machine.json). `id`: install it under this id
/// (default the file's own); `replace`: an installed machine of that id is replaced (it goes to the trash),
/// else the id gets a number.
pub fn import(path: &Path, id: Option<&str>, replace: bool) -> Result<Imported, String> {
    ensure_migrated();
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    import_in(&root, path, id, replace)
}

/// The files of a machine from a path: (machine.json text, other files by name).
fn read_source(path: &Path) -> Result<(String, HashMap<String, Vec<u8>>), String> {
    let dir = if path.is_dir() {
        Some(path.to_path_buf())
    } else if path.file_name().map(|n| n == "machine.json").unwrap_or(false) {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    };
    if let Some(d) = dir {
        let text = std::fs::read_to_string(d.join("machine.json")).map_err(|e| format!("can't read {}: {e}", d.join("machine.json").display()))?;
        let f = parse(&text)?;
        let mut files = HashMap::new();
        for p in &f.parts {
            if !files.contains_key(&p.mesh) {
                files.insert(p.mesh.clone(), std::fs::read(safe_join(&d, &p.mesh)?).map_err(|e| format!("can't read {}: {e}", p.mesh))?);
            }
        }
        return Ok((text, files));
    }
    let b = std::fs::read(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    if !b.starts_with(b"PK") {
        return Err(format!("{} is not a .{EXT} file (a ZIP)", path.display()));
    }
    let mut files: HashMap<String, Vec<u8>> = crate::grabcad::unzip(&b)?.into_iter().collect();
    let text = files.remove("machine.json").ok_or("the file has no machine.json")?;
    Ok((String::from_utf8(text).map_err(|_| "machine.json isn't text")?, files))
}

fn import_in(root: &Path, path: &Path, id: Option<&str>, replace: bool) -> Result<Imported, String> {
    let (text, files) = read_source(path)?;
    let mut f = parse(&text)?;
    let want = id.map(str::to_string).unwrap_or_else(|| if f.id.is_empty() { id_from(&f.name) } else { f.id.clone() });
    valid_id(&want)?;
    // every mesh is there and is what its name says
    let mut meshes = BTreeMap::new();
    for p in &f.parts {
        safe_join(root, &p.mesh)?;
        let b = files.get(&p.mesh).ok_or_else(|| format!("the file has no {} (part {})", p.mesh, p.name))?;
        let h = p.mesh.trim_start_matches("parts/").trim_end_matches(".bin");
        if !sha(b).starts_with(h) {
            return Err(format!("{} is damaged (its checksum doesn't match)", p.mesh));
        }
        meshes.insert(p.mesh.clone(), b.clone());
    }
    let replaced = installed_in(root, &want) && replace;
    let new_id = if replaced { want.clone() } else { free_id_in(root, &want) };
    // aliases are names on the computer the machine came from; keep those no other machine answers to
    let mut dropped = vec![];
    let others: HashSet<String> = ids_in(root)
        .into_iter()
        .filter(|i| *i != new_id)
        .flat_map(|i| read_file(&root.join(&i)).map(|g| g.variants.into_iter().flat_map(|v| v.aliases).chain([i]).collect::<Vec<_>>()).unwrap_or_default())
        .collect();
    for v in &mut f.variants {
        v.aliases.retain(|a| {
            let keep = !others.contains(a) && *a != new_id;
            if !keep {
                dropped.push(a.clone());
            }
            keep
        });
    }
    f.id = new_id.clone();
    // a new folder beside the others, renamed into place when complete
    let tmp = root.join(format!(".import-{}-{}", std::process::id(), now_secs()));
    let _ = std::fs::remove_dir_all(&tmp);
    let rev = f.revision;
    write_dir(&tmp, &mut f, &meshes)?;
    // an import keeps the revision it was exported at
    f.revision = rev;
    write_atomic(&tmp.join("machine.json"), serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?.as_bytes())?;
    if replaced {
        trash_in(root, &new_id)?;
    }
    std::fs::rename(&tmp, root.join(&new_id)).map_err(|e| format!("can't install the machine: {e}"))?;
    crate::cam_machine::forget_cached();
    Ok(Imported { id: new_id, name: f.name.clone(), revision: f.revision, replaced, dropped_aliases: dropped })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Move an installed machine's folder into `machines/.trash/` (recoverable by moving it back).
fn trash_in(root: &Path, id: &str) -> Result<PathBuf, String> {
    let t = root.join(TRASH);
    std::fs::create_dir_all(&t).map_err(|e| e.to_string())?;
    let to = t.join(format!("{id}-{}", now_secs()));
    std::fs::rename(root.join(id), &to).map_err(|e| format!("can't move {id} to the trash: {e}"))?;
    crate::cam_machine::forget_cached();
    Ok(to)
}

pub fn delete(id: &str) -> Result<PathBuf, String> {
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    valid_id(id)?;
    if !installed_in(&root, id) {
        return Err(format!("no machine {id:?}"));
    }
    trash_in(&root, id)
}

/// A copy of machine `id` under a new id (and name), aliases left behind (they stay the original's).
pub fn duplicate(id: &str, new_id: &str, name: Option<&str>) -> Result<String, String> {
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    valid_id(new_id)?;
    if root.join(new_id).exists() {
        return Err(format!("there is already a machine {new_id:?}"));
    }
    let dir = root.join(id);
    let mut f = read_file(&dir)?;
    let mut meshes = BTreeMap::new();
    for p in &f.parts {
        meshes.insert(p.mesh.clone(), std::fs::read(safe_join(&dir, &p.mesh)?).map_err(|e| e.to_string())?);
    }
    for v in &mut f.variants {
        v.aliases.clear();
    }
    f.id = new_id.to_string();
    f.name = name.map(str::to_string).unwrap_or_else(|| new_id.to_string());
    f.revision = 0;
    write_dir(&root.join(new_id), &mut f, &meshes)?;
    Ok(new_id.to_string())
}

/// Change a machine's name, maker or notes (its id, which documents use, stays).
pub fn rename(id: &str, name: Option<&str>, maker: Option<&str>, notes: Option<&str>) -> Result<MachineFile, String> {
    let mut f = read(id)?;
    if let Some(n) = name {
        if n.trim().is_empty() {
            return Err("a machine needs a name".into());
        }
        f.name = n.trim().to_string();
    }
    if let Some(m) = maker {
        f.maker = m.to_string();
    }
    if let Some(n) = notes {
        f.notes = n.to_string();
    }
    save(&mut f)?;
    Ok(f)
}

// ---------------------------------------------------------------- documents

/// A copy of a machine model kept in a document (`Workspace::machines`), so the document still computes on a
/// computer that doesn't have the machine: the reference it was made for, the machine's id, variant and
/// revision, and the model itself.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Snapshot {
    /// As the setups write it (`machine.model`).
    pub reference: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    pub revision: u64,
    pub name: String,
    /// SHA-256 of the model as rCAD writes it (`cam_machine::fingerprint`).
    pub sha256: String,
    /// The model's JSON, compressed (`import::pack`).
    pub model: String,
}

fn registry() -> &'static std::sync::Mutex<HashMap<String, Snapshot>> {
    static R: OnceLock<std::sync::Mutex<HashMap<String, Snapshot>>> = OnceLock::new();
    R.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Make the snapshots of a document just opened available to `cam_machine::load` for references this computer
/// has no machine for (the latest opened wins).
pub fn register(snaps: &[Snapshot]) {
    if snaps.is_empty() {
        return;
    }
    if let Ok(mut r) = registry().lock() {
        for s in snaps {
            if r.get(&s.reference).map(|o| o.sha256 != s.sha256).unwrap_or(true) {
                r.insert(s.reference.clone(), s.clone());
                crate::cam_machine::forget_cached();
            }
        }
    }
}

/// The model a document's snapshot holds for a reference.
pub fn registered(reference: &str) -> Option<MachineModel> {
    let s = registry().lock().ok()?.get(reference).cloned()?;
    let b = crate::import::unpack(&s.model).ok()?;
    serde_json::from_slice(&b).ok()
}

/// Bring a document's snapshots up to date with `refs` (its setups' machine references): a reference this
/// computer has a machine for is copied when the copy differs; one it hasn't keeps the copy it came with;
/// copies nothing refers to are dropped. Returns whether anything changed.
pub fn refresh(snaps: &mut Vec<Snapshot>, refs: &[String]) -> bool {
    let mut want: Vec<&String> = refs.iter().filter(|r| !r.is_empty() && !is_path(r)).collect();
    want.sort();
    want.dedup();
    let before = snaps.clone();
    let mut out = vec![];
    for r in want {
        let installed = resolve(r).and_then(|x| read(&x.id).ok().map(|f| (x, f)));
        match installed {
            Some((x, f)) => {
                let Some(bytes) = crate::cam_machine::fingerprint(r) else { continue };
                let h = sha(&bytes);
                match snaps.iter().find(|s| s.reference == *r && s.sha256 == h) {
                    Some(s) => out.push(Snapshot { revision: f.revision, id: x.id.clone(), variant: x.variant.clone(), ..s.clone() }),
                    None => {
                        out.push(Snapshot { reference: r.clone(), id: x.id, variant: x.variant, revision: f.revision, name: f.name, sha256: h, model: crate::import::pack(&bytes) })
                    }
                }
            }
            None => out.extend(snaps.iter().find(|s| s.reference == *r).cloned()),
        }
    }
    *snaps = out;
    register(snaps);
    *snaps != before
}

/// Where a setup's machine model comes from: this computer's machine, the document's copy, or nowhere.
pub fn status(reference: &str, snaps: &[Snapshot]) -> serde_json::Value {
    if reference.is_empty() {
        return serde_json::Value::Null;
    }
    let snap = snaps.iter().find(|s| s.reference == reference);
    let mut v = serde_json::json!({"model": reference});
    if is_path(reference) {
        v["source"] = "file".into();
        return v;
    }
    if let Some(r) = resolve(reference) {
        let f = read(&r.id).ok();
        v["source"] = "installed".into();
        v["machine"] = r.id.clone().into();
        v["revision"] = f.as_ref().map(|f| f.revision).unwrap_or(0).into();
        if let Some(s) = snap {
            v["document_revision"] = s.revision.into();
            let same = crate::cam_machine::fingerprint(reference).map(|b| sha(&b) == s.sha256).unwrap_or(false);
            if !same {
                v["note"] = "the document's copy of the machine is older or from another computer; this computer's machine is used and saving the document updates its copy".into();
            }
        }
    } else if let Some(s) = snap {
        v["source"] = "document".into();
        v["machine"] = s.id.clone().into();
        v["document_revision"] = s.revision.into();
        v["note"] = format!("this computer has no machine {}: the copy kept in the document is used (install it with cam_machine import to edit it)", s.id).into();
    } else if root().map(|r| r.join(format!("{reference}.json")).is_file()).unwrap_or(false) {
        v["source"] = "old machine file".into();
    } else {
        v["source"] = "missing".into();
    }
    v
}

// ---------------------------------------------------------------- the default machine

fn default_file() -> Option<PathBuf> {
    root().map(|r| r.join("default"))
}

/// The machine new setups start from (set when a setup's machine is saved).
pub fn default_id() -> Option<String> {
    let id = std::fs::read_to_string(default_file()?).ok()?.trim().to_string();
    root().filter(|r| installed_in(r, &id)).map(|_| id)
}

pub fn set_default(id: &str) -> Result<(), String> {
    let p = default_file().ok_or("no config folder (HOME isn't set)")?;
    std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
    write_atomic(&p, id.as_bytes())
}

/// The settings new setups start from: the default machine's, else the only machine with settings. Their model
/// reference points at the machine when it has geometry and they name none.
pub fn default_settings() -> Option<MachineSettings> {
    ensure_migrated();
    let id = default_id().or_else(|| {
        let with: Vec<String> = ids().into_iter().filter(|i| read(i).map(|f| f.settings.is_some()).unwrap_or(false)).collect();
        (with.len() == 1).then(|| with[0].clone())
    })?;
    let f = read(&id).ok()?;
    let mut s = f.settings?;
    if s.machine.model.is_empty() && !f.model.parts.is_empty() {
        s.machine.model = id;
    }
    Some(s)
}

/// Keep setup settings as their machine's (the machine `settings.machine.model` names), and make it the default.
/// None when they name no installed machine.
pub fn save_settings(s: &MachineSettings) -> Option<Result<PathBuf, String>> {
    let r = resolve(&s.machine.model)?;
    Some((|| {
        let mut f = read(&r.id)?;
        let mut keep = s.clone();
        // the machine's own reference is the machine; a variant is the setup's business
        keep.machine.model = String::new();
        f.settings = Some(keep);
        let dir = save(&mut f)?;
        set_default(&r.id)?;
        Ok(dir.join("machine.json"))
    })())
}

// ---------------------------------------------------------------- sync through the rCAD server

/// Biggest `.rcadmachine` a server takes.
pub const MAX_PACKAGE: u64 = 64 << 20;
const SYNC_FILE: &str = ".sync.json";

/// Check a `.rcadmachine` file sent to a server as machine `id`: a machine file of that id whose meshes are all
/// there and match their hashes.
pub fn check_package(bytes: &[u8], id: &str) -> Result<MachineFile, String> {
    if !bytes.starts_with(b"PK") {
        return Err("not a .rcadmachine file (a ZIP)".into());
    }
    let files: HashMap<String, Vec<u8>> = crate::grabcad::unzip(bytes)?.into_iter().collect();
    let text = files.get("machine.json").ok_or("the file has no machine.json")?;
    let f = parse(std::str::from_utf8(text).map_err(|_| "machine.json isn't text")?)?;
    if f.id != id {
        return Err(format!("that is machine {:?}, not {id:?}", f.id));
    }
    for p in &f.parts {
        let b = files.get(&p.mesh).ok_or_else(|| format!("the file has no {} (part {})", p.mesh, p.name))?;
        if !sha(b).starts_with(p.mesh.trim_start_matches("parts/").trim_end_matches(".bin")) {
            return Err(format!("{} is damaged (its checksum doesn't match)", p.mesh));
        }
    }
    Ok(f)
}

/// A `.rcadmachine` file's name and revision, without checking the meshes.
pub fn peek_package(bytes: &[u8]) -> Option<(String, u64)> {
    let files = crate::grabcad::unzip(bytes).ok()?;
    let text = files.into_iter().find(|(n, _)| n == "machine.json")?.1;
    let f = parse(std::str::from_utf8(&text).ok()?).ok()?;
    Some((f.name, f.revision))
}

/// What both sides had the last time a machine was synced with a server: the local export's sha256 and the
/// server's etag.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Synced {
    pub local: String,
    pub remote: String,
    /// A copy a conflict installed here: kept on this computer only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
}

/// What a sync did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SyncReport {
    pub host: String,
    /// Sent to the server (new there, or changed here only).
    pub pushed: Vec<String>,
    /// Installed or updated from the server (new here, or changed there only).
    pub pulled: Vec<String>,
    pub unchanged: Vec<String>,
    /// Changed on both sides since the last sync: this computer's is kept and the server's is installed
    /// beside it as (id, the copy's id). Nothing is overwritten.
    pub conflicts: Vec<(String, String)>,
    pub errors: Vec<String>,
}

/// Sync every machine with the paired rCAD server (`remote::load_server`).
pub fn sync() -> Result<SyncReport, String> {
    ensure_migrated();
    let s = crate::remote::load_server().ok_or("this computer isn't paired with an rCAD server (start screen: another computer)")?;
    let c = crate::remote::Client::connect(&s)?;
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    sync_in(&root, &c)
}

/// Sync the machines in `root` with server `c`. A machine only here is sent; one only there is installed; one
/// changed on one side since the last sync goes to the other; one changed on both keeps this computer's and
/// installs the server's beside it. A machine deleted here comes back from the server (delete it there too by
/// not syncing it: nothing is deleted by a sync).
pub fn sync_in(root: &Path, c: &crate::remote::Client) -> Result<SyncReport, String> {
    if !c.has_machines() {
        return Err(format!("{} doesn't keep machines yet (its rCAD server needs updating)", if c.host.is_empty() { "the server" } else { &c.host }));
    }
    std::fs::create_dir_all(root).map_err(|e| format!("can't make {}: {e}", root.display()))?;
    let host = if c.host.is_empty() { c.base.clone() } else { c.host.clone() };
    let mut rep = SyncReport { host: host.clone(), ..Default::default() };
    let state_path = root.join(SYNC_FILE);
    let mut state: BTreeMap<String, BTreeMap<String, Synced>> = std::fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mine = state.entry(host.clone()).or_default();
    let remote: BTreeMap<String, String> = c.machines()?.into_iter().filter_map(|v| Some((v.get("id")?.as_str()?.to_string(), v.get("etag")?.as_str()?.to_string()))).collect();
    let local: Vec<String> = ids_in(root);
    let mut all: Vec<String> = local.iter().cloned().chain(remote.keys().cloned()).collect();
    all.sort();
    all.dedup();
    let pull = |id: &str, as_id: &str, replace: bool| -> Result<(), String> {
        let (bytes, _) = c.machine(id)?;
        let tmp = root.join(format!(".sync-{}-{}.{EXT}", std::process::id(), now_secs()));
        std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
        let r = import_in(root, &tmp, Some(as_id), replace);
        let _ = std::fs::remove_file(&tmp);
        r.map(|_| ())
    };
    for id in all {
        let here = local.contains(&id);
        let there = remote.get(&id).cloned();
        let base = mine.get(&id).cloned();
        let res: Result<(), String> = (|| {
            let hl = if here { Some(sha(&export_in(root, &id)?)) } else { None };
            match (hl, there) {
                (Some(_), None) if base.as_ref().is_some_and(|b| b.local_only) => rep.unchanged.push(id.clone()),
                (Some(hl), None) => {
                    let tag = c.put_machine(&id, &export_in(root, &id)?, "").map_err(|e| e.to_string())?;
                    mine.insert(id.clone(), Synced { local: hl, remote: tag, local_only: false });
                    rep.pushed.push(id.clone());
                }
                (None, Some(hr)) => {
                    pull(&id, &id, false)?;
                    mine.insert(id.clone(), Synced { local: sha(&export_in(root, &id)?), remote: hr, local_only: false });
                    rep.pulled.push(id.clone());
                }
                (Some(hl), Some(hr)) => {
                    let lc = base.as_ref().map(|b| b.local != hl).unwrap_or(true);
                    let rc = base.as_ref().map(|b| b.remote != hr).unwrap_or(true);
                    if hl == hr || (!lc && !rc) {
                        mine.insert(id.clone(), Synced { local: hl, remote: hr, local_only: false });
                        rep.unchanged.push(id.clone());
                    } else if lc && !rc {
                        let tag = c.put_machine(&id, &export_in(root, &id)?, &hr).map_err(|e| e.to_string())?;
                        mine.insert(id.clone(), Synced { local: hl, remote: tag, local_only: false });
                        rep.pushed.push(id.clone());
                    } else if rc && !lc {
                        pull(&id, &id, true)?;
                        mine.insert(id.clone(), Synced { local: sha(&export_in(root, &id)?), remote: hr, local_only: false });
                        rep.pulled.push(id.clone());
                    } else {
                        // keep this computer's (the next change here goes up as usual) and theirs beside it,
                        // on this computer only
                        let copy = free_id_in(root, &format!("{id} ({host})"));
                        pull(&id, &copy, false)?;
                        mine.insert(id.clone(), Synced { local: hl, remote: hr, local_only: false });
                        mine.insert(copy.clone(), Synced { local: sha(&export_in(root, &copy)?), remote: String::new(), local_only: true });
                        rep.conflicts.push((id.clone(), copy));
                    }
                }
                (None, None) => {}
            }
            Ok(())
        })();
        if let Err(e) = res {
            rep.errors.push(format!("{id}: {e}"));
        }
    }
    if let Ok(t) = serde_json::to_string_pretty(&state) {
        let _ = write_atomic(&state_path, t.as_bytes());
    }
    Ok(rep)
}

// ---------------------------------------------------------------- migration from the old layout

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub version: u32,
    /// Old file name → what it became, with the SHA-256 it had then.
    pub files: BTreeMap<String, Migrated>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, Migrated>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Migrated {
    pub sha256: String,
    pub to: String,
    pub at: u64,
}

/// What a migration did (or, dry, would do).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    /// New machine id → the old files it holds (file → reference).
    pub machines: BTreeMap<String, Vec<(String, String)>>,
    /// Old files left as they were, and why.
    pub skipped: Vec<(String, String)>,
    /// Where machine.json's settings went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_to: Option<String>,
    /// Bytes of the old files and of the new folders.
    pub old_bytes: u64,
    pub new_bytes: u64,
    pub errors: Vec<String>,
}

fn read_manifest(root: &Path) -> Manifest {
    std::fs::read_to_string(root.join(MANIFEST)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The old one-file machines at the top of `root`: (file name, stem = the name documents use).
fn legacy_files(root: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::fs::read_dir(root)
        .map(|r| {
            r.flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    let stem = n.strip_suffix(".json")?.to_string();
                    (n != MANIFEST && n != SYNC_FILE && !stem.starts_with('.')).then_some((n, stem))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Migrate once per process (the machine library calls this before it looks at machines).
pub fn ensure_migrated() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        // tests use their own folders, never the user's
        if cfg!(test) || std::env::var_os("RCAD_NO_MACHINE_MIGRATION").is_some() {
            return;
        }
        let Some(root) = root() else { return };
        if !root.is_dir() && crate::cam::library_path().map(|p| !p.with_file_name("machine.json").is_file()).unwrap_or(true) {
            return;
        }
        let r = migrate_in(&root, crate::cam::library_path().map(|p| p.with_file_name("machine.json")).as_deref(), false);
        if !r.machines.is_empty() || r.settings_to.is_some() {
            eprintln!(
                "rcad: moved {} old machine file(s) into {} machine folder(s) in {} (the old files are kept as they were)",
                r.machines.values().map(Vec::len).sum::<usize>(),
                r.machines.len(),
                root.display()
            );
        }
        for e in &r.errors {
            eprintln!("rcad: machine migration: {e}");
        }
    });
}

/// Migrate the old files in `root` (and the saved settings `settings_file`, the old machine.json) that
/// `machines/migrated.json` doesn't list yet. Old files are only read. Machines are grouped by name: a file whose
/// name is another's plus "-…" or ".…" (DMC2-ATC, DMC2.backup-…) and that shares a part with it becomes a
/// variant of it. Each machine is written to a temporary folder, read back and compared with every old file it
/// holds, and only renamed into place when they are identical.
pub fn migrate_in(root: &Path, settings_file: Option<&Path>, dry_run: bool) -> Report {
    let mut rep = Report::default();
    let mut manifest = read_manifest(root);
    let files: Vec<(String, String)> = legacy_files(root).into_iter().filter(|(f, _)| !manifest.files.contains_key(f)).collect();
    // read them
    let mut models: BTreeMap<String, (String, MachineModel, String)> = BTreeMap::new(); // stem -> (file, model, sha)
    for (file, stem) in &files {
        let p = root.join(file);
        let Ok(bytes) = std::fs::read(&p) else {
            rep.skipped.push((file.clone(), "can't be read".into()));
            continue;
        };
        rep.old_bytes += bytes.len() as u64;
        match serde_json::from_slice::<MachineModel>(&bytes) {
            Ok(m) if valid_id(stem).is_ok() => {
                models.insert(stem.clone(), (file.clone(), m, sha(&bytes)));
            }
            Ok(_) => rep.skipped.push((file.clone(), "its name can't be a machine id".into())),
            Err(e) => rep.skipped.push((file.clone(), format!("not a machine model: {e}"))),
        }
    }
    // group: a root is a stem no other read stem is a prefix of (with - or .), sharing a part mesh with it
    let meshes_of = |m: &MachineModel| -> HashSet<String> { m.parts.iter().map(|p| p.mesh.clone()).collect() };
    let stems: Vec<String> = models.keys().cloned().collect();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for s in &stems {
        let base = stems
            .iter()
            .filter(|b| *b != s && (s.starts_with(&format!("{b}-")) || s.starts_with(&format!("{b}."))))
            .filter(|b| !installed_in(root, b) || models.contains_key(*b))
            .min_by_key(|b| b.len())
            .filter(|b| {
                let mb = meshes_of(&models[*b].1);
                models[s].1.parts.iter().any(|p| mb.contains(&p.mesh))
            });
        match base {
            Some(b) => groups.entry(b.clone()).or_default().push(s.clone()),
            None => groups.entry(s.clone()).or_default().insert(0, s.clone()),
        }
    }
    for (id, members) in groups {
        let mut f = if installed_in(root, &id) { read_file(&root.join(&id)).unwrap_or_default() } else { MachineFile { id: id.clone(), ..Default::default() } };
        let base_existing = installed_in(root, &id);
        let mut meshes = BTreeMap::new();
        let mut done = vec![];
        let mut ok = true;
        for s in &members {
            let (file, m, _) = &models[s];
            let variant = if *s == id && !base_existing {
                f.name = m.name.clone();
                None
            } else {
                let v = s.strip_prefix(&id).map(|r| r.trim_start_matches(['-', '.']).to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| s.clone());
                Some(v)
            };
            if let Err(e) = put_model(&mut f, variant.as_deref(), m, &mut meshes) {
                rep.errors.push(format!("{file}: {e}"));
                ok = false;
                break;
            }
            if let Some(v) = &variant {
                let vv = f.variants.iter_mut().find(|x| x.name == *v).unwrap();
                if !vv.aliases.contains(s) {
                    vv.aliases.push(s.clone());
                }
            }
            done.push((file.clone(), Ref { id: id.clone(), variant }.text()));
        }
        if !ok {
            continue;
        }
        if dry_run {
            rep.machines.insert(id.clone(), done);
            continue;
        }
        let tmp = root.join(format!(".migrate-{}-{}", std::process::id(), now_secs()));
        let _ = std::fs::remove_dir_all(&tmp);
        if base_existing {
            // reuse the meshes already there
            if let Ok(rd) = std::fs::read_dir(root.join(&id).join("parts")) {
                for e in rd.flatten() {
                    let rel = format!("parts/{}", e.file_name().to_string_lossy());
                    if !meshes.contains_key(&rel) {
                        if let Ok(b) = std::fs::read(e.path()) {
                            meshes.insert(rel, b);
                        }
                    }
                }
            }
        }
        let res = write_dir(&tmp, &mut f, &meshes).and_then(|_| {
            // read every old file back from the new layout
            let g = read_file(&tmp)?;
            for (file, r) in &done {
                let stem = file.trim_end_matches(".json");
                let back = model_in(&tmp, &g, r.split_once('#').map(|x| x.1))?;
                if back != models[stem].1 {
                    return Err(format!("{file} doesn't read back identical from the new layout"));
                }
            }
            Ok(())
        });
        match res {
            Ok(()) => {
                if base_existing {
                    let _ = trash_in(root, &id);
                }
                if let Err(e) = std::fs::rename(&tmp, root.join(&id)) {
                    rep.errors.push(format!("{id}: can't move the new folder into place: {e}"));
                    let _ = std::fs::remove_dir_all(&tmp);
                    continue;
                }
                for (file, r) in &done {
                    let stem = file.trim_end_matches(".json");
                    manifest.files.insert(file.clone(), Migrated { sha256: models[stem].2.clone(), to: r.clone(), at: now_secs() });
                }
                rep.new_bytes += dir_size(&root.join(&id));
                rep.machines.insert(id.clone(), done);
            }
            Err(e) => {
                rep.errors.push(format!("{id}: {e}; its old files are left as they were"));
                let _ = std::fs::remove_dir_all(&tmp);
            }
        }
    }
    // the old saved machine settings (machine.json beside tools.json)
    if let Some(sf) = settings_file.filter(|p| p.is_file()) {
        let key = "machine.json".to_string();
        if let Ok(bytes) = std::fs::read(sf) {
            let h = sha(&bytes);
            if !manifest.settings.contains_key(&key) {
                match serde_json::from_slice::<MachineSettings>(&bytes) {
                    Ok(s) => {
                        // the machine its model names, else the only machine, else a new one
                        let ids = ids_in(root);
                        let target = resolve_in(root, &s.machine.model).map(|r| r.id).or_else(|| (ids.len() == 1).then(|| ids[0].clone())).unwrap_or_else(|| {
                            let n = if s.machine.name.trim().is_empty() { "My machine".to_string() } else { s.machine.name.clone() };
                            free_id_in(root, &id_from(&n))
                        });
                        rep.settings_to = Some(target.clone());
                        if !dry_run {
                            let dir = root.join(&target);
                            let mut f = if installed_in(root, &target) {
                                read_file(&dir).unwrap_or_default()
                            } else {
                                MachineFile { id: target.clone(), name: if s.machine.name.is_empty() { target.clone() } else { s.machine.name.clone() }, ..Default::default() }
                            };
                            if f.settings.is_none() {
                                f.settings = Some(s);
                                match write_dir(&dir, &mut f, &BTreeMap::new()) {
                                    Ok(()) => {
                                        if !root.join("default").exists() {
                                            let _ = write_atomic(&root.join("default"), target.as_bytes());
                                        }
                                        manifest.settings.insert(key, Migrated { sha256: h, to: target, at: now_secs() });
                                    }
                                    Err(e) => rep.errors.push(format!("machine.json: {e}")),
                                }
                            } else {
                                manifest.settings.insert(key, Migrated { sha256: h, to: format!("{target} (it already had settings: left as they were)"), at: now_secs() });
                            }
                        }
                    }
                    Err(e) => rep.errors.push(format!("machine.json isn't machine settings: {e}")),
                }
            }
        }
    }
    if !dry_run && (!rep.machines.is_empty() || rep.settings_to.is_some()) {
        manifest.version = 1;
        if let Ok(t) = serde_json::to_string_pretty(&manifest) {
            let _ = std::fs::create_dir_all(root);
            if let Err(e) = write_atomic(&root.join(MANIFEST), t.as_bytes()) {
                rep.errors.push(e);
            }
        }
    }
    rep
}

/// Run the migration now (`rcad machine migrate`), for the user's config folder.
pub fn migrate(dry_run: bool) -> Result<Report, String> {
    let root = root().ok_or("no config folder (HOME isn't set)")?;
    Ok(migrate_in(&root, crate::cam::library_path().map(|p| p.with_file_name("machine.json")).as_deref(), dry_run))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn part(name: &str, carrier: Carrier, size: f32) -> MachinePart {
        let tris = crate::cam_machine::cuboid([size as f64, 1.0, 2.0]);
        let tris: Vec<[Vec3; 3]> = tris.into_iter().collect();
        MachinePart { name: name.into(), carrier, color: [1, 2, 3], mesh: crate::cam_machine::pack_tris(&tris) }
    }

    fn mill(name: &str, extra: &[&str]) -> MachineModel {
        let mut parts = vec![part("Base/frame", Carrier::Base, 10.0), part("Y axis/table", Carrier::Y, 8.0), part("Head/spindle", Carrier::Z, 3.0)];
        for (k, e) in extra.iter().enumerate() {
            parts.push(part(e, Carrier::Y, 4.0 + k as f32));
        }
        MachineModel {
            name: name.into(),
            parts,
            travel: [[-100.0, 100.0], [-50.0, 50.0], [-80.0, 0.0]],
            spindle: [0.0, 0.0, 30.0],
            table: [0.0, 0.0, 5.0],
            vise: vec![ViseStation { name: "left".into(), fixed_face: -7.8, y: -350.3, ledge_z: 34.4, ..Default::default() }],
            ..Default::default()
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rcad-machine-test-{tag}-{}-{}", std::process::id(), now_secs()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn old_layout_migrates_losslessly_and_leaves_the_old_files() {
        let root = tmp("migrate");
        let base = mill("Mill", &[]);
        let mut atc = mill("Mill-ATC", &["ATC/carousel"]);
        atc.holders = true;
        atc.spindle = [0.0, 0.0, 40.0];
        let mut job = mill("Mill-job", &["left station: blank"]);
        job.vise[0].fixed_face = 25.5;
        let backup = mill("Mill", &[]);
        let other = MachineModel { name: "Router".into(), parts: vec![part("Gantry", Carrier::X, 50.0)], ..Default::default() };
        let write = |n: &str, m: &MachineModel| std::fs::write(root.join(n), serde_json::to_string(m).unwrap()).unwrap();
        write("Mill.json", &base);
        write("Mill-ATC.json", &atc);
        write("Mill-job.json", &job);
        write("Mill.backup-2026.json", &backup);
        write("Router.json", &other);
        std::fs::write(root.join("Mill.json.bak-1"), "old").unwrap();
        std::fs::write(root.join("broken.json"), "{").unwrap();
        let before: Vec<(String, Vec<u8>)> = legacy_files(&root).iter().map(|(f, _)| (f.clone(), std::fs::read(root.join(f)).unwrap())).collect();
        let settings = root.join("../settings-machine.json");
        let s = MachineSettings {
            post: "rcnc".into(),
            max_rpm: 24000.0,
            machine: crate::cam::Machine { model: "Mill".into(), spindle_power: 2600.0, ..Default::default() },
            ..Default::default()
        };
        std::fs::write(&settings, serde_json::to_string(&s).unwrap()).unwrap();

        let dry = migrate_in(&root, Some(&settings), true);
        assert_eq!(dry.machines.keys().collect::<Vec<_>>(), ["Mill", "Router"]);
        assert!(!root.join("Mill").exists(), "a dry run writes nothing");

        let r = migrate_in(&root, Some(&settings), false);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.machines["Mill"].len(), 4);
        assert_eq!(r.settings_to.as_deref(), Some("Mill"));
        assert!(r.skipped.iter().any(|(f, _)| f == "broken.json"));
        // the old files are untouched
        for (f, b) in &before {
            assert_eq!(&std::fs::read(root.join(f)).unwrap(), b, "{f} changed");
        }
        // every old name reads back identical
        for (stem, m) in [("Mill", &base), ("Mill-ATC", &atc), ("Mill-job", &job), ("Mill.backup-2026", &backup), ("Router", &other)] {
            let r = resolve_in(&root, stem).unwrap_or_else(|| panic!("{stem} doesn't resolve"));
            let dir = root.join(&r.id);
            let back = model_in(&dir, &read_file(&dir).unwrap(), r.variant.as_deref()).unwrap();
            assert_eq!(&back, m, "{stem}");
        }
        let f = read_file(&root.join("Mill")).unwrap();
        assert_eq!(f.variants.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["ATC", "job", "backup-2026"]);
        // shared parts are stored once: base 3 + carousel + blank
        assert_eq!(f.parts.len(), 5);
        let atc_v = f.variants.iter().find(|v| v.name == "ATC").unwrap();
        assert_eq!((atc_v.holders, atc_v.travel.is_none(), atc_v.vise.is_none()), (Some(true), true, true));
        assert_eq!(f.settings.as_ref().map(|s| s.post.as_str()), Some("rcnc"));
        assert_eq!(resolve_in(&root, "Mill#ATC"), Some(Ref { id: "Mill".into(), variant: Some("ATC".into()) }));
        // running it again does nothing
        let again = migrate_in(&root, Some(&settings), false);
        assert!(again.machines.is_empty() && again.errors.is_empty() && again.settings_to.is_none());
        let _ = std::fs::remove_file(settings);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn export_import_round_trip() {
        let root = tmp("export");
        let mut f = MachineFile { id: "Mill".into(), name: "Mill".into(), maker: "Me".into(), ..Default::default() };
        let mut meshes = BTreeMap::new();
        put_model(&mut f, None, &mill("Mill", &[]), &mut meshes).unwrap();
        put_model(&mut f, Some("ATC"), &mill("Mill ATC", &["ATC/arm"]), &mut meshes).unwrap();
        f.variants[0].aliases.push("Mill-ATC".into());
        let home = home_dir().unwrap_or_else(|| "/home/someone".into());
        f.settings = Some(MachineSettings {
            post: "rcnc".into(),
            machine: crate::cam::Machine { model: format!("{home}/machines/Mill.json"), ..Default::default() },
            post_text: crate::cam::PostText { header: format!("(made in {home}/jobs)"), ..Default::default() },
            ..Default::default()
        });
        f.tools = vec![Tool { number: 5, name: "3 FLUTE DLC 1/4".into(), diameter: 6.35, stickout: 32.0, ..Default::default() }];
        write_dir(&root.join("Mill"), &mut f, &meshes).unwrap();
        let zip = export_in(&root, "Mill").unwrap();
        let unzipped = crate::grabcad::unzip(&zip).unwrap();
        let text = String::from_utf8_lossy(&unzipped.iter().find(|(n, _)| n == "machine.json").unwrap().1).into_owned();
        assert!(!text.contains(&home), "the export names the home folder");
        assert_eq!(unzipped.len(), 1 + 4, "machine.json and the four meshes");
        let out = root.join("mill.rcadmachine");
        std::fs::write(&out, &zip).unwrap();
        // under its own id it gets a number, aliases already answered by Mill are dropped
        let imp = import_in(&root, &out, None, false).unwrap();
        assert_eq!(imp.id, "Mill 2");
        assert_eq!(imp.dropped_aliases, ["Mill-ATC"]);
        let a = read_file(&root.join("Mill")).unwrap();
        let b = read_file(&root.join("Mill 2")).unwrap();
        for v in [None, Some("ATC")] {
            assert_eq!(model_in(&root.join("Mill"), &a, v).unwrap(), model_in(&root.join("Mill 2"), &b, v).unwrap());
        }
        assert_eq!((b.tools.clone(), b.maker.as_str(), b.revision), (a.tools.clone(), "Me", a.revision));
        assert_eq!(b.settings.as_ref().unwrap().machine.model, "");
        assert!(b.settings.as_ref().unwrap().post_text.header.contains("~/jobs"));
        // replace keeps the id and trashes the old copy
        let imp = import_in(&root, &out, Some("Mill 2"), true).unwrap();
        assert!(imp.replaced && imp.id == "Mill 2");
        assert!(root.join(TRASH).read_dir().unwrap().count() == 1);
        // a damaged mesh is refused
        let mut files: Vec<(String, Vec<u8>)> = crate::grabcad::unzip(&zip).unwrap();
        for (n, b) in files.iter_mut() {
            if n.starts_with("parts/") {
                b[3] ^= 0xff;
                break;
            }
        }
        std::fs::write(&out, crate::project::zip(&files).unwrap()).unwrap();
        assert!(import_in(&root, &out, Some("X"), false).unwrap_err().contains("damaged"));
        // a newer format is refused
        let newer = serde_json::to_string(&MachineFile { version: VERSION + 1, ..Default::default() }).unwrap();
        assert!(parse(&newer).unwrap_err().contains("newer rCAD"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn variants_store_only_what_differs_and_unused_meshes_go() {
        let root = tmp("store");
        let dir = root.join("Mill");
        let mut f = MachineFile { id: "Mill".into(), name: "Mill".into(), ..Default::default() };
        let mut meshes = BTreeMap::new();
        put_model(&mut f, None, &mill("Mill", &[]), &mut meshes).unwrap();
        put_model(&mut f, Some("job"), &mill("Mill job", &["blank"]), &mut meshes).unwrap();
        write_dir(&dir, &mut f, &meshes).unwrap();
        let v = &f.variants[0];
        assert!(v.model_name.is_none() && v.travel.is_none() && v.parts.as_ref().map(Vec::len) == Some(4));
        assert_eq!(std::fs::read_dir(dir.join("parts")).unwrap().count(), 4);
        // the variant goes back to the normal parts: the blank's mesh file is removed
        let mut meshes = BTreeMap::new();
        put_model(&mut f, Some("job"), &mill("Mill job", &[]), &mut meshes).unwrap();
        write_dir(&dir, &mut f, &meshes).unwrap();
        assert!(f.variants[0].parts.is_none());
        assert_eq!(std::fs::read_dir(dir.join("parts")).unwrap().count(), 3);
        assert_eq!(f.revision, 2);
        let _ = std::fs::remove_dir_all(&root);
    }
}
