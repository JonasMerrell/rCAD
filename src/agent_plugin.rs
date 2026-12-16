//! Agent tools for plugins (see `plugin`): list, install, enable/disable/trust/remove/update them, run
//! their commands and exporters, and update a document's copies of their features.
//! Plugin features themselves are used with add_feature kind custom, by name.

use serde_json::{Value, json};

use super::{R, Session};
use crate::plugin::{self, Store};

impl Session {
    pub(super) fn plugin_call(&mut self, name: &str, a: &Value) -> R<(Value, Option<Vec<u8>>)> {
        let store = Store::user();
        let v = match name {
            "plugins" => {
                let (ok, bad) = store.scan();
                let mut v = json!({
                    "folder": store.dir.display().to_string(),
                    "installed": ok.iter().map(|p| p.summary()).collect::<Vec<_>>(),
                    "document_updates": plugin::updates(&store, &self.doc).iter().map(|u| json!({"feature": u.feature, "plugin": u.plugin, "document_version": u.document_version, "installed_version": u.installed_version})).collect::<Vec<_>>(),
                    "note": "Plugin features: add_feature kind custom with params {name: feature name, values: {param: value}}; the document keeps its own copy of the script. Commands and exporters: plugin_run.",
                });
                if !bad.is_empty() {
                    v["broken"] = json!(bad.iter().map(|(d, e)| json!({"folder": d.display().to_string(), "error": e})).collect::<Vec<_>>());
                }
                if a.get("index").and_then(|i| i.as_bool()).unwrap_or(false) {
                    let url = store.index_url();
                    match plugin::fetch_index(&url) {
                        Ok(ix) => {
                            v["index"] = json!({"url": url, "plugins": ix.plugins.iter().map(|e| json!({"id": e.id, "name": e.name, "version": e.version, "description": e.description, "permissions": e.permissions, "provides": e.provides, "installed": ok.iter().any(|p| p.id() == e.id)})).collect::<Vec<_>>()});
                            v["newer_in_index"] =
                                json!(plugin::newer_in_index(&ok, &ix).iter().map(|(id, have, new)| json!({"id": id, "installed": have, "index": new})).collect::<Vec<_>>());
                        }
                        Err(e) => v["index"] = json!({"url": url, "error": e}),
                    }
                }
                v
            }
            "plugin_install" => {
                let src = a.get("source").and_then(|s| s.as_str()).ok_or("give source: a folder, a .zip, a git URL or an id from the index")?;
                let trust = a.get("trust").and_then(|t| t.as_bool()).unwrap_or(false);
                let p = store.install(src, trust)?;
                let mut v = json!({"installed": p.summary()});
                if !p.trusted {
                    v["note"] = json!(format!(
                        "{} is installed but not trusted, so it provides nothing yet. It asks for: {}. Ask the user, then plugin_manage action trust (or install with trust: true).",
                        p.id(),
                        if p.manifest.plugin.permissions.is_empty() { "no permissions (shapes only)".to_string() } else { p.manifest.plugin.permissions.join(", ") }
                    ));
                }
                v
            }
            "plugin_manage" => {
                let id = a.get("id").and_then(|s| s.as_str()).ok_or("give id")?;
                match a.get("action").and_then(|s| s.as_str()).unwrap_or("") {
                    "enable" => store.set_enabled(id, true)?,
                    "disable" => store.set_enabled(id, false)?,
                    "trust" => store.trust(id)?,
                    "remove" => {
                        store.remove(id)?;
                        return Ok((json!({"removed": id, "note": "documents that use its features keep their own copies and still rebuild"}), None));
                    }
                    "update" => {
                        let was = store.get(id).ok_or_else(|| format!("no plugin {id} is installed"))?;
                        let p = store.install_from_index(id, false)?;
                        return Ok((json!({"updated": id, "from": was.manifest.plugin.version, "to": p.manifest.plugin.version, "trusted": p.trusted}), None));
                    }
                    o => return Err(format!("action {o:?}: enable, disable, trust, remove or update")),
                }
                json!({"plugin": store.get(id).map(|p| p.summary())})
            }
            "plugin_update_document" => {
                let names: Vec<String> = match a.get("feature").and_then(|f| f.as_str()) {
                    Some(f) => vec![f.to_string()],
                    None => plugin::updates(&store, &self.doc).into_iter().map(|u| u.feature).collect(),
                };
                let mut done = vec![];
                for n in &names {
                    let u = plugin::apply_update(&store, &mut self.doc, n)?;
                    done.push(json!({"feature": u.feature, "from": u.document_version, "to": u.installed_version}));
                }
                if !done.is_empty() {
                    self.rebuild()?;
                }
                let mut v = self.status();
                v["updated"] = json!(done);
                v
            }
            "plugin_run" => {
                let id = a.get("plugin").and_then(|s| s.as_str()).ok_or("give plugin (its id)")?;
                let p = store.get(id).ok_or_else(|| format!("no plugin {id} is installed"))?;
                if !p.active() {
                    return Err(format!(
                        "{id} is {}",
                        if !p.trusted {
                            "not trusted yet (plugin_manage action trust, after asking the user)"
                        } else if !p.enabled {
                            "disabled"
                        } else {
                            "for a newer rCAD"
                        }
                    ));
                }
                let inputs = a.get("inputs").and_then(|i| i.as_object()).cloned().unwrap_or_default();
                if let Some(cn) = a.get("command").and_then(|s| s.as_str()) {
                    let c = p
                        .manifest
                        .commands
                        .iter()
                        .find(|c| c.name == cn)
                        .ok_or_else(|| format!("{id} has no command {cn:?}; it has {}", p.manifest.commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))?
                        .clone();
                    let me = std::mem::replace(self, Session::placeholder());
                    let (me, r) = plugin::run_command(&p, &c, me, &inputs);
                    *self = me;
                    let (out, log) = r?;
                    let mut v = self.status();
                    v["result"] = out;
                    if !log.is_empty() {
                        v["printed"] = json!(log);
                    }
                    v
                } else if let Some(xn) = a.get("exporter").and_then(|s| s.as_str()) {
                    let x = p
                        .manifest
                        .exporters
                        .iter()
                        .find(|x| x.name == xn)
                        .ok_or_else(|| format!("{id} has no exporter {xn:?}; it has {}", p.manifest.exporters.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ")))?
                        .clone();
                    let path = a.get("path").and_then(|s| s.as_str()).ok_or("give path for the exported file")?.to_string();
                    let path = if path.contains('.') { path } else { format!("{path}.{}", x.extension) };
                    // the exporter sees a copy: what it does to the document is dropped
                    let doc = self.doc.clone();
                    let before = serde_json::to_string(&doc).unwrap_or_default();
                    let me = std::mem::replace(self, Session::placeholder());
                    let (mut me, r) = plugin::run_exporter(&p, &x, me, &inputs);
                    if serde_json::to_string(&me.doc).unwrap_or_default() != before {
                        me.doc = doc;
                        me.rebuild()?;
                    }
                    *self = me;
                    let (text, log) = r?;
                    super::write_out(&path, text.clone())?;
                    json!({"saved": path, "bytes": text.len(), "printed": log})
                } else {
                    return Err("give command or exporter (its name)".into());
                }
            }
            _ => return Err(format!("unknown tool {name}")),
        };
        Ok((v, None))
    }
}

pub fn tools() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        json!({"name": "plugins", "description": "The installed rCAD plugins (feature types, commands, exporters, permissions, trusted/enabled), broken plugin folders, and which of this document's plugin features have a different copy installed (plugin_update_document). index: true also reads the plugin index (the public rcad-plugins repository) for plugins to install and newer versions. Use a plugin's features with add_feature kind custom, params {name, values}.",
            "inputSchema": {"type": "object", "properties": {"index": {"type": "boolean", "description": "also list the plugin index's plugins (needs the network)"}}}}),
        json!({"name": "plugin_install", "description": "Install a plugin: source is a folder with a plugin.toml, a .zip (file or URL), a git URL (repo#folder for one folder of it) or a plugin id from the index (e.g. gridfinity). A plugin provides nothing until it is trusted: pass trust: true only when the user agreed to the permissions it asks for (files, network, process); feature-only plugins ask for none. Installing again updates it.",
            "inputSchema": {"type": "object", "properties": {"source": s("folder, .zip, git URL or index id"), "trust": {"type": "boolean", "description": "trust it with the permissions it asks for (the user's decision)"}}, "required": ["source"]}}),
        json!({"name": "plugin_manage", "description": "enable, disable, trust (with the permissions it asks for now; ask the user first), remove, or update (from the index) an installed plugin. Removing one leaves documents that use its features working: they keep their own copies.",
            "inputSchema": {"type": "object", "properties": {"id": s("plugin id"), "action": {"type": "string", "enum": ["enable", "disable", "trust", "remove", "update"], "description": "what to do"}}, "required": ["id", "action"]}}),
        json!({"name": "plugin_run", "description": "Run a plugin's command on the active Part Studio (it changes the document through the same operations as these tools; inputs are its form's values, defaults otherwise), or an exporter that writes the Part Studio to path. plugins lists each command's and exporter's inputs.",
            "inputSchema": {"type": "object", "properties": {"plugin": s("plugin id"), "command": s("command name"), "exporter": s("or exporter name"), "inputs": {"type": "object", "additionalProperties": true, "description": "input values by name (numbers, expressions, true/false, text)"}, "path": s("exporter: output file (its extension is added when missing)")}, "required": ["plugin"]}}),
        json!({"name": "plugin_update_document", "description": "Replace this document's copies of plugin features with the installed plugins' versions (plugins lists them as document_updates); feature (a name) for one, all otherwise. Only on the user's say-so: it can change the model.",
            "inputSchema": {"type": "object", "properties": {"feature": s("one plugin feature's name (default: all with updates)")}}}),
    ]
}
