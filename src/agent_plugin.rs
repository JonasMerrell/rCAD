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
                    "installed": ok.iter().map(|p| {
                        let mut v = p.summary();
                        // a process plugin's commands and panels, as its program said when it was trusted
                        if let Some(c) = store.capabilities(p) {
                            v["commands"] = json!(c.commands.iter().map(|c| json!({"name": c.name, "description": c.description, "inputs": c.inputs.iter().map(|i| json!({"name": i.name, "label": i.label, "kind": i.kind, "default": i.default_text()})).collect::<Vec<_>>()})).collect::<Vec<_>>());
                            v["panels"] = json!(c.panels.iter().map(|x| json!({"id": x.id, "title": x.title, "kind": x.kind, "fields": x.fields.iter().map(|i| json!({"name": i.name, "kind": i.kind, "default": i.default_text()})).collect::<Vec<_>>(), "actions": x.actions.iter().map(|a| a.id.clone()).collect::<Vec<_>>()})).collect::<Vec<_>>());
                        }
                        v
                    }).collect::<Vec<_>>(),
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
                    let moved = p.moved().map(|m| format!("{m}. ")).unwrap_or_default();
                    v["note"] = json!(format!(
                        "{moved}{} is installed but not trusted, so it provides nothing yet. It asks for: {}. Ask the user, then plugin_manage action trust (or install with trust: true).",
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
                        return Ok((json!({"updated": id, "from": was.manifest.plugin.version, "to": p.manifest.plugin.version, "trusted": p.trusted, "note": p.moved().map(|m| format!("{m}: ask the user, then plugin_manage action trust"))}), None));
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
                        "{}{id} is {}",
                        p.moved().map(|m| format!("{m}. ")).unwrap_or_default(),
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
                if p.manifest.process.is_some() {
                    // an external program: a command, or a panel's button; it calls these tools back
                    let caps = store.caps_or_ask(&p)?;
                    let r = match (a.get("command").and_then(|s| s.as_str()), a.get("panel").and_then(|s| s.as_str())) {
                        (Some(cn), _) => crate::plugin_proc::run_command(&p, &caps, cn, self, &inputs)?,
                        (None, Some(pn)) => {
                            crate::plugin_proc::panel_action(&p, &caps, pn, a.get("action").and_then(|s| s.as_str()).ok_or("give action (a panel button's id)")?, self, &inputs)?
                        }
                        _ => return Err("give command, or panel and action".into()),
                    };
                    let mut v = self.status();
                    v["result"] = r.result;
                    if !r.log.is_empty() {
                        v["printed"] = json!(r.log);
                    }
                    return Ok((v, None));
                }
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
                    let path = if std::path::Path::new(&path).extension().is_some() { path } else { format!("{path}.{}", x.extension) };
                    // the exporter sees a copy: what it does to the document is dropped
                    let before = self.snapshot();
                    let was = self.ws.to_json();
                    let me = std::mem::replace(self, Session::placeholder());
                    let (me, r) = plugin::run_exporter(&p, &x, me, &inputs);
                    *self = me;
                    if self.workspace_json() != (was, before.cur) || self.path != before.path {
                        self.put_back(before)?;
                    }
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
        json!({"name": "plugin_install", "description": "Install a plugin: source is a folder with a plugin.toml, a .zip (file or URL), a git URL (repo#folder for one folder of it) or a plugin id from the index (e.g. gridfinity). A plugin provides nothing until it is trusted: pass trust: true only when the user agreed to the permissions it asks for (files, network, process); feature-only plugins ask for none. Installing again updates it; from another source than the trusted copy came from, it has to be trusted again (the user's decision too).",
            "inputSchema": {"type": "object", "properties": {"source": s("folder, .zip, git URL or index id"), "trust": {"type": "boolean", "description": "trust it with the permissions it asks for (the user's decision)"}}, "required": ["source"]}}),
        json!({"name": "plugin_manage", "description": "enable, disable, trust (with the permissions it asks for now; ask the user first), remove, or update (from the index) an installed plugin. Removing one leaves documents that use its features working: they keep their own copies.",
            "inputSchema": {"type": "object", "properties": {"id": s("plugin id"), "action": {"type": "string", "enum": ["enable", "disable", "trust", "remove", "update"], "description": "what to do"}}, "required": ["id", "action"]}}),
        json!({"name": "plugin_run", "description": "Run a plugin's command on the active Part Studio (it changes the document through the same operations as these tools; inputs are its form's values, defaults otherwise), or an exporter that writes the Part Studio to path, or press a process plugin's panel button (panel, action). plugins lists each command's and exporter's inputs and each panel's fields and actions.",
            "inputSchema": {"type": "object", "properties": {"plugin": s("plugin id"), "command": s("command name"), "exporter": s("or exporter name"), "inputs": {"type": "object", "additionalProperties": true, "description": "input values by name (numbers, expressions, true/false, text)"}, "path": s("exporter: output file (its extension is added when missing)"), "panel": s("a process plugin's form panel (its id)"), "action": s("with panel: the button's id; inputs are the panel's field values")}, "required": ["plugin"]}}),
        json!({"name": "plugin_update_document", "description": "Replace this document's copies of plugin features with the installed plugins' versions (plugins lists them as document_updates); feature (a name) for one, all otherwise. Only on the user's say-so: it can change the model.",
            "inputSchema": {"type": "object", "properties": {"feature": s("one plugin feature's name (default: all with updates)")}}}),
    ]
}
