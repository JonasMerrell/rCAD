# Plugins

A plugin is a folder with a `plugin.toml` and Rhai scripts. It can add:

- **feature types**: custom features in every document, in the toolbar's Plugins menu and the
  command palette, with their parameter dialog;
- **commands**: macros run on the open document from the palette (and the toolbar), with a form,
  using the same operations as the MCP tools; the change is one undo step;
- **exporters**: File → Export entries; the script returns the file's text.

Installed plugins live in `~/.config/cad-rust-app/plugins/<id>/`; `plugins.json` beside the folder
keeps which are enabled and what each was trusted with. Manage them in the editor (☰ → Plugins…),
with `rcad plugin …`, or with the MCP tools `plugins`, `plugin_install`, `plugin_manage`,
`plugin_run` and `plugin_update_document`.

The public collection is https://github.com/JonasMerrell/rcad-plugins; its `index.json` is the
plugin manager's default index (`plugin::DEFAULT_INDEX`). rCAD doesn't carry it as a submodule, so
building rCAD never needs it.

## Documents stay self-contained

Using a plugin feature copies its script (with its includes) into the document together with the
plugin's id and version (`custom_features[].plugin`). The document opens and rebuilds where the
plugin isn't installed, on another computer or in the phone app. When the installed plugin's copy
differs (a newer version, or an edited one), the editor offers to take it, or to keep the
document's; it never replaces the copy on its own.

## Trust and permissions

A plugin provides nothing until the user trusts it: the editor asks on first load, showing what it
adds and the permissions it wants. A plugin asking for more permissions after an update is asked
about again.

The trust is for the source the plugin was installed from (`source` in plugins.json): the plugin
index by its address, a git repository or ZIP address (with its `#folder`), or a folder or ZIP file by
its path. An update from the same source stays trusted. A copy of the same id from anywhere else, the
index included, provides nothing and none of it runs until the user trusts it again; the question names
both sources. A plugin trusted by an rCAD that didn't keep the source yet goes on working; the next
install of it asks once, unless it brings the very same files.

| | features | commands and exporters |
|---|---|---|
| shapes, booleans, queries, numbers | yes | yes |
| the open document (`doc`, MCP tools) | — | yes |
| files (`read_text`, `export_step`, tools that read or write files, changes to the user's machines, templates and libraries) | never | with `files` |
| network (`http_get`, `http_post`, the Digi-Key tools) | never | with `network` |

Feature scripts run on every rebuild, wherever the document goes, so they never get files or the
network, whatever the plugin asks for. Commands and exporters run in a child process
(`rcad plugin run`) on a copy of the document. A command that fails changes nothing in it.

A script may run for 120 s of its own time, and a plugin program may take that long to answer
(`RCAD_PLUGIN_TIMEOUT`, in seconds); the time rCAD's tools, a download or the agent take for it
doesn't count.

## Making one

    rcad plugin new "My plugin"      # a folder with a feature, a command, an exporter and a test
    rcad plugin test my-plugin       # what the rcad-plugins CI runs
    rcad plugin install my-plugin --trust
    rcad plugin docs                 # plugin.toml and the script API, from this rCAD

`rcad plugin test` installs the plugin into a scratch settings folder, builds every feature with
its defaults, saves each document, removes the plugin and checks that they rebuild the same, runs
every command and exporter, then `tests/*.rhai` (`rcad script`) and `tests/*.json` (`rcad run`).

## External-process plugins (level 2)

A plugin can also be a program in any language: `permissions = ["process"]` and

```toml
[process]
command = ["python3", "main.py"]   # run in the plugin's folder
```

rCAD talks JSON-RPC 2.0 to it over stdin/stdout, one message per line, like an MCP server
(`src/plugin_proc.rs` has the whole protocol):

1. `initialize` `{protocol: "rcad-plugin/1", rcad: {version}, capabilities}` → the plugin answers with
   its `protocol`, `plugin: {name, version}` and `capabilities: {commands, panels}`. A different
   major version is refused with a message saying which rCAD speaks.
2. `command/run` `{name, inputs}` and `panel/action` `{panel, action, values}`; while it works the plugin
   may ask `tools/list` and `tools/call` `{name, arguments}` (rCAD's MCP tools, on the open document)
   and send `log` notifications. A panel action may answer with a changed `panel`.
3. `exit`.

Panels are a declarative form (`kind: "form"`: `fields` like command inputs, `actions` as buttons) or
a web page (`kind: "web"`: a `url`, or a `file` in the plugin's folder) shown in rCAD's web viewer.

The program is started for each command or button press and stopped after it, never before the
plugin is trusted; what it offers is asked when it is trusted and kept in plugins.json. A program can
do anything the user can, which the trust dialog says. `bolt-circle` in rcad-plugins is a Python
example with a reusable helper, `rcad_plugin.py`.

## Plugins that ask the agent

A command can hand work to Claude: with the `agent` permission its script gets
`doc.agent(prompt[, #{images: [...], effort: "high"}])`. That runs the in-app chat's worker
(`rcad chat`, with the user's own sign-in from rCAD's Claude settings) on a copy of the document
with every rCAD tool and the installed plugins' features; Claude's changes come back into `doc` (so
the whole command is still one undo step) and the call returns its reply.

Command forms can have `image` inputs: the user picks a picture, the script gets its path, and only
those pictures can go to the agent (unless the plugin also has `files`). `requires = ["gridfinity"]`
in `[plugin]` names plugins its commands use; a command fails with a clear message when one isn't
installed and trusted. The trust dialog says the plugin uses the user's Claude usage.

`photo-holders` in rcad-plugins is the example: *Gridfinity bin from a photo* and *HSW holder from a
photo* take a photo of a tool next to a ruler, and Claude measures the tool, adds a solid
Gridfinity bin (or an HSW insert) and cuts a pocket (or builds a holder) shaped like it, as ordinary
features. `rcad plugin test` skips agent commands (they need a sign-in and cost usage); run them
by hand with `rcad plugin run`.
