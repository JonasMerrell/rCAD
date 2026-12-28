//! Plugins: folders of Rhai scripts with a `plugin.toml` that add feature types, commands and
//! exporters to rCAD (see docs/plugins.md and https://github.com/JonasMerrell/rcad-plugins).
//!
//! They live in `~/.config/cad-rust-app/plugins/<id>/`; `plugins.json` beside that folder keeps which
//! are enabled and which permissions the user trusted each with. A plugin that isn't trusted yet
//! provides nothing until the user (or an agent installing it with `trust`) says so. The trust is for
//! a copy from one source: installed from somewhere else, the plugin has to be trusted again.
//!
//! - **Features** are custom features (`script::CustomDef`). Using one copies its script into the
//!   document with the plugin's id and version, so the document rebuilds where the plugin isn't
//!   installed (another computer, the phone app). When the installed plugin's copy differs, the
//!   editor offers to update the document's copy; it never does so on its own. Feature scripts get
//!   the shape API only, whatever the plugin's permissions: no files, no network.
//! - **Commands** are macros: a script given the open document as `doc`, which changes it through
//!   the same operations as the MCP tools (`doc.tool(name, args)`, `doc.sketch`, `doc.extrude`, …),
//!   with the values from its form as variables. The change is one undo step.
//! - **Exporters** turn the active Part Studio into a file: the script returns the file's text and
//!   rCAD writes it where the user chose.
//!
//! Commands and exporters get files only with the `files` permission and the network only with
//! `network`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::script::{CustomDef, ParamDef, PluginSource};

/// The plugin index rCAD's plugin manager reads by default: the public rcad-plugins repository.
pub const DEFAULT_INDEX: &str = "https://raw.githubusercontent.com/JonasMerrell/rcad-plugins/main/index.json";

/// Permissions a plugin can ask for, with what the trust dialog says about each.
pub const PERMISSIONS: &[(&str, &str)] = &[
    ("files", "read and write files on this computer (its commands and exporters)"),
    ("network", "reach the internet (http_get / http_post in its commands and exporters)"),
    ("process", "run its own program on this computer, with your user's rights (an external-process plugin)"),
    ("agent", "ask Claude, with your sign-in and your Claude usage, to work on the open document with rCAD's tools (from its commands, with the pictures you give them)"),
];

/// Parameter kinds of features and command forms.
pub const PARAM_KINDS: &[&str] = &["length", "angle", "number", "count", "bool", "text", "image"];

// ---------------------------------------------------------------- manifest

/// A `plugin.toml`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub plugin: Info,
    #[serde(default, rename = "feature", skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<FeatureDecl>,
    #[serde(default, rename = "command", skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandDecl>,
    #[serde(default, rename = "exporter", skip_serializing_if = "Vec::is_empty")]
    pub exporters: Vec<ExporterDecl>,
    /// An external-process plugin (see `plugin_proc`): the program rCAD starts and talks JSON-RPC to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessDecl>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Info {
    /// Lowercase letters, digits and dashes; the folder name and how documents and tools refer to it.
    pub id: String,
    pub name: String,
    /// major.minor.patch
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    /// An SPDX identifier such as MIT.
    #[serde(default)]
    pub license: String,
    /// The oldest rCAD it works with.
    #[serde(default)]
    pub min_rcad: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    /// What it may do beyond building shapes: `files`, `network`, `process`, `agent` (see `PERMISSIONS`).
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Other plugins (ids) its commands use, e.g. features they add through the tools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
}

/// A feature type.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureDecl {
    /// What the toolbar and feature tree call it; also its name in documents.
    pub name: String,
    /// The Rhai file that builds it, relative to the plugin's folder.
    pub script: String,
    #[serde(default)]
    pub description: String,
    /// What it asks the user to pick: "" (nothing), "points" or "faces".
    #[serde(default)]
    pub selection: String,
    /// Files put in front of the script (shared functions); they are part of the copy a document keeps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    #[serde(default, rename = "param")]
    pub params: Vec<ParamDecl>,
}

/// A command: a macro run on the open document from the command palette or the toolbar.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDecl {
    pub name: String,
    pub script: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// The form shown before it runs; each value is a variable of the script.
    #[serde(default, rename = "input")]
    pub inputs: Vec<ParamDecl>,
    /// Also a toolbar button (else only the command palette).
    #[serde(default)]
    pub toolbar: bool,
}

/// An exporter: the active Part Studio to a file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExporterDecl {
    pub name: String,
    pub script: String,
    /// The file extension, without the dot.
    pub extension: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    #[serde(default, rename = "input")]
    pub inputs: Vec<ParamDecl>,
}

/// One parameter of a feature or one field of a command's form.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParamDecl {
    /// The script variable.
    pub name: String,
    #[serde(default)]
    pub label: String,
    /// length (mm), angle (degrees), number, count (whole number), bool, text (command forms only)
    #[serde(default = "length")]
    pub kind: String,
    /// A number, an expression such as "w / 2", true/false, or text.
    #[serde(default = "no_value")]
    pub default: toml::Value,
}

impl Default for ParamDecl {
    fn default() -> Self {
        ParamDecl { name: String::new(), label: String::new(), kind: length(), default: no_value() }
    }
}

fn length() -> String {
    "length".into()
}

fn no_value() -> toml::Value {
    toml::Value::String(String::new())
}

/// The external program of a level-2 plugin.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessDecl {
    /// The program and its arguments; a relative program is looked for in the plugin's folder.
    pub command: Vec<String>,
}

impl ParamDecl {
    /// The default as the text a feature value or a form field holds.
    pub fn default_text(&self) -> String {
        match &self.default {
            toml::Value::String(s) if s.is_empty() => match self.kind.as_str() {
                "bool" => "false".into(),
                "text" => String::new(),
                _ => "0".into(),
            },
            toml::Value::String(s) => s.clone(),
            toml::Value::Integer(i) => i.to_string(),
            toml::Value::Float(f) => format!("{f}"),
            toml::Value::Boolean(b) => b.to_string(),
            v => v.to_string(),
        }
    }

    pub fn shown(&self) -> &str {
        if self.label.is_empty() { &self.name } else { &self.label }
    }

    fn param_def(&self) -> ParamDef {
        ParamDef { name: self.name.clone(), kind: self.kind.clone(), default: self.default_text(), label: self.label.clone() }
    }
}

/// A version's numbers: "1.2.3-nightly.4" is (1, 2, 3). Missing parts are 0.
pub fn version_key(v: &str) -> (u64, u64, u64) {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
    let mut it = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !id.starts_with('-')
}

fn valid_version(v: &str) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let m: Manifest = toml::from_str(text).map_err(|e| format!("plugin.toml: {e}"))?;
        m.check()?;
        Ok(m)
    }

    pub fn read(dir: &Path) -> Result<Manifest, String> {
        let p = dir.join("plugin.toml");
        let text = std::fs::read_to_string(&p).map_err(|e| format!("can't open {}: {e}", p.display()))?;
        Manifest::parse(&text).map_err(|e| format!("{}: {e}", dir.display()))
    }

    /// Everything that can be checked without the scripts.
    pub fn check(&self) -> Result<(), String> {
        let i = &self.plugin;
        if !valid_id(&i.id) {
            return Err(format!("id {:?}: use lowercase letters, digits and dashes", i.id));
        }
        if i.name.trim().is_empty() {
            return Err("name is empty".into());
        }
        if !valid_version(&i.version) {
            return Err(format!("version {:?}: use major.minor.patch, e.g. 1.0.0", i.version));
        }
        if !i.min_rcad.is_empty() && !valid_version(&i.min_rcad) {
            return Err(format!("min_rcad {:?}: use major.minor.patch", i.min_rcad));
        }
        for p in &i.permissions {
            if !PERMISSIONS.iter().any(|(k, _)| k == p) {
                return Err(format!("unknown permission {p:?}; there are {}", PERMISSIONS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")));
            }
        }
        if self.process.is_some() && !i.permissions.iter().any(|p| p == "process") {
            return Err("a [process] plugin runs a program: add \"process\" to permissions".into());
        }
        if let Some(p) = &self.process {
            if p.command.is_empty() {
                return Err("[process] command is empty".into());
            }
        }
        if self.features.is_empty() && self.commands.is_empty() && self.exporters.is_empty() && self.process.is_none() {
            return Err("it provides nothing: add a [[feature]], [[command]], [[exporter]] or [process]".into());
        }
        let mut names = std::collections::HashSet::new();
        let check_params = |what: &str, ps: &[ParamDecl], text_ok: bool| -> Result<(), String> {
            let mut seen = std::collections::HashSet::new();
            for p in ps {
                if p.name.is_empty() || !p.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || p.name.starts_with(|c: char| c.is_ascii_digit()) {
                    return Err(format!("{what}: parameter {:?} must be a script variable name", p.name));
                }
                if !seen.insert(p.name.clone()) {
                    return Err(format!("{what}: parameter {} is there twice", p.name));
                }
                if !PARAM_KINDS.contains(&p.kind.as_str()) || (matches!(p.kind.as_str(), "text" | "image") && !text_ok) {
                    let kinds: Vec<&str> = PARAM_KINDS.iter().copied().filter(|k| text_ok || !matches!(*k, "text" | "image")).collect();
                    return Err(format!("{what}: parameter {} has kind {:?}; use {}", p.name, p.kind, kinds.join(", ")));
                }
            }
            Ok(())
        };
        for f in &self.features {
            if !names.insert(f.name.clone()) {
                return Err(format!("two things are called {:?}", f.name));
            }
            if !["", "points", "faces"].contains(&f.selection.as_str()) {
                return Err(format!("feature {}: selection must be \"\", \"points\" or \"faces\"", f.name));
            }
            check_params(&format!("feature {}", f.name), &f.params, false)?;
        }
        for c in &self.commands {
            if !names.insert(c.name.clone()) {
                return Err(format!("two things are called {:?}", c.name));
            }
            check_params(&format!("command {}", c.name), &c.inputs, true)?;
        }
        for x in &self.exporters {
            if !names.insert(x.name.clone()) {
                return Err(format!("two things are called {:?}", x.name));
            }
            if x.extension.is_empty() || !x.extension.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(format!("exporter {}: extension {:?} (letters and digits, no dot)", x.name, x.extension));
            }
            check_params(&format!("exporter {}", x.name), &x.inputs, true)?;
        }
        for n in &names {
            if n.trim().is_empty() {
                return Err("a feature, command or exporter has no name".into());
            }
        }
        Ok(())
    }

    /// True if this rCAD is new enough.
    pub fn fits_rcad(&self) -> bool {
        self.plugin.min_rcad.is_empty() || version_key(&self.plugin.min_rcad) <= version_key(env!("CARGO_PKG_VERSION"))
    }

    /// One line per thing it adds, for the trust dialog and `plugins`.
    pub fn provides(&self) -> Vec<String> {
        let mut v = vec![];
        for f in &self.features {
            v.push(format!("feature: {}", f.name));
        }
        for c in &self.commands {
            v.push(format!("command: {}", c.name));
        }
        for x in &self.exporters {
            v.push(format!("exporter: {} (.{})", x.name, x.extension));
        }
        if let Some(p) = &self.process {
            v.push(format!("program: {}", p.command.join(" ")));
        }
        v
    }
}

/// Read a plugin's script file with its includes in front, as one source.
fn assemble(dir: &Path, include: &[String], script: &str) -> Result<String, String> {
    let mut src = String::new();
    for f in include.iter().map(String::as_str).chain(std::iter::once(script)) {
        let p = safe_join(dir, f)?;
        let text = std::fs::read_to_string(&p).map_err(|e| format!("can't open {}: {e}", p.display()))?;
        if include.iter().any(|i| i == f) {
            src.push_str(&format!("// ---- {f}\n"));
        }
        src.push_str(&text);
        if !src.ends_with('\n') {
            src.push('\n');
        }
    }
    Ok(src)
}

/// `rel` inside `dir`, refusing absolute paths and `..`.
fn safe_join(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("{rel}: scripts must be inside the plugin's folder"));
    }
    Ok(dir.join(p))
}

// ---------------------------------------------------------------- installed plugins

/// An installed plugin.
#[derive(Clone, Debug)]
pub struct Plugin {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub enabled: bool,
    /// The user trusted every permission it asks for, for a copy from where this one came from.
    pub trusted: bool,
    /// Where it was installed from, if that is known.
    pub source: Option<String>,
    /// Not trusted because the user trusted a copy from there, and this one came from elsewhere.
    pub trusted_from: Option<String>,
}

impl Plugin {
    pub fn id(&self) -> &str {
        &self.manifest.plugin.id
    }

    /// Enabled and trusted, and this rCAD is new enough: its features and commands are offered.
    pub fn active(&self) -> bool {
        self.enabled && self.trusted && self.manifest.fits_rcad()
    }

    /// Why a plugin the user trusted before isn't now, when another source is the reason.
    pub fn moved(&self) -> Option<String> {
        let was = self.trusted_from.as_ref()?;
        Some(format!("{} was trusted from {was}; this copy came from {}", self.id(), self.source.as_deref().unwrap_or("elsewhere")))
    }

    pub fn has(&self, perm: &str) -> bool {
        self.manifest.plugin.permissions.iter().any(|p| p == perm)
    }

    /// A feature's definition as a document keeps it.
    pub fn custom_def(&self, f: &FeatureDecl) -> Result<CustomDef, String> {
        let body = assemble(&self.dir, &f.include, &f.script)?;
        let i = &self.manifest.plugin;
        let source = format!("// {} · plugin {} {} ({})\n{body}", f.name, i.id, i.version, if i.license.is_empty() { "no licence given" } else { &i.license });
        Ok(CustomDef {
            name: f.name.clone(),
            params: f.params.iter().map(ParamDecl::param_def).collect(),
            selection: f.selection.clone(),
            source,
            plugin: Some(PluginSource { id: i.id.clone(), version: i.version.clone() }),
        })
    }

    pub fn command_source(&self, c: &CommandDecl) -> Result<String, String> {
        assemble(&self.dir, &c.include, &c.script)
    }

    pub fn exporter_source(&self, x: &ExporterDecl) -> Result<String, String> {
        assemble(&self.dir, &x.include, &x.script)
    }

    /// Compile every script (syntax only), so a broken plugin says so when it is installed.
    pub fn check_scripts(&self) -> Result<(), String> {
        let e = rhai::Engine::new();
        let m = &self.manifest;
        let mut all: Vec<(String, String)> = vec![];
        for f in &m.features {
            all.push((f.name.clone(), self.custom_def(f)?.source));
        }
        for c in &m.commands {
            all.push((c.name.clone(), self.command_source(c)?));
        }
        for x in &m.exporters {
            all.push((x.name.clone(), self.exporter_source(x)?));
        }
        for (name, src) in all {
            e.compile(&src).map_err(|err| format!("{}: {name}: {err}", m.plugin.id))?;
        }
        Ok(())
    }

    pub fn summary(&self) -> Value {
        let i = &self.manifest.plugin;
        json!({
            "id": i.id, "name": i.name, "version": i.version, "author": i.author, "description": i.description,
            "license": i.license, "min_rcad": i.min_rcad, "permissions": i.permissions, "requires": i.requires,
            "enabled": self.enabled, "trusted": self.trusted, "source": self.source, "trusted_before_from": self.trusted_from, "fits_this_rcad": self.manifest.fits_rcad(),
            "folder": self.dir.display().to_string(),
            "features": self.manifest.features.iter().map(|f| json!({"name": f.name, "description": f.description, "selection": f.selection,
                "params": f.params.iter().map(|p| json!({"name": p.name, "label": p.label, "kind": p.kind, "default": p.default_text()})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "commands": self.manifest.commands.iter().map(|c| json!({"name": c.name, "description": c.description,
                "inputs": c.inputs.iter().map(|p| json!({"name": p.name, "label": p.label, "kind": p.kind, "default": p.default_text()})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "exporters": self.manifest.exporters.iter().map(|x| json!({"name": x.name, "extension": x.extension, "description": x.description})).collect::<Vec<_>>(),
            "process": self.manifest.process.as_ref().map(|p| json!(p.command)),
        })
    }
}

/// Where a plugin came from, as `plugins.json` keeps it and the trust question shows it. Another
/// version from the same place is the same source; a name or password in an address isn't kept.
fn source_name(what: &str, at: &str, sub: Option<&str>) -> String {
    let mut at = at.trim().trim_end_matches('/').to_string();
    if at.starts_with("http://") || at.starts_with("https://") {
        let (scheme, rest) = at.split_once("://").unwrap_or(("", ""));
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.rsplit('@').next().unwrap_or(host).to_lowercase();
        at = format!("{scheme}://{host}{}{path}", if path.is_empty() { "" } else { "/" });
    }
    let sub = sub.map(|s| s.trim_matches('/')).filter(|s| !s.is_empty()).map(|s| format!("#{s}")).unwrap_or_default();
    format!("{what} {at}{sub}")
}

fn local_name(p: &Path) -> String {
    std::fs::canonicalize(p).or_else(|_| std::path::absolute(p)).unwrap_or_else(|_| p.to_path_buf()).display().to_string()
}

/// Whether two plugin folders hold the same files.
fn same_files(a: &Path, b: &Path) -> bool {
    fn files(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            if e.file_name() == ".git" {
                continue;
            }
            let p = e.path();
            if e.file_type()?.is_dir() {
                files(root, &p, out)?;
            } else {
                out.insert(p.strip_prefix(root).unwrap_or(&p).to_path_buf(), std::fs::read(&p)?);
            }
        }
        Ok(())
    }
    let (mut x, mut y) = (BTreeMap::new(), BTreeMap::new());
    files(a, a, &mut x).is_ok() && files(b, b, &mut y).is_ok() && x == y
}

/// What `plugins.json` keeps per plugin.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Entry {
    #[serde(default = "yes")]
    enabled: bool,
    /// The permissions the user trusted it with (None: not trusted yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trusted: Option<Vec<String>>,
    /// Where the installed copy came from (`source_name`; None: installed before this was kept, or a
    /// folder copied in by hand). A copy from somewhere else is not trusted until the user says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    /// Where the copy the user trusted came from, once one from elsewhere replaced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trusted_from: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    plugins: BTreeMap<String, Entry>,
    /// Another index than `DEFAULT_INDEX`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<String>,
    /// What each process plugin offers (its `initialize` answer), by id, for the version asked.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    caps: BTreeMap<String, (String, crate::plugin_proc::Caps)>,
}

/// The plugins folder and its state file.
#[derive(Clone, Debug)]
pub struct Store {
    pub dir: PathBuf,
    state: PathBuf,
}

/// rCAD's settings folder (`~/.config/cad-rust-app`, or under XDG_CONFIG_HOME).
pub fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("cad-rust-app"))
}

impl Store {
    /// The user's plugins.
    pub fn user() -> Store {
        let base = config_dir().unwrap_or_else(|| std::env::temp_dir().join("cad-rust-app"));
        Store::at(&base)
    }

    /// Plugins under another settings folder (tests, `rcad plugin test`).
    pub fn at(config: &Path) -> Store {
        Store { dir: config.join("plugins"), state: config.join("plugins.json") }
    }

    fn load_state(&self) -> State {
        std::fs::read_to_string(&self.state).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save_state(&self, s: &State) -> Result<(), String> {
        if let Some(d) = self.state.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("can't create {}: {e}", d.display()))?;
        }
        let tmp = self.state.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(s).unwrap_or_default()).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.state).map_err(|e| format!("can't write {}: {e}", self.state.display()))
    }

    pub fn index_url(&self) -> String {
        self.load_state().index.unwrap_or_else(|| DEFAULT_INDEX.to_string())
    }

    pub fn set_index_url(&self, url: Option<String>) -> Result<(), String> {
        let mut s = self.load_state();
        s.index = url.filter(|u| !u.trim().is_empty() && u != DEFAULT_INDEX);
        self.save_state(&s)
    }

    /// Every installed plugin, and the folders that hold a broken one (with why).
    pub fn scan(&self) -> (Vec<Plugin>, Vec<(PathBuf, String)>) {
        let state = self.load_state();
        let mut ok = vec![];
        let mut bad = vec![];
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join("plugin.toml").is_file()).collect();
        dirs.sort();
        for dir in dirs {
            match Manifest::read(&dir) {
                Ok(m) => {
                    let e = state.plugins.get(&m.plugin.id).cloned().unwrap_or(Entry { enabled: true, ..Default::default() });
                    let trusted = e.trusted.as_ref().map(|t| m.plugin.permissions.iter().all(|p| t.contains(p))).unwrap_or(false);
                    ok.push(Plugin { dir, manifest: m, enabled: e.enabled, trusted, source: e.source, trusted_from: e.trusted_from.filter(|_| !trusted) });
                }
                Err(err) => bad.push((dir, err)),
            }
        }
        (ok, bad)
    }

    pub fn list(&self) -> Vec<Plugin> {
        self.scan().0
    }

    pub fn get(&self, id: &str) -> Option<Plugin> {
        self.list().into_iter().find(|p| p.id() == id)
    }

    fn get_or_err(&self, id: &str) -> Result<Plugin, String> {
        self.get(id).ok_or_else(|| {
            let ids: Vec<String> = self.list().iter().map(|p| p.id().to_string()).collect();
            if ids.is_empty() { format!("no plugin {id} is installed (none are)") } else { format!("no plugin {id} is installed; there are {}", ids.join(", ")) }
        })
    }

    fn edit(&self, id: &str, f: impl FnOnce(&mut Entry)) -> Result<(), String> {
        let mut s = self.load_state();
        let e = s.plugins.entry(id.to_string()).or_insert(Entry { enabled: true, ..Default::default() });
        f(e);
        self.save_state(&s)
    }

    pub fn set_enabled(&self, id: &str, on: bool) -> Result<(), String> {
        self.get_or_err(id)?;
        self.edit(id, |e| e.enabled = on)
    }

    /// Trust the plugin with the permissions it asks for now. A process plugin's program is started
    /// then (not before) to ask what it offers.
    pub fn trust(&self, id: &str) -> Result<(), String> {
        let p = self.get_or_err(id)?;
        let perms = p.manifest.plugin.permissions.clone();
        self.edit(id, |e| {
            e.trusted = Some(perms);
            e.trusted_from = None;
            e.enabled = true;
        })?;
        if p.manifest.process.is_some() {
            self.refresh_capabilities(&self.get_or_err(id)?)?;
        }
        Ok(())
    }

    /// What a process plugin offers, as asked when it was last trusted or installed (None: not asked
    /// for this version yet, or not a process plugin).
    pub fn capabilities(&self, p: &Plugin) -> Option<crate::plugin_proc::Caps> {
        p.manifest.process.as_ref()?;
        self.load_state().caps.get(p.id()).filter(|(v, _)| *v == p.manifest.plugin.version).map(|(_, c)| c.clone())
    }

    /// Start a trusted process plugin's program and keep what it offers.
    pub fn refresh_capabilities(&self, p: &Plugin) -> Result<crate::plugin_proc::Caps, String> {
        if !p.trusted {
            return Err(format!("{} isn't trusted, so its program isn't started", p.id()));
        }
        let caps = crate::plugin_proc::describe(p)?;
        let mut s = self.load_state();
        s.caps.insert(p.id().to_string(), (p.manifest.plugin.version.clone(), caps.clone()));
        self.save_state(&s)?;
        Ok(caps)
    }

    /// A process plugin's capabilities, asking its program if they aren't known yet.
    pub fn caps_or_ask(&self, p: &Plugin) -> Result<crate::plugin_proc::Caps, String> {
        match self.capabilities(p) {
            Some(c) => Ok(c),
            None => self.refresh_capabilities(p),
        }
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        // one whose plugin.toml can't be read any more goes by its folder's name
        let broken = || self.scan().1.into_iter().map(|b| b.0).find(|d| d.file_name().is_some_and(|n| n == id));
        let dir = match self.get_or_err(id) {
            Ok(p) => p.dir,
            Err(e) => broken().ok_or(e)?,
        };
        std::fs::remove_dir_all(&dir).map_err(|e| format!("can't remove {}: {e}", dir.display()))?;
        let mut s = self.load_state();
        s.plugins.remove(id);
        s.caps.remove(id);
        self.save_state(&s)
    }

    /// Active plugins' features, by name.
    pub fn feature(&self, name: &str) -> Option<(Plugin, FeatureDecl)> {
        self.list().into_iter().filter(Plugin::active).find_map(|p| p.manifest.features.iter().find(|f| f.name == name).cloned().map(|f| (p.clone(), f)))
    }

    /// Install a plugin from a folder holding its plugin.toml: it is copied in (replacing an older
    /// copy of the same id). A plugin from where the trusted one came from that asks for no more than
    /// it was trusted with stays trusted; `trust` trusts it now.
    pub fn install_dir(&self, src: &Path, trust: bool) -> Result<Plugin, String> {
        self.place(src, trust, source_name("the folder", &local_name(src), None))
    }

    /// Put the plugin in `src`, which came from `source`, in the plugins folder.
    fn place(&self, src: &Path, trust: bool, source: String) -> Result<Plugin, String> {
        let m = Manifest::read(src)?;
        let probe = Plugin { dir: src.to_path_buf(), manifest: m.clone(), enabled: true, trusted: false, source: None, trusted_from: None };
        probe.check_scripts()?;
        if !m.fits_rcad() {
            return Err(format!("{} {} needs rCAD {} or newer; this is {}", m.plugin.id, m.plugin.version, m.plugin.min_rcad, env!("CARGO_PKG_VERSION")));
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("can't create {}: {e}", self.dir.display()))?;
        let dest = self.dir.join(&m.plugin.id);
        let src_abs = std::fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
        if std::fs::canonicalize(&dest).ok().as_ref() != Some(&src_abs) {
            let tmp = self.dir.join(format!(".{}.installing", m.plugin.id));
            let _ = std::fs::remove_dir_all(&tmp);
            copy_tree(src, &tmp)?;
            // before the files are swapped, so that nothing from another source ever stands there trusted
            self.now_from(&m.plugin.id, source, &tmp, &dest)?;
            let _ = std::fs::remove_dir_all(&dest);
            std::fs::rename(&tmp, &dest).map_err(|e| format!("can't install into {}: {e}", dest.display()))?;
        }
        if trust {
            self.trust(&m.plugin.id)?;
        } else {
            self.edit(&m.plugin.id, |_| {})?;
            // a still-trusted process plugin (an update asking for nothing more): ask the new version
            let p = self.get_or_err(&m.plugin.id)?;
            if p.trusted && p.manifest.process.is_some() {
                self.refresh_capabilities(&p)?;
            }
        }
        self.get_or_err(&m.plugin.id)
    }

    /// The files in `new`, from `source`, are about to replace the plugin's in `old`: if the user trusted
    /// a copy from another source, that doesn't hold for these. One trusted before sources were kept
    /// goes on when it gets the very same files, and its source is known from then on.
    fn now_from(&self, id: &str, source: String, new: &Path, old: &Path) -> Result<(), String> {
        let mut s = self.load_state();
        let e = s.plugins.entry(id.to_string()).or_insert(Entry { enabled: true, ..Default::default() });
        let same = match &e.source {
            Some(was) => *was == source,
            None => e.trusted.is_some() && same_files(new, old),
        };
        if !same {
            if e.trusted.take().is_some() {
                e.trusted_from = Some(e.source.clone().unwrap_or_else(|| "a source rCAD didn't keep at the time".into()));
            }
            // what the other one's program offered
            s.caps.remove(id);
        }
        let e = s.plugins.entry(id.to_string()).or_default();
        e.trusted_from = e.trusted_from.take().filter(|was| *was != source);
        e.source = Some(source);
        self.save_state(&s)
    }

    /// Install from a ZIP archive's bytes: the folder at `sub` inside it (after the archive's own
    /// top folder, as GitHub's archives have), else the one folder holding a plugin.toml.
    fn install_zip(&self, bytes: &[u8], sub: Option<&str>, trust: bool, source: String) -> Result<Plugin, String> {
        let files = crate::grabcad::unzip(bytes)?;
        let tmp = temp_dir("zip")?;
        for (name, data) in &files {
            if name.ends_with('/') {
                continue;
            }
            let p = safe_join(&tmp, name).map_err(|_| format!("the archive has a file outside its folder: {name}"))?;
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, data).map_err(|e| e.to_string())?;
        }
        let root = find_plugin_root(&tmp, sub)?;
        let r = self.place(&root, trust, source);
        let _ = std::fs::remove_dir_all(&tmp);
        r
    }

    /// Install from a git repository (`git` on the PATH): its root, or the folder `sub` in it.
    pub fn install_git(&self, url: &str, sub: Option<&str>, trust: bool) -> Result<Plugin, String> {
        let tmp = temp_dir("git")?;
        let out = std::process::Command::new("git")
            .args(["clone", "--depth", "1", "--quiet", "--", url])
            .arg(&tmp)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| format!("can't run git (is it installed?): {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("git clone {url} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let _ = std::fs::remove_dir_all(tmp.join(".git"));
        let root = find_plugin_root(&tmp, sub).map(Ok).unwrap_or_else(|e| if sub.is_none() { find_plugin_root(&tmp, None) } else { Err(e) });
        let r = root.and_then(|root| self.place(&root, trust, source_name("the git repository", url.trim_end_matches('/').trim_end_matches(".git"), sub)));
        let _ = std::fs::remove_dir_all(&tmp);
        r
    }

    /// Install by id from the plugin index.
    pub fn install_from_index(&self, id: &str, trust: bool) -> Result<Plugin, String> {
        let url = self.index_url();
        let index = fetch_index(&url)?;
        let e = index
            .plugins
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("{id} isn't in the plugin index {url}; it has {}", index.plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", ")))?;
        let source = source_name("the plugin index", &url, None);
        let local_index = !url.starts_with("http://") && !url.starts_with("https://");
        let archive = e.archive.clone().or(index.archive.clone());
        let bytes = match archive.as_deref() {
            Some(a) if a.starts_with("http") => download(a)?,
            Some(a) if !local_index || a.starts_with("file://") => {
                let local = a.strip_prefix("file://").unwrap_or(a);
                std::fs::read(local).map_err(|err| format!("can't open {local}: {err}"))?
            }
            None if !local_index => return Err("the index gives no archive to download".into()),
            _ => {
                // a folder next to a local index (tests, a checkout of the repository)
                let base = Path::new(url.strip_prefix("file://").unwrap_or(&url)).parent().unwrap_or(Path::new(".")).to_path_buf();
                return self.place(&base.join(&e.path), trust, source);
            }
        };
        self.install_zip(&bytes, Some(&e.path), trust, source)
    }

    /// Install from what the user typed: a folder, a .zip file or URL, a git URL, or an id in the index.
    pub fn install(&self, source: &str, trust: bool) -> Result<Plugin, String> {
        let s = source.trim();
        let (s, sub) = match s.split_once('#') {
            Some((a, b)) if !b.is_empty() => (a, Some(b)),
            _ => (s, None),
        };
        let p = Path::new(s);
        if p.is_dir() {
            return self.install_dir(&if let Some(sub) = sub { safe_join(p, sub)? } else { p.to_path_buf() }, trust);
        }
        if s.to_lowercase().ends_with(".zip") {
            let web = s.starts_with("http://") || s.starts_with("https://");
            let bytes = if web { download(s)? } else { std::fs::read(p).map_err(|e| format!("can't open {s}: {e}"))? };
            return self.install_zip(&bytes, sub, trust, source_name("the ZIP", &if web { s.to_string() } else { local_name(p) }, sub));
        }
        if s.starts_with("https://") || s.starts_with("http://") || s.starts_with("git@") || s.starts_with("ssh://") || s.ends_with(".git") {
            return self.install_git(s, sub, trust);
        }
        if valid_id(s) {
            return self.install_from_index(s, trust);
        }
        Err(format!("{s}: give a folder, a .zip (file or URL), a git URL (repo#folder for one folder of it) or a plugin id from the index"))
    }
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("can't create {}: {e}", dst.display()))?;
    for e in std::fs::read_dir(src).map_err(|e| format!("can't read {}: {e}", src.display()))?.flatten() {
        let name = e.file_name();
        if name == ".git" {
            continue;
        }
        let (s, d) = (e.path(), dst.join(&name));
        let ty = e.file_type().map_err(|e| e.to_string())?;
        if ty.is_dir() {
            copy_tree(&s, &d)?;
        } else if ty.is_file() {
            std::fs::copy(&s, &d).map_err(|e| format!("can't copy {}: {e}", s.display()))?;
        }
    }
    Ok(())
}

fn temp_dir(what: &str) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("rcad-plugin-{what}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).map_err(|e| format!("can't create {}: {e}", d.display()))?;
    Ok(d)
}

/// The folder of an unpacked archive or clone that holds the plugin.
fn find_plugin_root(dir: &Path, sub: Option<&str>) -> Result<PathBuf, String> {
    let sub = sub.map(|s| s.trim_matches('/')).filter(|s| !s.is_empty());
    let mut cands = vec![dir.to_path_buf()];
    // GitHub archives put everything in one top folder (rcad-plugins-main/)
    let tops: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    if tops.len() == 1 {
        cands.push(tops[0].clone());
    }
    for c in &cands {
        let p = match sub {
            Some(s) => safe_join(c, s)?,
            None => c.clone(),
        };
        if p.join("plugin.toml").is_file() {
            return Ok(p);
        }
    }
    if sub.is_none() {
        // one plugin somewhere one or two levels down
        let mut found = vec![];
        for c in &cands {
            for e in std::fs::read_dir(c).into_iter().flatten().flatten() {
                if e.path().join("plugin.toml").is_file() {
                    found.push(e.path());
                }
            }
        }
        found.dedup();
        if found.len() == 1 {
            return Ok(found.remove(0));
        }
        if found.len() > 1 {
            return Err(format!(
                "it holds several plugins ({}); name one with #folder",
                found.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    Err(match sub {
        Some(s) => format!("there is no plugin.toml in {s}"),
        None => "there is no plugin.toml in it".into(),
    })
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let r = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .get(url)
        .set("User-Agent", "rcad-plugins")
        .call()
        .map_err(|e| format!("can't download {url}: {e}"))?;
    let mut b = vec![];
    std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), 64 << 20), &mut b).map_err(|e| format!("can't download {url}: {e}"))?;
    Ok(b)
}

// ---------------------------------------------------------------- the index

/// `index.json` of a plugin repository.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub format: String,
    /// A ZIP of the whole repository; each plugin is the folder `path` inside it.
    #[serde(default)]
    pub archive: Option<String>,
    #[serde(default)]
    pub plugins: Vec<IndexEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IndexEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub min_rcad: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    /// Its folder in the archive (or next to a local index).
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
}

/// Read an index from a URL, a file:// URL or a path.
pub fn fetch_index(url: &str) -> Result<Index, String> {
    let text = if url.starts_with("http://") || url.starts_with("https://") {
        String::from_utf8(download(url)?).map_err(|_| format!("{url} isn't text"))?
    } else {
        let p = url.strip_prefix("file://").unwrap_or(url);
        std::fs::read_to_string(p).map_err(|e| format!("can't open {p}: {e}"))?
    };
    serde_json::from_str(&text).map_err(|e| format!("{url}: {e}"))
}

/// The index entry for each installed plugin that has a newer version there.
pub fn newer_in_index(installed: &[Plugin], index: &Index) -> Vec<(String, String, String)> {
    installed
        .iter()
        .filter_map(|p| {
            let e = index.plugins.iter().find(|e| e.id == p.id())?;
            (version_key(&e.version) > version_key(&p.manifest.plugin.version)).then(|| (p.id().to_string(), p.manifest.plugin.version.clone(), e.version.clone()))
        })
        .collect()
}

// ---------------------------------------------------------------- documents

/// Make sure the document has the plugin feature `name`, copying it in from the installed plugin
/// if it hasn't. Returns the definition's index, or None if neither has it.
pub fn embed(store: &Store, doc: &mut crate::doc::Document, name: &str) -> Result<Option<usize>, String> {
    if let Some(i) = doc.custom_features.iter().position(|d| d.name == name) {
        return Ok(Some(i));
    }
    let Some((p, f)) = store.feature(name) else { return Ok(None) };
    doc.custom_features.push(p.custom_def(&f)?);
    Ok(Some(doc.custom_features.len() - 1))
}

/// A document's copy of a plugin feature that differs from the installed plugin's.
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub feature: String,
    pub plugin: String,
    pub document_version: String,
    pub installed_version: String,
}

/// The plugin features of a document whose installed (active) plugin has another copy, not older
/// than the document's.
pub fn updates(store: &Store, doc: &crate::doc::Document) -> Vec<Update> {
    let plugins = store.list();
    let mut out = vec![];
    for d in &doc.custom_features {
        let Some(src) = &d.plugin else { continue };
        let Some(p) = plugins.iter().find(|p| p.id() == src.id && p.active()) else { continue };
        let Some(f) = p.manifest.features.iter().find(|f| f.name == d.name) else { continue };
        if version_key(&p.manifest.plugin.version) < version_key(&src.version) {
            continue;
        }
        let Ok(new) = p.custom_def(f) else { continue };
        if new != *d {
            out.push(Update { feature: d.name.clone(), plugin: src.id.clone(), document_version: src.version.clone(), installed_version: p.manifest.plugin.version.clone() });
        }
    }
    out
}

/// Replace the document's copy of plugin feature `name` with the installed plugin's. Feature
/// values the new version no longer has stay in the features (unused); new parameters take their
/// defaults.
pub fn apply_update(store: &Store, doc: &mut crate::doc::Document, name: &str) -> Result<Update, String> {
    let u = updates(store, doc).into_iter().find(|u| u.feature == name).ok_or_else(|| format!("{name} is up to date (or not from an installed plugin)"))?;
    let (p, f) = store.feature(name).ok_or("the plugin is gone")?;
    let def = p.custom_def(&f)?;
    let sel = def.selection.clone();
    if let Some(d) = doc.custom_features.iter_mut().find(|d| d.name == name) {
        *d = def;
    }
    for feat in &mut doc.features {
        if let crate::doc::Op::Custom { name: n, select, .. } = &mut feat.op {
            if n == name {
                *select = sel.clone();
            }
        }
    }
    Ok(u)
}

// ---------------------------------------------------------------- running commands and exporters

/// Values for a command's or exporter's inputs: the defaults, overridden by `given`.
pub fn input_values(decls: &[ParamDecl], given: &serde_json::Map<String, Value>) -> Result<rhai::Map, String> {
    for k in given.keys() {
        if !decls.iter().any(|d| d.name == *k) {
            return Err(format!(
                "no input {k}; it takes {}",
                if decls.is_empty() { "none".to_string() } else { decls.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ") }
            ));
        }
    }
    let mut m = rhai::Map::new();
    for d in decls {
        let v = given.get(&d.name).cloned().unwrap_or_else(|| match &d.default {
            toml::Value::Integer(i) => json!(i),
            toml::Value::Float(f) => json!(f),
            toml::Value::Boolean(b) => json!(b),
            _ => json!(d.default_text()),
        });
        let dy = match d.kind.as_str() {
            "text" => rhai::Dynamic::from(v.as_str().map(String::from).unwrap_or_else(|| v.to_string())),
            "image" => {
                // a picture the user chose: the script may hand it to the agent without the files permission
                let path = v.as_str().unwrap_or("").trim().to_string();
                if !path.is_empty() {
                    let full = std::fs::canonicalize(&path).map_err(|_| format!("{}: there is no picture {path}", d.name))?;
                    IMAGES.with(|im| im.borrow_mut().push(full.clone()));
                    rhai::Dynamic::from(full.display().to_string())
                } else {
                    rhai::Dynamic::from(String::new())
                }
            }
            "bool" => rhai::Dynamic::from_bool(match &v {
                Value::Bool(b) => *b,
                Value::String(s) => matches!(s.trim(), "true" | "1" | "yes"),
                Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
                _ => false,
            }),
            k => {
                let x = match &v {
                    Value::Number(n) => n.as_f64().unwrap_or(0.0),
                    Value::String(s) => {
                        let vars = crate::expr::Vars::default();
                        let kind = if k == "angle" {
                            crate::expr::Kind::Angle
                        } else if k == "length" {
                            crate::expr::Kind::Length
                        } else {
                            crate::expr::Kind::Count
                        };
                        crate::expr::eval(s, kind, &crate::expr::Env { vars: &vars, units: crate::expr::Units::Mm }).map_err(|e| format!("{}: {e}", d.name))?
                    }
                    _ => return Err(format!("{}: give a number", d.name)),
                };
                if k == "count" { rhai::Dynamic::from_int(x.round() as i64) } else { rhai::Dynamic::from_float(x) }
            }
        };
        m.insert(d.name.as_str().into(), dy);
    }
    Ok(m)
}

/// What a command or exporter may reach.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grants {
    pub files: bool,
    pub network: bool,
    pub agent: bool,
}

impl Grants {
    pub fn of(p: &Plugin) -> Grants {
        Grants { files: p.has("files"), network: p.has("network"), agent: p.has("agent") }
    }
}

thread_local! {
    /// The grants of the plugin script running on this thread (None: not a plugin, e.g. `rcad script`).
    static GRANTS: std::cell::Cell<Option<Grants>> = const { std::cell::Cell::new(None) };
    /// Pictures the user gave the running command's image inputs.
    static IMAGES: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(vec![]) };
    /// The running plugin and command, for the agent's context.
    static RUNNING: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// The running plugin's grants, if a plugin script is running.
pub fn grants() -> Option<Grants> {
    GRANTS.with(|g| g.get())
}

/// Tools that read or write files whatever their arguments.
const FILE_TOOLS: &[&str] =
    &["open_document", "save_document", "import_file", "scan_photos", "send_to_slicer", "import_tool_library", "import_cutlog", "simulate_gcode", "compare_gcode", "verify_gcode"];
/// Arguments that name files.
const FILE_ARGS: &[&str] = &["path", "dir", "folder", "csv", "remote", "out", "file", "files", "photos", "output"];
/// Arguments of one tool that read or write files under another name (the user's machines, templates
/// and libraries are files too).
const TOOL_FILE_ARGS: &[(&str, &[&str])] = &[
    ("add_decal", &["image"]),
    ("assembly_animation", &["frames"]),
    ("simulate_pcb", &["frames"]),
    ("cam_soft_jaws", &["export_step"]),
    ("cam_template", &["save", "delete"]),
    ("create_cam", &["save_machine"]),
    ("edit_cam", &["save_machine"]),
    ("pcb_library", &["import"]),
    ("pcb_sim_setup", &["mcus"]),
];
/// `cam_machine` changes the machine files with nearly every argument; without `files` it only looks.
const MACHINE_READ_ARGS: &[&str] = &["list", "name", "cam"];
/// Tools that ask a service on the network, as the user.
const NETWORK_TOOLS: &[&str] = &["digikey_search", "pcb_digikey", "lcsc_list"];

/// Whether the running plugin (if any) may call this tool with these arguments.
pub fn check_tool(tool: &str, args: &Value) -> Result<(), String> {
    let Some(g) = grants() else { return Ok(()) };
    if tool.starts_with("plugin") {
        return Err(format!("{tool}: plugins can't manage plugins"));
    }
    let own = TOOL_FILE_ARGS.iter().find(|t| t.0 == tool).map(|t| t.1).unwrap_or(&[]);
    let given = |f: &dyn Fn(&str) -> bool| args.as_object().map(|o| o.keys().any(|k| f(k))).unwrap_or(false);
    let machine = tool == "cam_machine" && given(&|k| !MACHINE_READ_ARGS.contains(&k));
    if !g.files && (FILE_TOOLS.contains(&tool) || machine || given(&|k| FILE_ARGS.contains(&k) || own.contains(&k))) {
        return Err(format!("{tool}: this plugin has no `files` permission, so it can't read or write files"));
    }
    if !g.network && NETWORK_TOOLS.contains(&tool) && args.get("csv").is_none() {
        return Err(format!("{tool}: this plugin has no `network` permission, so it can't go on the network"));
    }
    Ok(())
}

/// The engine commands and exporters run in: the shape API, the document API, files and network
/// as granted.
fn command_engine(log: std::rc::Rc<std::cell::RefCell<Vec<String>>>, g: Grants) -> rhai::Engine {
    let mut e = crate::script::engine_with(log, false);
    crate::script_doc::register(&mut e);
    if g.files {
        crate::script_api::register_io(&mut e);
    }
    if g.network {
        register_network(&mut e);
    }
    if g.agent {
        register_agent(&mut e);
    }
    e.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    e.set_max_operations(0);
    // a loop that never ends would hang the MCP server (or the editor's worker) for good. Only the
    // script's own time counts: a tool, a download or the agent between two looks is one long gap
    let limit = crate::plugin_proc::timeout();
    let state = std::cell::Cell::new((std::time::Instant::now(), std::time::Duration::ZERO));
    e.on_progress(move |n| {
        if n % 1000 != 0 {
            return None;
        }
        let (last, own) = state.get();
        let now = std::time::Instant::now();
        let own = own + (now - last).min(std::time::Duration::from_millis(50));
        state.set((now, own));
        (own > limit).then(|| format!("the script ran for {} s without finishing", limit.as_secs()).into())
    });
    e
}

/// `http_get(url)` and `http_post(url, body)`: text in, text out.
pub fn register_network(e: &mut rhai::Engine) {
    type Res<T> = Result<T, Box<rhai::EvalAltResult>>;
    e.register_fn("http_get", |url: &str| -> Res<String> {
        let r = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .get(url)
            .set("User-Agent", "rcad-plugin")
            .call()
            .map_err(|e| format!("http_get {url}: {e}"))?;
        r.into_string().map_err(|e| format!("http_get {url}: {e}").into())
    });
    e.register_fn("http_post", |url: &str, body: &str| -> Res<String> {
        let r = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .post(url)
            .set("User-Agent", "rcad-plugin")
            .set("Content-Type", if body.trim_start().starts_with(['{', '[']) { "application/json" } else { "text/plain" })
            .send_string(body)
            .map_err(|e| format!("http_post {url}: {e}"))?;
        r.into_string().map_err(|e| format!("http_post {url}: {e}").into())
    });
}

/// Run a command's script on a document session. Returns its result value (JSON) and printed lines.
pub fn run_command(
    p: &Plugin,
    c: &CommandDecl,
    session: crate::agent::Session,
    inputs: &serde_json::Map<String, Value>,
) -> (crate::agent::Session, Result<(Value, Vec<String>), String>) {
    if let Err(e) = check_requires(p) {
        return (session, Err(e));
    }
    let src = match p.command_source(c) {
        Ok(s) => s,
        Err(e) => return (session, Err(e)),
    };
    let vals = match input_values(&c.inputs, inputs) {
        Ok(v) => v,
        Err(e) => return (session, Err(e)),
    };
    run_with_doc(&src, Grants::of(p), session, vals, &format!("{}: {}", p.id(), c.name), None)
}

/// Run an exporter on a document session: the text it returns.
pub fn run_exporter(
    p: &Plugin,
    x: &ExporterDecl,
    session: crate::agent::Session,
    inputs: &serde_json::Map<String, Value>,
) -> (crate::agent::Session, Result<(String, Vec<String>), String>) {
    let src = match p.exporter_source(x) {
        Ok(s) => s,
        Err(e) => return (session, Err(e)),
    };
    let vals = match input_values(&x.inputs, inputs) {
        Ok(v) => v,
        Err(e) => return (session, Err(e)),
    };
    let (s, r) = run_with_doc(&src, Grants::of(p), session, vals, &format!("{}: {}", p.id(), x.name), Some(x.extension.as_str()));
    let r = r.and_then(|(v, log)| match v {
        Value::String(t) => Ok((t, log)),
        Value::Null => Err("the exporter returned nothing: return the file's text".to_string()),
        other => Ok((serde_json::to_string_pretty(&other).unwrap_or_default(), log)),
    });
    (s, r)
}

fn run_with_doc(
    src: &str,
    g: Grants,
    session: crate::agent::Session,
    inputs: rhai::Map,
    what: &str,
    ext: Option<&str>,
) -> (crate::agent::Session, Result<(Value, Vec<String>), String>) {
    RUNNING.with(|r| *r.borrow_mut() = what.to_string());
    let log = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let e = command_engine(log.clone(), g);
    let doc = crate::script_doc::Doc::from_session(session);
    let mut scope = rhai::Scope::new();
    scope.push("doc", doc.clone());
    scope.push("inputs", inputs.clone());
    for (k, v) in inputs {
        scope.push(k.to_string(), v);
    }
    if let Some(x) = ext {
        scope.push("extension", x.to_string());
    }
    let prev = GRANTS.with(|c| c.replace(Some(g)));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.eval_with_scope::<rhai::Dynamic>(&mut scope, src).map(|v| crate::script_api::to_json(&v))));
    GRANTS.with(|c| c.set(prev));
    IMAGES.with(|im| im.borrow_mut().clear());
    drop(scope);
    let session = doc.into_session();
    let r = match r {
        Ok(Ok(v)) => Ok((v, log.borrow().clone())),
        Ok(Err(err)) => Err(match err.unwrap_inner() {
            // stopped by the time limit, which says why
            rhai::EvalAltResult::ErrorTerminated(why, _) => format!("{what}: {why}"),
            _ => format!("{what}: {err}"),
        }),
        Err(_) => Err(format!("{what}: crashed (an internal error)")),
    };
    (session, r)
}

/// The plugins this one's commands need must be installed and active.
pub fn check_requires(p: &Plugin) -> Result<(), String> {
    let installed = Store::user().list();
    let missing: Vec<&String> = p.manifest.plugin.requires.iter().filter(|id| !installed.iter().any(|q| q.id() == id.as_str() && q.active())).collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} needs the plugin{} {} (install and trust it: rcad plugin install {})",
        p.id(),
        if missing.len() == 1 { "" } else { "s" },
        missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
        missing[0]
    ))
}

/// `doc.agent(prompt)` and `doc.agent(prompt, #{images: [...], effort: "high"})`: ask Claude (the
/// in-app chat's worker, `rcad chat`, with the user's sign-in) to work on the document with rCAD's
/// tools. Its changes come back into `doc`; it returns Claude's reply. Pictures must be ones the
/// user gave an image input (or the plugin has `files`).
pub fn register_agent(e: &mut rhai::Engine) {
    type Res<T> = Result<T, Box<rhai::EvalAltResult>>;
    fn ask(doc: &mut crate::script_doc::Doc, prompt: &str, opts: rhai::Map) -> Res<String> {
        let mut images = vec![];
        if let Some(list) = opts.get("images") {
            let list = list.clone().into_array().map_err(|_| "agent: images is a list of pictures")?;
            for x in list {
                let p = x.into_string().map_err(|_| "agent: images are file names")?;
                if p.is_empty() {
                    continue;
                }
                let full = std::fs::canonicalize(&p).map_err(|_| format!("agent: there is no picture {p}"))?;
                let given = IMAGES.with(|im| im.borrow().contains(&full));
                if !given && !grants().map(|g| g.files).unwrap_or(true) {
                    return Err(format!("agent: {p} isn't a picture the user gave this command (an image input)").into());
                }
                images.push(full);
            }
        }
        let effort = opts.get("effort").map(|v| v.to_string());
        let what = RUNNING.with(|r| r.borrow().clone());
        let dir = temp_dir("agent").map_err(|e| -> Box<rhai::EvalAltResult> { e.into() })?;
        let (json, studio) = doc.with_session(|s| s.workspace_json());
        let docp = dir.join("document.json");
        std::fs::write(&docp, &json).map_err(|e| format!("agent: {e}"))?;
        std::fs::write(dir.join("prompt.txt"), prompt).map_err(|e| format!("agent: {e}"))?;
        let ctx = format!(
            "This request comes from the rCAD plugin command \"{what}\": the user filled in its form and isn't reading this chat. Do the whole job with the tools without asking questions; describe and render to check your work. When you finish, the document goes back into the user's editor. End with one or two sentences saying what you made."
        );
        std::fs::write(dir.join("context.txt"), ctx).map_err(|e| format!("agent: {e}"))?;
        let exe = std::env::current_exe().map_err(|e| format!("agent: {e}"))?;
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("chat")
            .arg("--doc")
            .arg(&docp)
            .args(["--studio", &studio.to_string()])
            .arg("--prompt-file")
            .arg(dir.join("prompt.txt"))
            .arg("--context-file")
            .arg(dir.join("context.txt"));
        for im in &images {
            cmd.arg("--image").arg(im);
        }
        if let Some(e) = &effort {
            cmd.args(["--effort", e]);
        }
        let out = cmd.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::inherit()).output().map_err(|e| format!("agent: can't start rcad chat: {e}"))?;
        let mut reply = String::new();
        let mut error = None;
        let mut saved = false;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            match v["type"].as_str() {
                Some("text") => reply.push_str(v["text"].as_str().unwrap_or("")),
                Some("rewind") => reply.clear(),
                Some("saved") => saved = true,
                Some("done") => error = v["error"].as_str().map(String::from),
                _ => {}
            }
        }
        if !out.status.success() && error.is_none() {
            error = Some(format!("rcad chat exited with {}", out.status));
        }
        if saved {
            let text = std::fs::read_to_string(&docp).map_err(|e| format!("agent: {e}"))?;
            let ws = crate::workspace::Workspace::from_json(&text).map_err(|e| format!("agent: {e}"))?;
            doc.with_session(|s| s.load_workspace(ws, studio)).map_err(|e| format!("agent: {e}"))?;
        }
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(e) = error {
            return Err(format!("agent: {e}").into());
        }
        Ok(reply.trim().to_string())
    }
    e.register_fn("agent", |d: &mut crate::script_doc::Doc, prompt: &str| ask(d, prompt, rhai::Map::new()));
    e.register_fn("agent", |d: &mut crate::script_doc::Doc, prompt: &str, opts: rhai::Map| ask(d, prompt, opts));
}

// ---------------------------------------------------------------- scaffolding

/// Write a new plugin's folder: a plugin.toml with one feature, one command and one exporter,
/// their scripts and a test, ready for `rcad plugin test`.
pub fn scaffold(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let id: String =
        name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>().split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    if !valid_id(&id) {
        return Err(format!("{name:?}: give a name with letters or digits"));
    }
    let root = dir.join(&id);
    if root.exists() {
        return Err(format!("{} already exists", root.display()));
    }
    std::fs::create_dir_all(root.join("tests")).map_err(|e| format!("can't create {}: {e}", root.display()))?;
    let files: [(&str, String); 6] = [
        ("plugin.toml", TEMPLATE_TOML.replace("{id}", &id).replace("{name}", name).replace("{rcad}", env!("CARGO_PKG_VERSION"))),
        ("feature.rhai", TEMPLATE_FEATURE.into()),
        ("command.rhai", TEMPLATE_COMMAND.into()),
        ("export.rhai", TEMPLATE_EXPORT.into()),
        ("tests/feature.rhai", TEMPLATE_TEST.replace("PLUGIN_NAME", name)),
        ("README.md", format!("# {name}\n\nAn rCAD plugin. Try it with `rcad plugin test .`, install it with `rcad plugin install . --trust`.\n")),
    ];
    for (f, text) in files {
        std::fs::write(root.join(f), text).map_err(|e| format!("can't write {f}: {e}"))?;
    }
    Ok(root)
}

const TEMPLATE_TOML: &str = r#"[plugin]
id = "{id}"
name = "{name}"
version = "0.1.0"
author = ""
description = "What it does, in one line."
license = "MIT"
min_rcad = "{rcad}"
# files, network: only commands and exporters use them; features never get them
permissions = []

[[feature]]
name = "{name} block"
script = "feature.rhai"
description = "A rounded block."
[[feature.param]]
name = "width"
label = "Width"
kind = "length"
default = 40
[[feature.param]]
name = "height"
label = "Height"
kind = "length"
default = 10
[[feature.param]]
name = "round"
label = "Round the edges"
kind = "bool"
default = true

[[command]]
name = "{name}: plate with holes"
script = "command.rhai"
description = "Adds a plate with a hole in each corner as editable sketch and extrude features."
toolbar = true
[[command.input]]
name = "size"
label = "Size"
kind = "length"
default = 60

[[exporter]]
name = "{name}: part list"
script = "export.rhai"
extension = "txt"
description = "The parts and their volumes, one per line."
"#;

const TEMPLATE_FEATURE: &str = r#"// A feature script: its parameters are variables (lengths in mm, angles in degrees, counts as
// integers, bools); `points` and `normals` hold what the user picked. Return a shape or an array.
let b = cube_centered(width, width, height).move(0, 0, height / 2);
if round { b = b.fillet(min(2.0, height / 4)); }
b
"#;

const TEMPLATE_COMMAND: &str = r#"// A command: `doc` is the open document. Its functions add the same editable features as
// the MCP tools (doc.sketch, doc.extrude, doc.fillet, doc.tool(name, args) for any tool).
// The form's values are variables (`size`).
let sk = doc.sketch("top", "Plate");
sk.rect([0, 0], size, size);
for x in [-1, 1] { for y in [-1, 1] { sk.circle([x * size * 0.35, y * size * 0.35], 5); } }
doc.extrude(sk, 4, #{op: "new"});
"plate added"
"#;

const TEMPLATE_EXPORT: &str = r#"// An exporter returns the file's text; rCAD writes it where the user chose.
let out = "";
for p in doc.parts() { out += `${p.name}\t${p.volume} mm³\n`; }
out
"#;

const TEMPLATE_TEST: &str = r#"// `rcad plugin test` runs every tests/*.rhai with the plugin installed; throw to fail.
let d = new_document();
d.feature("custom", #{name: "PLUGIN_NAME block", values: #{width: 30}});
let p = d.parts();
if p.len() != 1 { throw `expected one part, got ${p.len()}`; }
let bb = p[0].bbox_mm;
let width = bb[1][0] - bb[0][0];
if (width - 30.0).abs() > 1e-6 { throw `width ${width}`; }
"#;

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rcad-plugin-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A ZIP of stored (uncompressed) files.
    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![];
        let mut central = vec![];
        for (name, data) in files {
            let crc = crc32fast::hash(data);
            let off = out.len() as u32;
            let head = |sig: u32, central: bool| {
                let mut h = vec![];
                h.extend(sig.to_le_bytes());
                if central {
                    h.extend(20u16.to_le_bytes());
                }
                h.extend([20u16, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
                h.extend(crc.to_le_bytes());
                h.extend((data.len() as u32).to_le_bytes());
                h.extend((data.len() as u32).to_le_bytes());
                h.extend((name.len() as u16).to_le_bytes());
                h.extend(0u16.to_le_bytes());
                if central {
                    h.extend([0u16, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
                    h.extend(0u32.to_le_bytes());
                    h.extend(off.to_le_bytes());
                }
                h.extend(name.as_bytes());
                h
            };
            out.extend(head(0x04034b50, false));
            out.extend(*data);
            central.extend(head(0x02014b50, true));
        }
        let (cd_off, cd_len) = (out.len() as u32, central.len() as u32);
        out.extend(central);
        out.extend(0x06054b50u32.to_le_bytes());
        out.extend([0u16, 0, files.len() as u16, files.len() as u16].iter().flat_map(|v| v.to_le_bytes()));
        out.extend(cd_len.to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    fn write_plugin(dir: &Path, toml: &str, files: &[(&str, &str)]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("plugin.toml"), toml).unwrap();
        for (f, t) in files {
            std::fs::write(dir.join(f), t).unwrap();
        }
    }

    const BOX: &str = r#"
[plugin]
id = "boxes"
name = "Boxes"
version = "1.2.0"
license = "MIT"
min_rcad = "0.1.0"

[[feature]]
name = "Box"
script = "box.rhai"
include = ["lib.rhai"]
[[feature.param]]
name = "size"
label = "Size"
default = 10
[[feature.param]]
name = "hollow"
kind = "bool"
default = false
"#;

    #[test]
    fn manifests_parse_and_bad_ones_say_why() {
        let m = Manifest::parse(BOX).unwrap();
        assert_eq!(m.plugin.id, "boxes");
        assert_eq!(m.features[0].params[0].default_text(), "10");
        assert_eq!(m.features[0].params[0].kind, "length");
        assert_eq!(m.features[0].params[1].default_text(), "false");
        assert!(m.fits_rcad());
        let bad = |from: &str, to: &str| Manifest::parse(&BOX.replace(from, to)).unwrap_err();
        assert!(bad("id = \"boxes\"", "id = \"Boxes!\"").contains("lowercase"));
        assert!(bad("version = \"1.2.0\"", "version = \"1.2\"").contains("major.minor.patch"));
        assert!(bad("license = \"MIT\"", "license = \"MIT\"\npermissions = [\"root\"]").contains("unknown permission"));
        assert!(bad("kind = \"bool\"", "kind = \"colour\"").contains("kind"));
        assert!(bad("kind = \"bool\"", "kind = \"text\"").contains("kind"), "text is for command forms only");
        assert!(bad("label = \"Size\"", "lable = \"Size\"").contains("lable"), "typos are errors");
        assert!(bad("[[feature]]", "[[feature]]\nselection = \"edges\"").contains("selection"));
        assert!(Manifest::parse("[plugin]\nid = \"x\"\nname = \"X\"\nversion = \"1.0.0\"\n").unwrap_err().contains("provides nothing"));
        assert!(Manifest::parse("[plugin]\nid = \"x\"\nname = \"X\"\nversion = \"1.0.0\"\n[process]\ncommand = [\"x\"]\n").unwrap_err().contains("process"));
        // a newer rCAD needed
        let m = Manifest::parse(&BOX.replace("min_rcad = \"0.1.0\"", "min_rcad = \"99.0.0\"")).unwrap();
        assert!(!m.fits_rcad());
        assert!(version_key("0.19.0-nightly.20261216+abc") == (0, 19, 0));
        assert!(version_key("1.10.0") > version_key("1.9.3"));
    }

    #[test]
    fn install_trust_enable_remove() {
        let base = tmp("store");
        let src = base.join("src/boxes");
        write_plugin(
            &src,
            BOX,
            &[
                ("box.rhai", "cube_centered(size, size, size) - if hollow { cube_centered(size / 2, size / 2, size) } else { cube(0.1, 0.1, 0.1).move(1000, 0, 0) }"),
                ("lib.rhai", "fn half(x) { x / 2 }"),
            ],
        );
        let store = Store::at(&base.join("config"));
        let p = store.install(src.to_str().unwrap(), false).unwrap();
        assert!(!p.trusted && p.enabled && !p.active(), "not trusted until the user says so");
        assert!(store.feature("Box").is_none());
        store.trust("boxes").unwrap();
        assert!(store.feature("Box").is_some());
        store.set_enabled("boxes", false).unwrap();
        assert!(store.feature("Box").is_none());
        store.set_enabled("boxes", true).unwrap();
        // an update that asks for more permissions needs trusting again
        let more = BOX.replace("min_rcad = \"0.1.0\"", "min_rcad = \"0.1.0\"\npermissions = [\"files\"]").replace("1.2.0", "1.3.0");
        write_plugin(&src, &more, &[]);
        let p = store.install(src.to_str().unwrap(), false).unwrap();
        assert!(!p.trusted);
        store.trust("boxes").unwrap();
        // the same permissions again: still trusted
        let p = store.install(src.to_str().unwrap(), false).unwrap();
        assert!(p.trusted);
        // a syntax error stops the install and leaves the old copy
        std::fs::write(src.join("box.rhai"), "cube(1, 1").unwrap();
        assert!(store.install(src.to_str().unwrap(), false).is_err());
        assert_eq!(store.get("boxes").unwrap().manifest.plugin.version, "1.3.0");
        store.remove("boxes").unwrap();
        assert!(store.list().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Boxes from `src`, saying which in its description.
    fn boxes(src: &Path) {
        let toml = BOX.replace("license = \"MIT\"", &format!("license = \"MIT\"\ndescription = {:?}", src.display().to_string()));
        write_plugin(src, &toml, &[("box.rhai", "cube(size, size, size)"), ("lib.rhai", "")]);
    }

    #[test]
    fn a_plugin_from_another_source_is_trusted_again() {
        let base = tmp("source");
        let (a, b) = (base.join("a/boxes"), base.join("b/boxes"));
        boxes(&a);
        boxes(&b);
        let store = Store::at(&base.join("config"));
        let install = |d: &Path, trust: bool| store.install(d.to_str().unwrap(), trust).unwrap();
        assert!(install(&a, true).active());
        // the same source, with other content: an update
        write_plugin(&a, &BOX.replace("1.2.0", "1.3.0"), &[]);
        assert!(install(&a, false).active());
        // one that asks for no more, from elsewhere
        let p = install(&b, false);
        assert!(!p.trusted && !p.active() && store.feature("Box").is_none());
        let why = p.moved().unwrap().replace('\\', "/");
        assert!(why.contains("/a/boxes") && why.contains("/b/boxes"), "{why}");
        // turning it on isn't trusting it
        store.set_enabled("boxes", true).unwrap();
        assert!(!store.get("boxes").unwrap().trusted);
        store.trust("boxes").unwrap();
        let p = store.get("boxes").unwrap();
        assert!(p.active() && p.moved().is_none());
        // now it is the first one that is another source
        assert!(!install(&a, false).trusted);
        // from the index: by the index it is in
        std::fs::write(base.join("a/index.json"), r#"{"format": "rcad-plugins/1", "plugins": [{"id": "boxes", "version": "1.3.0", "path": "boxes"}]}"#).unwrap();
        store.set_index_url(Some(base.join("a/index.json").display().to_string())).unwrap();
        assert!(!store.install("boxes", false).unwrap().trusted);
        store.trust("boxes").unwrap();
        assert!(store.install_from_index("boxes", false).unwrap().trusted);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_plugin_trusted_before_sources_were_kept_goes_on() {
        let base = tmp("legacy");
        let (a, b) = (base.join("a/boxes"), base.join("b/boxes"));
        boxes(&a);
        let store = Store::at(&base.join("config"));
        store.install(a.to_str().unwrap(), true).unwrap();
        // as an earlier rCAD wrote it
        let old = || std::fs::write(base.join("config/plugins.json"), r#"{"plugins": {"boxes": {"enabled": true, "trusted": []}}}"#).unwrap();
        old();
        assert!(store.get("boxes").unwrap().active(), "it works as before");
        // the files it has: that is where it came from, as far as it matters
        let p = store.install(a.to_str().unwrap(), false).unwrap();
        assert!(p.active() && p.source.as_deref().unwrap().replace('\\', "/").ends_with("/a/boxes"), "{:?}", p.source);
        old();
        boxes(&b);
        let p = store.install(b.to_str().unwrap(), false).unwrap();
        assert!(!p.active() && p.moved().is_some());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_source_is_named_without_its_password() {
        let n = |s: &str, sub| source_name("the ZIP", s, sub);
        assert_eq!(n("https://me:secret@Example.com/a/b.zip", Some("/x/")), "the ZIP https://example.com/a/b.zip#x");
        assert_eq!(n("https://example.com/", None), n("https://example.com", None));
        assert_ne!(n("https://example.com/a", None), n("https://example.com/A", None));
        assert_ne!(n("https://example.com/a", Some("x")), n("https://example.com/a", Some("y")));
        assert_eq!(n("git@example.com:a/b", None), "the ZIP git@example.com:a/b");
    }

    #[test]
    fn documents_embed_a_copy_and_get_offered_updates() {
        let base = tmp("embed");
        let src = base.join("src/boxes");
        write_plugin(&src, BOX, &[("box.rhai", "cube(half(size) * 2, size, size)"), ("lib.rhai", "fn half(x) { x / 2 }")]);
        let store = Store::at(&base.join("config"));
        store.install(src.to_str().unwrap(), true).unwrap();
        let mut doc = crate::doc::Document::default();
        let i = embed(&store, &mut doc, "Box").unwrap().unwrap();
        let d = doc.custom_features[i].clone();
        assert_eq!(d.plugin, Some(PluginSource { id: "boxes".into(), version: "1.2.0".into() }));
        assert!(d.source.contains("fn half") && d.source.contains("cube(half"), "the include is part of the copy");
        assert_eq!(d.params[0].label, "Size");
        // the copy runs on its own, with the shape API only
        let (shapes, _) = crate::script::run(&d, vec![("size".into(), crate::script::Value::Num(4.0)), ("hollow".into(), crate::script::Value::Bool(false))], &[]).unwrap();
        assert!((crate::kernel::volume(&shapes[0]) - 64.0).abs() < 1e-6);
        // and survives a save without the plugin
        let json = serde_json::to_string(&doc).unwrap();
        store.remove("boxes").unwrap();
        let back: crate::doc::Document = serde_json::from_str(&json).unwrap();
        assert_eq!(back.custom_features, doc.custom_features);
        assert!(updates(&store, &back).is_empty());
        // a newer plugin: offered, not applied
        write_plugin(&src, &BOX.replace("1.2.0", "1.4.0"), &[("box.rhai", "cube(size, size, size * 2)")]);
        store.install(src.to_str().unwrap(), true).unwrap();
        let mut doc = back;
        doc.insert("Box 1".into(), crate::doc::Op::Custom { name: "Box".into(), values: Default::default(), refs: vec![], select: String::new(), op: crate::doc::BoolOp::New });
        let u = updates(&store, &doc);
        assert_eq!(u, vec![Update { feature: "Box".into(), plugin: "boxes".into(), document_version: "1.2.0".into(), installed_version: "1.4.0".into() }]);
        assert_eq!(embed(&store, &mut doc, "Box").unwrap(), Some(0));
        assert!(doc.custom_features[0].source.contains("cube(half"), "embedding again keeps the document's copy");
        apply_update(&store, &mut doc, "Box").unwrap();
        assert!(doc.custom_features[0].source.contains("size * 2"));
        assert!(updates(&store, &doc).is_empty());
        // an older installed plugin than the document's: no offer
        doc.custom_features[0].plugin.as_mut().unwrap().version = "2.0.0".into();
        doc.custom_features[0].source.push_str("\n// newer");
        assert!(updates(&store, &doc).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn zips_and_local_indexes_install() {
        let base = tmp("zip");
        let repo = base.join("repo");
        write_plugin(&repo.join("boxes"), BOX, &[("box.rhai", "cube(size, size, size)"), ("lib.rhai", "")]);
        std::fs::write(repo.join("index.json"), r#"{"format": "rcad-plugins/1", "plugins": [{"id": "boxes", "version": "1.2.0", "path": "boxes"}]}"#).unwrap();
        let store = Store::at(&base.join("config"));
        store.set_index_url(Some(repo.join("index.json").display().to_string())).unwrap();
        let p = store.install("boxes", true).unwrap();
        assert!(p.active());
        store.remove("boxes").unwrap();
        // a zip with a top folder, as GitHub makes them
        let zip =
            zip_of(&[("rcad-plugins-main/boxes/plugin.toml", BOX.as_bytes()), ("rcad-plugins-main/boxes/box.rhai", b"cube(1, 1, 1)"), ("rcad-plugins-main/boxes/lib.rhai", b"")]);
        let p = store.install_zip(&zip, Some("boxes"), false, "a".into()).unwrap();
        assert_eq!(p.id(), "boxes");
        let p = store.install_zip(&zip, None, false, "a".into()).unwrap();
        assert_eq!(p.id(), "boxes");
        let evil = zip_of(&[("../evil/plugin.toml", BOX.as_bytes())]);
        assert!(store.install_zip(&evil, None, false, "a".into()).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn command_inputs_and_tool_permissions() {
        let decls = Manifest::parse(&format!("{BOX}\n[[command]]\nname = \"C\"\nscript = \"c.rhai\"\n[[command.input]]\nname = \"n\"\nkind = \"count\"\ndefault = 3\n[[command.input]]\nname = \"label\"\nkind = \"text\"\ndefault = \"hi\"\n")).unwrap().commands[0].inputs.clone();
        let m = input_values(&decls, &serde_json::Map::new()).unwrap();
        assert_eq!(m["n"].as_int().unwrap(), 3);
        assert_eq!(m["label"].clone().into_string().unwrap(), "hi");
        let given = json!({"n": "2 * 2.6"});
        let m = input_values(&decls, given.as_object().unwrap()).unwrap();
        assert_eq!(m["n"].as_int().unwrap(), 5);
        assert!(input_values(&decls, json!({"m": 1}).as_object().unwrap()).unwrap_err().contains("no input m"));
        // outside a plugin anything goes; inside one, files need the permission
        assert!(check_tool("save_document", &json!({"path": "x.json"})).is_ok());
        GRANTS.with(|g| g.set(Some(Grants::default())));
        assert!(check_tool("save_document", &json!({})).unwrap_err().contains("files"));
        assert!(check_tool("export", &json!({"format": "step", "path": "/tmp/x.step"})).unwrap_err().contains("files"));
        assert!(check_tool("add_feature", &json!({"kind": "extrude"})).is_ok());
        assert!(check_tool("plugin_install", &json!({"source": "x"})).is_err());
        GRANTS.with(|g| g.set(Some(Grants { files: true, network: false, agent: false })));
        assert!(check_tool("save_document", &json!({})).is_ok());
        GRANTS.with(|g| g.set(None));
    }

    #[test]
    fn the_agent_needs_its_permission_and_the_users_pictures() {
        // image inputs are for forms, not feature parameters
        let img = "\n[[command]]\nname = \"C\"\nscript = \"c.rhai\"\n[[command.input]]\nname = \"photo\"\nkind = \"image\"\n";
        assert!(Manifest::parse(&format!("{BOX}{img}")).is_ok());
        assert!(Manifest::parse(&BOX.replace("kind = \"bool\"", "kind = \"image\"")).unwrap_err().contains("kind"));
        let base = tmp("agent");
        let photo = base.join("tool.png");
        std::fs::write(&photo, b"not really a png").unwrap();
        let other = base.join("other.png");
        std::fs::write(&other, b"x").unwrap();
        let decls = Manifest::parse(&format!("{BOX}{img}")).unwrap().commands[0].inputs.clone();
        let run = |g: Grants, src: &str, given: Value| -> Result<Value, String> {
            let vals = input_values(&decls, given.as_object().unwrap())?;
            let (_, r) = run_with_doc(src, g, crate::agent::Session::placeholder(), vals, "test: C", None);
            r.map(|(v, _)| v)
        };
        let given = json!({"photo": photo.display().to_string()});
        // without the permission there is no agent at all
        let e = run(Grants::default(), "doc.agent(\"hi\")", given.clone()).unwrap_err();
        assert!(e.contains("agent"), "{e}");
        // with it, a picture the user didn't give is refused before anything starts
        let g = Grants { agent: true, ..Default::default() };
        let e = run(g, &format!("doc.agent(\"hi\", #{{images: [{:?}]}})", other.display().to_string()), given.clone()).unwrap_err();
        assert!(e.contains("isn't a picture the user gave"), "{e}");
        // the input's value is the picture's full path
        assert_eq!(run(g, "photo", given.clone()).unwrap(), json!(std::fs::canonicalize(&photo).unwrap().display().to_string()));
        assert!(run(g, "photo", json!({"photo": "/no/such/photo.png"})).unwrap_err().contains("no picture"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scaffold_makes_a_plugin_that_loads() {
        let base = tmp("scaffold");
        let root = scaffold(&base, "My Thing").unwrap();
        assert!(root.ends_with("my-thing"));
        let m = Manifest::read(&root).unwrap();
        assert_eq!(m.plugin.id, "my-thing");
        let p = Plugin { dir: root.clone(), manifest: m, enabled: true, trusted: true, source: None, trusted_from: None };
        p.check_scripts().unwrap();
        assert!(scaffold(&base, "My Thing").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
