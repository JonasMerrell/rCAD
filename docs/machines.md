# Machine files

Everything rCAD knows about one CNC machine is kept together, so the machine can be backed up,
moved to another computer or given to someone else as one `.rcadmachine` file.

## What a machine holds

| section | where in `machine.json` |
|---|---|
| identity | `id` (its folder, and what documents call it), `name`, `maker`, `notes`, `format` (`"rcad-machine"`), `version` (the schema, 1), `revision` (up by one with every save) |
| geometry | `model`: what carries the spindle and the work, what each axis rides on, travel, spindle and table points, `holders`; `parts`: every solid with its carrier and colour, its triangles in `parts/<sha256>.bin` |
| states | `variants`: the same machine with something fitted or moved (the ATC, the drawer out, a job's blanks in the vises). Each gives only what differs from `model` (often only its `parts` list), plus `aliases`, the old names documents may use for it |
| work holding | `model.vise` (and a variant's `vise`): the vise stations, with the fixed jaw face and side, the jaws' middle, the ledge height, grip, jaw size, clearance and the moving jaw's parts and hole grid |
| motion | `settings.machine`: travel, `max_feed`, `link_feed`, `rapid_z`, and `settings.rapid_rate` |
| spindle | `settings.max_rpm`, `min_rpm`, `settings.machine.spin_up`, the power curve (`spindle_power`, `spindle_efficiency`, `spindle_rated_rpm`, `spindle_low_rpm` / `spindle_low_torque` under the rated speed, `spindle_above_rated` over it), `spindle_never_exceed`, `spindle_caution`, `spindle_rated_slip` |
| cutting limits | `settings.machine`: `max_chamfer_cut`, `max_cut_force`, `holder_stiffness`, `tool_damping`, `chatter_scale`, `chip_clearing`; `settings.coolant`, `clearance`, `retract`, `arcs` |
| tools | `tools`: the tools the machine has, as the tool library writes them (number, holder, stick-out, measured mode, speeds and feeds) |
| tool changer | `settings.machine.tool_changer` and `tool_pockets` (how many pockets; 0 = not known). The setup sheet's tool list checks a job against them and the `tools` table: a tool whose number isn't in the table, or holds another tool there, two tools wanting one pocket, a number past the last pocket, more tools than pockets |
| post | `settings.post` (rcnc, linuxcnc, grbl, fanuc, mach3), `settings.post_text` (your own start, tool-change and end G-code), `settings.probe` (touch plate or tool setter), `settings.rcnc` (bog guard, recording, dwell after speed changes) |

`settings` is the same `MachineSettings` the old `machine.json` held and `create_cam {save_machine}`
wrote, so nothing is translated. Where Find stock's saved vise location is concerned, rCAD keeps the
stations (where the jaws are on the model); the location itself is measured and kept by rcnc on the
machine's controller.

Not yet in the file: accelerations and per-material cutting data. rCAD's cycle times and feeds don't
use either today (feeds come from each tool and the cutting model's material table), so a field for
them would be one nothing reads.

## Where machines are

    ~/.config/cad-rust-app/machines/
      DMC2/
        machine.json          pretty-printed, so it diffs
        parts/3f2a….bin       one per distinct mesh, shared by every state that has that part
      migrated.json           what each old file became
      .trash/                 machines deleted or replaced by an import

A `.rcadmachine` file is a ZIP of exactly that folder. Importing one checks every mesh against its
checksum and refuses files from a newer schema (`version` above what this rCAD reads).

## References from documents

A setup's `machine.model` names the machine model:

- `DMC2`: the machine as it normally is;
- `DMC2#ATC`: one of its variants;
- `DMC2-ATC`: an old name; the variant that has it as an alias answers to it, so documents made before
  the migration still find their machine;
- a path to a machine `.json` file (old layout) or to a machine folder, for scripts and examples.

## Documents and machines

A setup keeps its own copy of the machine settings (post, spindle, feeds, limits), as it always has, and
names the model in `machine.model`. Saving a document also keeps a copy of every machine model its
setups use, in the document's `machines` list:

```json
"machines": [{"reference": "DMC2", "id": "DMC2", "revision": 7, "name": "DMC2", "sha256": "…", "model": "<compressed>"}]
```

- Where the machine is installed, the installed one is used, and saving refreshes the copy when it
  differs. Editing the machine, such as moving the vise, reaches every document as before.
- Where it isn't installed (another computer, someone the document was given to), the document's copy is
  used, so the job still simulates and posts with the machine checks. Opening the document installs
  nothing; `cam_machine import` of the machine's `.rcadmachine` does.
- `cam_info` reports `machine_model`: `source` is `installed`, `document`, `old machine file` or
  `missing`, with the machine id, revision and the document's revision.

The copy is about the size of the machine's meshes (0.9 MB for DMC2) and is kept once per document, not
in its saved versions.

## The default machine

`create_cam {save_machine}` (and the Manufacture tab's *Save as my machine*) writes the setup's settings
into the file of the machine they name, and makes it the default (`machines/default`). New setups in a
document without setups start from the default machine's settings and model; without one, from the old
`machine.json`.

## Migration from the old layout

Before machine files, a machine was spread over `machines/<name>.json` (one file per state, about
500 kB each), `machine.json` (the saved settings, beside `tools.json`) and each document's setups.

rCAD migrates the old files the first time it looks at the machines:

- Files are grouped by name: `DMC2-ATC.json`, `DMC2-carabiner.json` and
  `DMC2.backup-2026-12-01-before-detail.json` become variants `ATC`, `carabiner` and
  `backup-2026-12-01-before-detail` of `DMC2` when they share a part with it; the old names stay as
  aliases.
- Each machine is written to a temporary folder, every old file is read back from it and compared
  with the original, and only when all are identical is it moved into place and listed in
  `migrated.json`. Otherwise the old files keep working as before.
- The old files are never changed, moved or deleted, so older rCAD builds still read them. `.bak`
  files and folders inside `machines/` are left alone too.
- `machine.json` (the saved settings) goes into the machine its model names, or the only machine, or a
  new machine.
- `tools.json` stays the tool library: a catalogue to add tools from. A machine's `tools` are the ones
  it has.

`rcad machine migrate --dry-run` shows what it would do; `RCAD_NO_MACHINE_MIGRATION=1` turns the
automatic migration off.

## In the editor

A Manufacture tab's *Machine* section has **Machines…**: the installed machines on the left (the
default one marked, revision, size, number of states), and the chosen one on the right:

- *Import machine file…*, *Export…* (one `.rcadmachine`), *Duplicate* (under a new id), *Delete…*
  (to `machines/.trash`), *Use in this setup*, *Make default*;
- identity (name, maker, notes), geometry (parts, travel, *Axes…* for the normal state and each
  state), the vise stations, the settings people change most (post, spindle rpm, power and its curve,
  load limits, feeds, rapids, max chamfer cut, spin-up, tool changer) with *Take from* the open setup,
  and the tools (number, stick-out, remove; *Add* the setup's tools, *Put in this setup*);
- *Save* writes `machine.json` (the revision goes up), *Revert* drops the edits.

![](screenshots/machine-manager.png)

## Command line

    rcad machine list [--json]
    rcad machine show DMC2
    rcad machine export DMC2 dmc2.rcadmachine
    rcad machine import dmc2.rcadmachine [--id "DMC2 copy"] [--replace]
    rcad machine duplicate DMC2 "DMC2 test" [--name NAME]
    rcad machine rename DMC2 --name "DMC2 mill" --maker "Jonas" --notes "…"
    rcad machine delete "DMC2 test"
    rcad machine migrate [--dry-run]

## MCP (`cam_machine`)

```json
{"tool": "cam_machine", "args": {"list": true}}
{"tool": "cam_machine", "args": {"name": "DMC2", "export": "out/dmc2.rcadmachine"}}
{"tool": "cam_machine", "args": {"import": "dmc2.rcadmachine", "id": "DMC2 copy"}}
{"tool": "cam_machine", "args": {"name": "DMC2", "cam": 0, "take_settings": true, "take_tools": true}}
```

`take_settings` keeps that setup's machine settings in the machine file; `take_tools` adds its tools
(a tool of the same number and name is replaced).

## Sync between computers

Machines are installed per computer. A computer paired with the rCAD server (netdash's receiver, the
same pairing as for documents) syncs them with *Sync with <server>* in the machine manager,
`rcad machine sync`, or `cam_machine {"sync": true}`:

- a machine only here is sent; one only on the server is installed;
- one changed on one side since the last sync goes to the other (`machines/.sync.json` keeps, per
  server, the local export's sha256 and the server's etag from the last sync);
- one changed on both keeps this computer's and installs the server's beside it as
  `<id> (<server>)`, on this computer only. The next change made here goes up as usual;
- nothing is deleted by a sync. A machine deleted here comes back from the server.

The server keeps each machine as `<first projects folder>/.rcad-machines/<id>.rcadmachine` (hidden from
the projects): `GET /api/machines`, `GET /api/machines/<id>` (ETag = sha256), `PUT /api/machines/<id>`
with `If-Match` (412 when it changed since) or `If-None-Match: *`. `rcad serve` checks every file it
takes: a machine file of that id, under 64 MB, every mesh matching its hash. netdash's receiver passes
these routes on to `rcad serve` (its `--serve-url`) and says `"machines": true` in its ping.

## Privacy

An export leaves out the settings' model reference (the file is the machine) and replaces this
computer's home folder in any text with `~`; strings that look like a token or key are removed.
`remote.json`, tokens and the user's tool library are never part of a machine.
