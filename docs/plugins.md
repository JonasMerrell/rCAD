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

| | features | commands and exporters |
|---|---|---|
| shapes, booleans, queries, numbers | yes | yes |
| the open document (`doc`, MCP tools) | — | yes |
| files (`read_text`, `export_step`, tools with a `path`, …) | never | with `files` |
| network (`http_get`, `http_post`) | never | with `network` |

Feature scripts run on every rebuild, wherever the document goes, so they never get files or the
network, whatever the plugin asks for. Commands and exporters run in a child process
(`rcad plugin run`) on a copy of the document.

## Making one

    rcad plugin new "My plugin"      # a folder with a feature, a command, an exporter and a test
    rcad plugin test my-plugin       # what the rcad-plugins CI runs
    rcad plugin install my-plugin --trust
    rcad plugin docs                 # plugin.toml and the script API, from this rCAD

`rcad plugin test` installs the plugin into a scratch settings folder, builds every feature with
its defaults, saves each document, removes the plugin and checks that they rebuild the same, runs
every command and exporter, then `tests/*.rhai` (`rcad script`) and `tests/*.json` (`rcad run`).
