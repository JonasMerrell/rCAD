#!/usr/bin/env python3
"""Times what rCAD's kernel makes people (and agents) wait for, from a cold start: opening a document
(building its Part Studios), checking an assembly for interference and exporting it as STEP.

    tools/bench/kernel_bench.py --rcad target/release/rcad model.json            # 3 runs, a table
    tools/bench/kernel_bench.py --rcad old/rcad --rcad new/rcad model.json       # before and after, alternating
    tools/bench/kernel_bench.py --profile model.json                             # where the time goes (1 run)
    tools/bench/kernel_bench.py --script build.json                              # any `rcad run` script, per tool

Every run starts a new process with every cache off (RCAD_NO_BUILD_CACHE), works on a copy in a temporary
folder and saves nothing. The results themselves are compared as well: part volumes, areas, face and edge
counts, interference pairs and STEP entities must be the same in every run, or it says what differs.
"""
import argparse, collections, json, os, re, statistics as st, subprocess, sys, tempfile, time


def run(rcad, script, cwd, env, profile):
    """Run a script, returning ([(tool, seconds, result)], stderr). A step's time is from the previous line to its own."""
    p = os.path.join(cwd, "bench-script.json")
    json.dump(script, open(p, "w"))
    err = open(os.path.join(cwd, "stderr.txt"), "w+")
    t = time.monotonic()
    pr = subprocess.Popen([rcad, "run", p], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=err, text=True)
    out = []
    for line in pr.stdout:
        now = time.monotonic()
        try:
            v = json.loads(line)
        except ValueError:
            continue
        out.append((v.get("tool", "?"), now - t, v))
        t = now
    pr.wait()
    err.seek(0)
    return out, err.read()


def model_script(path, no_step, no_interference):
    doc = json.load(open(path))
    asms = doc.get("assemblies", []) if isinstance(doc, dict) else []
    s = [("open", {"tool": "open_document", "args": {"path": path}})]
    if asms:
        # assembly_info builds the Part Studios the assembly uses; the first one is timed as building
        s.append(("build for assembly", {"tool": "assembly_info", "args": {"assembly": 0}}))
        if not no_interference:
            s.append(("interference 1", {"tool": "assembly_info", "args": {"assembly": 0, "interference": True}}))
            s.append(("interference again", {"tool": "assembly_info", "args": {"assembly": 0, "interference": True}}))
        if not no_step:
            s.append(("STEP assembly", {"tool": "export", "args": {"format": "step", "assembly": 0, "path": "asm.step"}}))
    elif not no_step:
        s.append(("STEP", {"tool": "export", "args": {"format": "step", "path": "asm.step"}}))
    return s


def result_of(name, v, cwd):
    """What a step produced, without what may differ from run to run."""
    r = v.get("result", v)
    keep = {}
    if isinstance(r, dict):
        for k in ("parts", "errors", "interference", "new_errors", "error"):
            if k in r:
                keep[k] = r[k]
    if name.startswith("STEP"):
        t = open(os.path.join(cwd, "asm.step")).read()
        keep["step"] = {k: len(re.findall(k + r"\(", t)) for k in ("MANIFOLD_SOLID_BREP", "ADVANCED_FACE", "EDGE_CURVE", "PRODUCT")}
        keep["step_mb"] = round(len(t) / 1e6, 1)
    return keep


def profile_table(err):
    rows, total = [], collections.Counter()
    ipc = collections.Counter()
    for l in err.splitlines():
        if l.startswith("[ipc]"):
            _, way, n, _, s, _ = l.split()
            ipc[way + " s"] += float(s)
            ipc[way + " MB"] += int(n) / 1e6
            continue
        m = re.match(r"\[time\] (\S+) (.+?) ([\d.]+) (-?[\d.]+) \| ?(.*)", l)
        if not m:
            continue
        kind, what, wall, cpu, parts = m[1], m[2], float(m[3]), float(m[4]), m[5]
        d = {}
        for x in parts.split():
            k, v = x.rsplit("=", 1)
            d[k] = float(v.split("/")[0])
        rows.append((kind, what, wall, cpu, parts))
        for k, v in d.items():
            total[(kind, k)] += v
        total[(kind, "wall")] += wall
        total[(kind, "cpu")] += cpu
    return rows, total, ipc


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("files", nargs="+")
    a.add_argument("--rcad", action="append", help="program(s) to time (default: rcad on PATH)")
    a.add_argument("-n", type=int, default=3)
    a.add_argument("--script", action="store_true", help="the files are `rcad run` scripts, timed per tool")
    a.add_argument("--profile", action="store_true")
    a.add_argument("--no-step", action="store_true")
    a.add_argument("--no-interference", action="store_true")
    a.add_argument("--top", type=int, default=25)
    a.add_argument("--json", help="write every time here")
    o = a.parse_args()
    env = dict(os.environ, RCAD_NO_BUILD_CACHE="1", RCAD_KERNEL_TIMEOUT="3600")
    if o.profile:
        env["CAD_TIME"] = "1"
        o.n = 1
    bins = [os.path.abspath(b) if os.sep in b else b for b in o.rcad or ["rcad"]]
    every = []
    for f in o.files:
        f = os.path.abspath(f)
        times, seen = collections.defaultdict(list), {}
        for i in range(o.n):
            for b in bins:
                with tempfile.TemporaryDirectory(prefix="rcad-bench-") as cwd:
                    load = os.getloadavg()[0]
                    if o.script:
                        steps = json.load(open(f))
                        names = [s["tool"] for s in steps]
                    else:
                        named = model_script(f, o.no_step, o.no_interference)
                        names, steps = [n for n, _ in named], [s for _, s in named]
                    out, err = run(b, steps, cwd, env, o.profile)
                    by = collections.Counter()
                    for (name, (tool, secs, v)) in zip(names, out):
                        by[name] += secs
                        if v.get("error"):
                            print(f"  ! {name}: {str(v['error'])[:200]}", file=sys.stderr)
                        if not o.script:
                            r = json.dumps(result_of(name, v, cwd), sort_keys=True)
                            if seen.setdefault(name, r) != r:
                                print(f"  ! {b}: {name} gives another result than the first run:\n    {seen[name][:600]}\n    {r[:600]}", file=sys.stderr)
                    if o.profile:
                        rows, total, ipc = profile_table(err)
                        rows.sort(key=lambda r: -r[2])
                        for r in rows[: o.top]:
                            print(f"{r[2]:8.2f} s  cpu {r[3]:7.1f}  {r[0]} {r[1]:28} {r[4][:170]}")
                        for kind in dict.fromkeys(k for k, _ in total):
                            t = {k: v for (g, k), v in total.items() if g == kind}
                            print(f"-- {kind}: wall {t.pop('wall'):.2f} s, cpu {t.pop('cpu'):.1f} s: " + ", ".join(f"{k} {v:.2f}" for k, v in sorted(t.items(), key=lambda x: -x[1]) if v >= 0.05))
                        print("-- ipc:", ", ".join(f"{k} {v:.2f}" for k, v in ipc.items()))
                    by["total"] = sum(by.values())
                    for k, s in by.items():
                        times[(b, k)].append(s)
                        every.append({"file": f, "rcad": b, "run": i, "step": k, "s": s, "load": load})
        print(f"\n{f} ({o.n} runs, cold; median [min-max] s)")
        keys = list(dict.fromkeys(k for _, k in times))
        for k in keys:
            cells = []
            for b in bins:
                v = times.get((b, k), [])
                cells.append(f"{st.median(v):8.2f} [{min(v):.2f}-{max(v):.2f}]" if v else "-")
            print(f"  {k:22}" + "   ".join(f"{c:28}" for c in cells))
        sys.stdout.flush()
    if o.json:
        json.dump(every, open(o.json, "w"), indent=1)


main()
