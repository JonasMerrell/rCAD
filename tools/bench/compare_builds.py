#!/usr/bin/env python3
"""Checks that two builds of rCAD make the same geometry: builds every Part Studio of each document with
both (cold), and compares what the kernel returned: feature errors, each part's volume, area, box, faces
with their names, edges, mesh sizes, issues and references; then interference and STEP of its assemblies.

    tools/bench/compare_builds.py --a old/rcad --b new/rcad doc.json ...

Numbers may differ by --tol (relative, default 1e-9); every difference beyond it is listed. Documents
(or `rcad run` scripts) are opened as copies in a temporary folder.
"""
import argparse, gzip, hashlib, json, os, re, shutil, struct, subprocess, sys, tempfile


def entry(path):
    b = gzip.open(path).read()
    n = struct.unpack_from("<Q", b, 16)[0]
    r = json.loads(b[24 : 24 + n])
    # the arrays after it: per body positions, normals, indices, triangle faces, edge points
    at = 24 + n
    for body in r["bodies"]:
        sizes = []
        for _ in range(4):
            k = struct.unpack_from("<Q", b, at)[0]
            sizes.append(k)
            at += 8 + 4 * k
        for e in body["edges"]:
            k = struct.unpack_from("<Q", b, at)[0]
            e["pts"] = k
            at += 8 + 12 * k
        # OCCT's parallel booleans order edges differently from run to run
        body["edges"].sort(key=lambda e: [round(x, 4) for x in e["mid"]] + [round(e["length"], 4)])
        body["mesh"] = sizes
        body.pop("serial", None)
    return r


def build(rcad, doc, no_asm):
    d = json.load(open(doc))
    ws = isinstance(d, dict) and "studios" in d
    n = len(d["studios"]) if ws else 1
    asms = range(len(d.get("assemblies", []))) if ws and not no_asm else []
    out = {}
    with tempfile.TemporaryDirectory(prefix="rcad-cmp-") as cwd:
        shutil.copy(doc, os.path.join(cwd, "doc.json"))
        steps = [{"tool": "open_document", "args": {"path": os.path.join(cwd, "doc.json")}}]
        steps += [{"tool": "switch_part_studio", "args": {"index": i}} for i in range(n)] if n > 1 else []
        if isinstance(d, list):
            # an `rcad run` script: its own steps, without those that only write files
            steps = [x for x in d if not x["tool"].startswith(("render", "export", "save", "simulate", "solve", "verify"))]
        for i in asms:
            steps.append({"tool": "assembly_info", "args": {"assembly": i, "interference": True}})
            steps.append({"tool": "export", "args": {"format": "step", "assembly": i, "path": f"asm{i}.step"}})
        steps.append({"tool": "save_document", "args": {"path": "saved.json"}})
        json.dump(steps, open(os.path.join(cwd, "s.json"), "w"))
        env = dict(os.environ, RCAD_BUILD_CACHE=os.path.join(cwd, "cache"), RCAD_KERNEL_TIMEOUT="3600")
        p = subprocess.run([rcad, "run", "s.json"], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        for l in p.stdout.splitlines():
            try:
                v = json.loads(l)
            except ValueError:
                continue
            r = v.get("result") or {}
            if v.get("error"):
                out.setdefault("tool errors", []).append(str(v["error"])[:300])
            if isinstance(r, dict) and "interference_unchecked" in r:
                out.setdefault("unchecked", []).append(r["interference_unchecked"])
            if isinstance(r, dict) and "interference" in r:
                out[f"interference {len([k for k in out if k.startswith('interference')])}"] = r["interference"]
        res = []
        c = os.path.join(cwd, "cache")
        for f in sorted(os.listdir(c)) if os.path.isdir(c) else []:
            if f.endswith(".part.gz"):
                res.append(entry(os.path.join(c, f)))
        # a studio's build is stored under each key it had: the same ones once, in an order both builds share
        uniq = {json.dumps(r, sort_keys=True): r for r in res}
        res = sorted(uniq.values(), key=lambda r: json.dumps([r["features"], sorted(r["frames"]), len(r["bodies"]), [round(b["volume"], 1) for b in r["bodies"]]]))
        out["studios"] = res
        for i in asms:
            f = os.path.join(cwd, f"asm{i}.step")
            if os.path.exists(f):
                # without the header's time stamp
                t = re.sub(r"FILE_NAME\(.*?\);", "", open(f).read(), flags=re.S)
                out[f"step {i}"] = {k: len(re.findall(r"\b" + k + r"\(", t)) for k in ("MANIFOLD_SOLID_BREP", "ADVANCED_FACE", "EDGE_CURVE", "VERTEX_POINT", "PRODUCT")}
        try:
            out["saved"] = json.load(open(os.path.join(cwd, "saved.json")))
            for x in out["saved"].get("pcbs", []):
                x.pop("uid", None)
        except OSError:
            pass
    return out


def kept(rcad, doc, no_asm, keep):
    """`build`, from the results an earlier run kept when there are any."""
    if not keep:
        return build(rcad, doc, no_asm)
    st = os.stat(rcad)
    key = hashlib.sha256(json.dumps([rcad, st.st_size, st.st_mtime, no_asm]).encode() + open(doc, "rb").read()).hexdigest()[:24]
    f = os.path.join(keep, key + ".json.gz")
    if not os.path.exists(f):
        os.makedirs(keep, exist_ok=True)
        r = build(rcad, doc, no_asm)
        with gzip.open(f, "wt") as g:
            json.dump(r, g)
    return json.load(gzip.open(f, "rt"))


def same_order(a, b):
    """Puts each part's faces in an order of their own in both, where the builds list them differently:
    returns how many parts that was."""
    n = 0
    key = lambda f: [round(x, 3) for x in f["center"]] + [round(f["area"], 2)]
    for x, y in zip(a["studios"], b["studios"]):
        for p, q in zip(x["bodies"], y["bodies"]):
            if [key(f) for f in p["faces"]] != [key(f) for f in q["faces"]]:
                p["faces"].sort(key=key)
                q["faces"].sort(key=key)
                n += 1
    return n


def diff(a, b, tol, path="", out=None):
    out = [] if out is None else out
    if isinstance(a, bool) or isinstance(b, bool) or type(a) != type(b) and not (isinstance(a, (int, float)) and isinstance(b, (int, float))):
        if a != b:
            out.append((path, a, b))
    elif isinstance(a, dict):
        for k in sorted(set(a) | set(b)):
            if k in a and k in b:
                diff(a[k], b[k], tol, f"{path}.{k}", out)
            else:
                out.append((f"{path}.{k}", a.get(k, "(missing)"), b.get(k, "(missing)")))
    elif isinstance(a, list):
        if len(a) != len(b):
            out.append((path, f"{len(a)} items", f"{len(b)} items"))
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, tol, f"{path}[{i}]", out)
    elif isinstance(a, (int, float)):
        if abs(a - b) > tol * max(1.0, abs(a), abs(b)):
            out.append((path, a, b))
    elif a != b:
        out.append((path, a, b))
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--a", required=True)
    p.add_argument("--b", required=True)
    p.add_argument("--tol", type=float, default=1e-9)
    p.add_argument("--show", type=int, default=12)
    p.add_argument("--no-assemblies", action="store_true")
    p.add_argument("--keep", metavar="DIR", help="keep the results here, for comparing them with another build later")
    p.add_argument("docs", nargs="+")
    o = p.parse_args()
    bad = 0
    for d in o.docs:
        a = kept(os.path.abspath(o.a), d, o.no_assemblies, o.keep)
        b = json.loads(json.dumps(kept(os.path.abspath(o.b), d, o.no_assemblies, o.keep)))
        moved = same_order(a, b)
        ds = diff({k: v for k, v in a.items() if k != "unchecked"}, {k: v for k, v in b.items() if k != "unchecked"}, o.tol)
        n = sum(len(r["bodies"]) for r in a["studios"])
        f = sum(len(x["faces"]) for r in a["studios"] for x in r["bodies"])
        print(f"{'SAME' if not ds else 'DIFFERS'}  {d}: {len(a['studios'])} studios, {n} parts, {f} faces" + (f", {len(ds)} differences" if ds else ""), flush=True)
        if moved:
            print(f"    ({moved} parts list their faces in another order)")
        if b.get("unchecked"):
            print("    not checked for interference:", json.dumps(b["unchecked"])[:600])
        for x in ds[: o.show]:
            print("   ", x[0], "|", str(x[1])[:140], "|", str(x[2])[:140])
        bad += bool(ds)
    sys.exit(1 if bad else 0)


main()
