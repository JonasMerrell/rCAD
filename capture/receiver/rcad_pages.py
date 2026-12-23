"""The phone viewer's pages, kept: which page belongs to a tab as it is now, the pages on disk, the
script every page carries, and building ahead after a save.

Used by rcad_projects.py (installed next to it). Standard library only.

**The key.** A page is kept under a key of what the tab is made from (`DocIndex.tab_digest`): the
tab itself and everything it refers to, but not the document's other tabs, so a save that only
changed another tab still finds its page. What counts, by kind:

    studio      the Part Studio, and the ones its Derived features bring parts in from
    assembly    the assembly, its sub-assemblies, and the Part Studios of all their instances
    drawing     the drawing, and the Part Studios and assemblies of its views and BOM table
    cam         every Manufacture tab (setups follow each other by name), their Part Studios, the
                document's machine copies, and this computer's machines and tool library
    simulation  the study and its Part Studio
    pcb         the board, the firmware files it runs, and the assemblies its parts are linked to

References are found by looking through the whole tab for the names rCAD gives them (`studio`,
`assembly`, `sub`), wherever they are, so a new kind of reference with those names counts by itself;
a top-level part of the document this file doesn't know counts for every tab. Left out because no page
shows them: notes (the app draws the pins), the viewport's view filter, which tab is active, the tab
order and saved versions. A document that can't be taken apart like this is keyed by its whole content.
A wrong hit is worse than a miss: when in doubt, add it to the key.
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import threading
import time

# the lists of tabs in a workspace file, by the kind the phone asks for
TAB_LISTS = {"studio": "studios", "assembly": "assemblies", "cam": "cams", "drawing": "drawings", "simulation": "simulations", "pcb": "pcbs"}
# top-level parts of a document that no page shows, or that only some do (machines)
NOT_SHOWN = {"active", "versions", "tab_order", "machines"}
# pages used least recently go first when the cache is over this, and any not used for so long
CACHE_LIMIT = 1 << 30
CACHE_KEEP_DAYS = 60
PAGE_FILE = re.compile(r"([0-9a-f]{24})\.")


def digest(*parts):
    h = hashlib.sha256()
    for p in parts:
        h.update(p if isinstance(p, bytes) else str(p).encode())
        h.update(b"\0")
    return h.hexdigest()


def _dump(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":")).encode()


def _index(v):
    return v if isinstance(v, int) and not isinstance(v, bool) and v >= 0 else None


def references(v, out=None, files=None):
    """The (kind, index) of every tab `v` (a tab, or part of one) names, and in `files` the firmware
    files it names. Where rCAD keeps a sub-assembly or an assembly, the Part Studio number beside it
    means nothing."""
    out = set() if out is None else out
    todo = [v]
    while todo:
        v = todo.pop()
        if isinstance(v, list):
            todo.extend(x for x in v if isinstance(x, (dict, list)))
        elif isinstance(v, dict):
            asm = [i for i in (_index(v.get("assembly")), _index(v.get("sub"))) if i is not None]
            out.update(("assembly", i) for i in asm)
            if not asm and _index(v.get("studio")) is not None:
                out.add(("studio", v["studio"]))
            fw = v.get("firmware")
            if files is not None and isinstance(fw, str) and fw.strip():
                files.add(fw.strip())
            todo.extend(x for x in v.values() if isinstance(x, (dict, list)))
    return out


def shown_studio(studio):
    """A Part Studio without what doesn't change its page: as src/build_cache.rs `keyed` has it, no
    notes or view filter, and sketch frames to 1e-9 (each build writes them back, now and then a bit
    off in the last digit)."""
    doc = studio.get("doc")
    if not isinstance(doc, dict):
        return studio
    doc = {k: v for k, v in doc.items() if k not in ("notes", "view")}
    feats = doc.get("features")
    if isinstance(feats, list):
        doc["features"] = [_rounded(f) for f in feats]
    return dict(studio, doc=doc)


def _rounded(f):
    op = f.get("op") if isinstance(f, dict) else None
    if not isinstance(op, dict) or op.get("type") != "sketch" or not isinstance(op.get("frame"), dict):
        return f
    num = lambda x: round(x, 9) + 0.0 if isinstance(x, (int, float)) and not isinstance(x, bool) else x
    frame = {k: [num(x) for x in v] if isinstance(v, list) else v for k, v in op["frame"].items()}
    return dict(f, op=dict(op, frame=frame))


class DocIndex:
    """A document taken apart for its tabs' keys: a digest of each tab, and what each refers to."""

    def __init__(self, raw=None, ws=None):
        """From the file's bytes, or from the document already read (`ws`)."""
        self.tabs = {}  # (kind, index) -> digest
        self.refs = {}  # (kind, index) -> tabs it refers to
        self.files = {}  # (kind, index) -> files it reads
        self.whole = None  # every tab's key when the document can't be taken apart
        if ws is None:
            try:
                ws = json.loads(raw)
            except ValueError:
                ws = None
        if not isinstance(ws, dict) or not isinstance(ws.get("studios"), list) or any(
                not isinstance(ws.get(n, []), (list, type(None))) or any(not isinstance(t, dict) for t in ws.get(n) or []) for n in TAB_LISTS.values()):
            self.whole = digest(raw if raw is not None else _dump(ws))  # an old single Part Studio document, or not one of ours
            return
        lists = set(TAB_LISTS.values())
        self.rest = digest(_dump({k: v for k, v in ws.items() if k not in lists and k not in NOT_SHOWN}))
        self.machines = digest(_dump(ws.get("machines")))
        for kind, name in TAB_LISTS.items():
            for i, t in enumerate(ws.get(name) or []):
                files = set()
                refs = references(t, files=files)
                bom = t.get("bom")
                if kind == "drawing" and isinstance(bom, list) and bom and _index(bom[0]) is not None:
                    refs.add(("assembly", bom[0]))
                self.tabs[kind, i] = digest(_dump(shown_studio(t) if kind == "studio" else t))
                self.refs[kind, i] = refs
                self.files[kind, i] = files

    def needs(self, kind, index):
        """Every tab the page of this one is made from, itself included (some may not exist)."""
        todo, seen = [(kind, index)], set()
        while todo:
            t = todo.pop()
            if t in seen:
                continue
            seen.add(t)
            todo.extend(self.refs.get(t, ()))
            if t[0] == "cam":
                # setups name each other (what they start from, are cut with, make jaws for)
                todo.extend(x for x in self.tabs if x[0] == "cam")
        return seen

    def tab_digest(self, kind, index, file_digest=None, machines_digest=None):
        """A digest of all a tab's page is made from. `file_digest(path)` gives that of a file a tab
        reads, `machines_digest()` that of this computer's machines and tools."""
        if self.whole:
            return digest(self.whole, kind, index)
        parts = [self.rest, kind, index]
        for t in sorted(self.needs(kind, index)):
            parts += [t[0], t[1], self.tabs.get(t, "none")]
            parts += [file_digest(f) if file_digest else f for f in sorted(self.files.get(t, ()))]
        if kind == "cam":
            parts += [self.machines, machines_digest() if machines_digest else ""]
        return digest(*parts)


class Indexes:
    """`DocIndex` of each document, kept while its file stays the same, and digests of other files."""

    def __init__(self):
        self.docs = {}  # path -> (stat, DocIndex)
        self.hashes = {}  # path -> (stat, sha256)
        self.lock = threading.Lock()

    @staticmethod
    def stamp(st):
        return st.st_ino, st.st_mtime_ns, st.st_size

    def remember(self, path, st, ws):
        """Take the document apart as it was just read (by `Projects.info`): it is read once for both."""
        ix = DocIndex(ws=ws)
        if ix.whole is None:
            with self.lock:
                self._keep(path, st, ix)

    def _keep(self, path, st, ix):
        self.docs.pop(path, None)
        self.docs[path] = (self.stamp(st), ix)
        while len(self.docs) > 64:
            self.docs.pop(next(iter(self.docs)))

    def doc(self, path):
        with self.lock:
            hit = self.docs.get(path)
            if hit and hit[0] == self.stamp(os.stat(path)):
                return hit[1]
            with open(path, "rb") as f:
                st = os.fstat(f.fileno())
                ix = DocIndex(f.read())
            self._keep(path, st, ix)
            return ix

    def file(self, path):
        try:
            st = self.stamp(os.stat(path))
            hit = self.hashes.get(path)
            if hit and hit[0] == st:
                return hit[1]
            h = hashlib.sha256()
            with open(path, "rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
        except OSError:
            return "gone"
        self.hashes[path] = (st, h.hexdigest())
        return h.hexdigest()

    def machines(self):
        """This computer's machines, tool library and saved machine settings (rCAD's config folder)."""
        base = os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")
        base = os.path.join(base, "cad-rust-app")
        found = [os.path.join(base, n) for n in ("tools.json", "machine.json")]
        for d, dirs, names in os.walk(os.path.join(base, "machines")):
            dirs[:] = sorted(x for x in dirs if not x.startswith("."))
            found += [os.path.join(d, n) for n in sorted(names)]
        return digest(*(x for p in found for x in (os.path.relpath(p, base), self.file(p))))

    def tab(self, path, kind, index):
        folder = os.path.dirname(path)
        return self.doc(path).tab_digest(kind, index, lambda f: self.file(os.path.join(folder, f)), self.machines)


class RcadVersion:
    """What an rcad program is, for the key: its version. The build cache names its entries the same way,
    so a nightly build of the same version would show the same geometry; a page made by another build
    is made again quietly (`build`), without holding anyone up."""

    def __init__(self):
        self.seen = {}

    def of(self, rcad):
        """(version, build)"""
        try:
            st = os.stat(rcad)
        except (OSError, TypeError):
            return "", ""
        build = f"{st.st_mtime_ns}-{st.st_size}"
        if self.seen.get(rcad, ("",))[0] != build:
            try:
                out = subprocess.run([rcad, "--version"], capture_output=True, text=True, timeout=20, stdin=subprocess.DEVNULL).stdout
            except (OSError, subprocess.SubprocessError):
                out = ""
            m = re.search(r"\d+\.\d+\.\d+", out)
            self.seen[rcad] = (build, m.group(0) if m else build)
        return self.seen[rcad][1], build


class Slots:
    """For each tab the phone has looked at: its newest page (shown while a newer one is made), when
    it was made, how long that took, and when the phone last asked for it. One small file each, so
    they outlive the service."""

    def __init__(self, folder):
        self.folder = os.path.join(folder, "slots")
        self.lock = threading.Lock()
        self.slots = None

    def _name(self, path, sel):
        return digest(path, sel)[:24]

    def _all(self):
        if self.slots is None:
            self.slots = {}
            try:
                names = os.listdir(self.folder)
            except OSError:
                names = []
            for n in names:
                try:
                    with open(os.path.join(self.folder, n)) as f:
                        s = json.load(f)
                    if n.endswith(".json") and isinstance(s, dict) and isinstance(s.get("path"), str):
                        self.slots[n[:-5]] = s
                except (OSError, ValueError):
                    pass
        return self.slots

    def get(self, path, sel):
        with self.lock:
            return dict(self._all().get(self._name(path, sel)) or {})

    def put(self, path, sel, **changes):
        with self.lock:
            name = self._name(path, sel)
            s = dict(self._all().get(name) or {}, path=path, sel=sel, **changes)
            self.slots[name] = s
            try:
                os.makedirs(self.folder, exist_ok=True)
                tmp = os.path.join(self.folder, name + ".tmp")
                with open(tmp, "w") as f:
                    json.dump(s, f)
                os.replace(tmp, os.path.join(self.folder, name + ".json"))
            except OSError:
                pass
            return dict(s)

    def viewed(self, since):
        """The tabs looked at since then, latest first."""
        with self.lock:
            return sorted((dict(s) for s in self._all().values() if s.get("viewed", 0) >= since), key=lambda s: -s["viewed"])

    def forget(self, before, have):
        """Drop tabs not looked at since `before` whose page is gone (`have(key)` false)."""
        with self.lock:
            for name, s in list(self._all().items()):
                if s.get("viewed", 0) < before and not have(s.get("key")):
                    del self.slots[name]
                    try:
                        os.unlink(os.path.join(self.folder, name + ".json"))
                    except OSError:
                        pass


def used(out):
    """Note that a page was used now (its tree file's time; the page's own is when it was made)."""
    try:
        os.utime(out[:-5] + ".tree.json")
    except OSError:
        pass


def prune(folder, keep=(), limit=None, days=CACHE_KEEP_DAYS):
    """Delete the pages not used for `days`, then the least recently used while the rest take more
    than `limit` bytes. `keep`: keys that stay (just made, being made)."""
    limit = CACHE_LIMIT if limit is None else limit
    pages = {}  # key -> [last used, bytes, files]
    try:
        names = os.listdir(folder)
    except OSError:
        return
    for n in names:
        m = PAGE_FILE.match(n)
        if not m:
            continue
        p = os.path.join(folder, n)
        try:
            st = os.stat(p)
        except OSError:
            continue
        e = pages.setdefault(m.group(1), [0, 0, []])
        e[0] = max(e[0], st.st_mtime)
        e[1] += st.st_size
        e[2].append(p)
    total = sum(e[1] for e in pages.values())
    old = time.time() - days * 86400
    for key, (last, size, files) in sorted(pages.items(), key=lambda kv: kv[1][0]):
        if key in keep or (last >= old and total <= limit):
            continue
        for p in files:
            try:
                os.unlink(p)
            except OSError:
                pass
        total -= size


def low_priority():
    """A command prefix that runs a program only on time nobody else wants."""
    pre = []
    if shutil.which("nice"):
        pre += ["nice", "-n", "19"]
    if shutil.which("ionice"):
        pre += ["ionice", "-c", "3"]
    return pre


# ---------------------------------------------------------------- building ahead


class Ahead(threading.Thread):
    """Makes the page of the tabs the phone looked at last once their document has been saved, so it is
    there when the phone asks. It looks at the files themselves, so any way of saving counts: the
    editor, an agent, a chat, git. One page at a time, on idle CPU time, `QUIET` seconds after the last
    save (agents save often), stopped when another save makes it out of date before anyone asked."""

    POLL = 3
    QUIET = 12
    # saves that never pause this long: build anyway once a page has been out of date for so long
    PATIENCE = 180
    DAYS = 7
    TABS = 12
    TABS_PER_DOC = 3
    # a page that takes this long (an FEA solve, say) waits until someone asks
    MAX_SECS = 900
    # after a build, leave the tab alone for this many times as long as it took, REST_MAX seconds at most
    REST = 3
    REST_MAX = 600

    def __init__(self, projects):
        super().__init__(daemon=True, name="pages-ahead")
        self.projects = projects
        self.missing = {}  # (path, sel) -> since when its page has been out of date
        self.finished = {}  # (path, sel) -> (when, how long it took)
        self.stop = threading.Event()

    def run(self):
        while not self.stop.wait(self.POLL):
            try:
                self.step()
            except Exception as e:  # a document half written, a folder gone: next time
                print(f"pages ahead: {type(e).__name__}: {e}", flush=True)

    def tabs(self):
        """The tabs worth keeping ready."""
        out, per = [], {}
        for s in self.projects.slots.viewed(time.time() - self.DAYS * 86400):
            if per.get(s["path"], 0) < self.TABS_PER_DOC and len(out) < self.TABS:
                per[s["path"]] = per.get(s["path"], 0) + 1
                out.append(s)
        return out

    def step(self):
        """Build the first page that is due; True if one was."""
        now = time.time()
        due, again = [], []
        for s in self.tabs():
            t = (s["path"], s["sel"])
            try:
                quiet = now - os.stat(s["path"]).st_mtime
                if quiet < self.QUIET and t not in self.missing:
                    self.missing[t] = now  # just saved: its key is worked out when the saves pause
                    continue
                if quiet < self.QUIET and now - self.missing[t] < self.PATIENCE:
                    continue
                state, build = self.projects.page_due(s)
            except (OSError, ValueError, KeyError, TypeError):
                continue
            if state == "current":
                self.missing.pop(t, None)
                continue
            if state == "refresh":
                again.append((s, build))
                continue
            if state != "missing":
                continue
            self.missing.setdefault(t, now)
            due.append((s, build))
        for s, build in due + again:
            when, took = self.finished.get((s["path"], s["sel"]), (0, 0))
            if max(took, s.get("secs") or 0) > self.MAX_SECS or now - when < min(self.REST * took, self.REST_MAX):
                continue
            if self.projects.someone_waits():
                return False
            t0 = time.time()
            build()
            self.finished[s["path"], s["sel"]] = (time.time(), time.time() - t0)
            return True
        return False


# ---------------------------------------------------------------- the script in every page

# Added to each page when it is made. It asks the service whether the page is still the tab as it is
# now (the page itself may come from the cache here or on the phone), says so when it isn't, and swaps
# the new one in when it is ready, with the camera where it was. While the page is out of date no note
# can be placed on it: the spot would be one on the old model.
PAGE_JS = r"""
(() => {
'use strict';
const KEY = '__KEY__', MADE = __MADE__ * 1000;
const q = new URLSearchParams(location.search);
// saved or shown somewhere else: nothing to ask
if (!/^https?:$/.test(location.protocol) || !/\/api\/doc\/[^/]+\/view$/.test(location.pathname)) return;
const sel = [...q].filter(([k]) => !['t', 'app', 'top', 'bottom', 'have'].includes(k)).map(([k, v]) => k + '=' + encodeURIComponent(v)).join('&');
const slot = 'rcad-view ' + location.pathname + ' ' + sel;
const kept = () => { try { return JSON.parse(sessionStorage.getItem(slot)) || {}; } catch (e) { return {}; } };
const keep = v => { try { sessionStorage.setItem(slot, JSON.stringify(Object.assign(kept(), v))); } catch (e) {} };
const swapped = q.has('have');

// ---- the camera, kept in this session only
let look = null;
if (window.THREE && THREE.OrbitControls) {
  const Orbit = THREE.OrbitControls;
  THREE.OrbitControls = function (camera, el) {
    const c = new Orbit(camera, el), update = c.update;
    let first = true;
    // the page's own first look at the model (its fit) is where the kept camera goes in
    c.update = function () {
      const s = first && kept().cam;
      first = false;
      if (s) { camera.position.fromArray(s.p); c.target.fromArray(s.t); camera.zoom = s.z; camera.updateProjectionMatrix(); }
      return update.apply(c, arguments);
    };
    look = () => ({ p: camera.position.toArray(), t: c.target.toArray(), z: camera.zoom });
    return c;
  };
  THREE.OrbitControls.prototype = Orbit.prototype;
} else if (typeof fitS !== 'undefined' && document.querySelector('#sheet > svg')) {
  // a drawing sheet: its zoom and place
  look = () => ({ s, x, y, w: innerWidth, h: innerHeight });
  const c = kept().cam;
  if (c && c.w === innerWidth && c.h === innerHeight) { s = c.s; x = c.x; y = c.y; apply(); }
} else if (typeof fitS === 'undefined') {
  look = () => ({ scroll: scrollY });
  addEventListener('load', () => { const c = kept().cam; if (c && c.scroll) scrollTo(0, c.scroll); });
}
const save = () => { if (look) try { keep({ cam: look() }); } catch (e) {} };
addEventListener('pagehide', save);

// ---- what the app asks of the page: notes wait for a current one, pins come back after a swap
let state = 'checking', wantNote = swapped && !!kept().note, api = null, setMode = null;
const noteMode = () => {
  if (!wantNote || !setMode) return;
  if (state === 'current') setMode('note'); else { setMode(null); show(); }
};
function wrap(a) {
  api = a;
  if (!a || !a.setMode || !a.pins) return;
  setMode = a.setMode;
  const pins = a.pins;
  a.setMode = m => {
    wantNote = m === 'note';
    keep({ note: wantNote });
    if (!wantNote) { setMode(m); show(); return; }
    if (state === 'current') state = 'checking';  // it may have moved on since the last look
    noteMode();
    check();
  };
  a.pins = list => { keep({ pins: list }); pins(list); };
}
Object.defineProperty(window, 'rcadApp', { configurable: true, get: () => api, set: wrap });
const drawn = setInterval(() => {
  if (document.readyState === 'loading' || document.getElementById('loading')) return;
  clearInterval(drawn);
  if (swapped && api && api.pins && kept().pins) api.pins(kept().pins);
  noteMode();
}, 100);

// ---- the line that says what this page is
let pill = null, info = {}, auto = true, held = false, fingers = 0, slow = false;
const at = ms => {
  const d = new Date(ms), t = d.toTimeString().slice(0, 5);
  return d.toDateString() === new Date().toDateString() ? t : d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' }) + ' ' + t;
};
function show() {
  const from = 'view from ' + at(MADE);
  let text = '', tone = '', tap = null;
  if (state === 'checking' && slow) text = 'Checking for changes · ' + from;
  else if (state === 'building') text = (wantNote ? 'Updating · place the note when it is done' : 'Updating · ' + from);
  else if (state === 'ready') {
    text = (auto || wantNote) && !held ? 'Updating · ' + from : 'Changed since · tap to show the new version';
    tap = swap;
  } else if (state === 'failed') {
    text = 'Couldn’t rebuild it: ' + String(info.error || 'unknown error').slice(0, 160) + ' · ' + from + ' · tap to try again';
    tone = 'bad'; tap = () => check(true);
  } else if (state === 'gone') { text = 'This tab is no longer in the document · ' + from; tone = 'bad'; }
  else if (state === 'offline') { text = 'Can’t reach the computer · ' + from + ', may be out of date'; tone = 'bad'; tap = () => check(); }
  if (!text) { if (pill) pill.hidden = true; return; }
  if (!pill) {
    const css = document.createElement('style');
    css.textContent = '#rcad-old{position:fixed;left:12px;top:calc(var(--app-top,0px) + 54px);z-index:9999;max-width:min(100vw - 88px,460px);box-sizing:border-box;'
      + 'padding:7px 14px;border-radius:16px;border:0;font:13px/1.35 system-ui,sans-serif;text-align:left;color:#fff;background:#8a5a00;box-shadow:0 1px 6px rgba(0,0,0,.3)}'
      + '#rcad-old[hidden]{display:none}#rcad-old.bad{background:#a32a2a}'
      + '#rcad-old.busy::before{content:"";display:inline-block;width:8px;height:8px;margin-right:7px;border-radius:50%;background:#fff;opacity:.7}';  // (not animated: that redraws the whole view all the time)
    document.head.appendChild(css);
    pill = document.createElement('button');
    pill.id = 'rcad-old'; pill.type = 'button'; pill.setAttribute('role', 'status');
    (document.body || document.documentElement).appendChild(pill);
  }
  pill.textContent = text;
  pill.className = tone + (state === 'building' || state === 'checking' || (state === 'ready' && (auto || wantNote) && !held) ? ' busy' : '');
  pill.onclick = tap;
  pill.hidden = false;
}

// ---- asking, and swapping the new page in
let timer = 0, asking = false, asked = 0, polls = 0;
function swap() {
  save();
  const u = new URL(location.href);
  u.searchParams.set('have', KEY);
  location.replace(u);
}
const swapSoon = () => { if (state === 'ready' && (auto || wantNote) && !held && !fingers) swap(); };
async function check(retry) {
  clearTimeout(timer);
  if (asking) return;
  asking = true;
  const stop = new AbortController(), late = setTimeout(() => stop.abort(), 8000),
    lag = setTimeout(() => { slow = true; show(); }, 700);
  try {
    const r = await fetch(location.pathname + '/state?' + (sel ? sel + '&' : '') + 'have=' + KEY + (retry ? '&retry=1' : ''),
      { headers: { Authorization: 'Bearer ' + (q.get('t') || '') }, cache: 'no-store', signal: stop.signal });
    if (!r.ok) throw new Error(r.status);
    info = await r.json();
    state = info.state;
  } catch (e) { state = 'offline'; }
  clearTimeout(late);
  clearTimeout(lag);
  slow = false;
  asking = false;
  asked = Date.now();
  show();
  noteMode();
  if (state === 'current') { auto = false; polls = 0; }
  polls++;
  // (a page swapped in that is out of date already: don't chase a document being saved over and over)
  if (state === 'ready' && auto && swapped && q.get('have') === KEY) setTimeout(swapSoon, 5000); else swapSoon();
  if (!document.hidden) timer = setTimeout(check, state === 'building' ? (polls < 15 ? 700 : 2000) : state === 'offline' ? 4000 : 20000);
}
addEventListener('pointerdown', () => { fingers++; }, true);
for (const e of ['pointerup', 'pointercancel']) addEventListener(e, () => { fingers = Math.max(0, fingers - 1); setTimeout(swapSoon, 300); }, true);
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { save(); clearTimeout(timer); return; }
  fingers = 0;
  // back after a while: show what there is now, rather than ask
  if (Date.now() - asked > 60000) auto = true;
  check();
});
// for the app: the page's key goes with a note placed on it; hold() while something is drawn over it
window.rcadPage = { key: KEY, state: () => state, check: () => check(), hold(on) { held = !!on; show(); swapSoon(); } };
check();
})();
"""


def with_script(html, key, made):
    """A page with `PAGE_JS` in it: right after three.js's OrbitControls where there is one (to keep
    the camera, the script must come before the page's own), else at the end."""
    js = "<script>" + PAGE_JS.replace("__KEY__", key).replace("__MADE__", str(int(made))) + "</script>"
    m = re.search(r'<script src="[^"<>]*OrbitControls[^"<>]*"></script>', html)
    at = m.end() if m else html.rfind("</body>")
    if at < 0:
        at = len(html)
    return html[:at] + js + html[at:]
