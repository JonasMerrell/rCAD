"""Tests for the phone viewer's page cache (python3 -m unittest capture/receiver/test_pages.py): what a
page's key counts, the last page shown while a new one is made, and building ahead."""
import copy
import http.client
import json
import os
import time
import unittest

import rcad_pages as pg
import rcad_projects as rp
import test_projects


def studio(name, *features, **doc):
    return {"name": name, "doc": dict({"format": "cad-rust-app/1", "units": "mm", "variables": [{"name": "w", "expr": "10"}],
                                       "features": list(features), "parts": {}}, **doc)}


def block(depth="5"):
    return {"id": 2, "name": "Block", "op": {"type": "extrude", "depth": depth}}


def sketch(x=1.0):
    return {"id": 1, "name": "Sketch 1", "op": {"type": "sketch", "sketch": {"points": [[0, 0]]},
                                                "frame": {"origin": [x, 0, 0], "x": [1, 0, 0], "y": [0, 1, 0], "normal": [0, 0, 1]}}}


# studio 3 derives from 2, which derives from 1; assembly 1 holds assembly 0, which holds studio 0
WS = {
    "format": "cad-rust-app/workspace-1",
    "studios": [studio("Plate", sketch(), block()), studio("Rail", block()),
                studio("Rail pair", {"id": 1, "op": {"type": "derived", "studio": 1, "bodies": []}}),
                studio("Rail set", {"id": 1, "op": {"type": "derived", "studio": 2, "bodies": []}}), studio("Alone", block())],
    "assemblies": [{"name": "Sub", "instances": [{"id": 1, "studio": 0, "body": [2, 0]}], "mates": []},
                   {"name": "Top", "instances": [{"id": 1, "studio": 4, "body": [2, 0], "sub": 0}, {"id": 2, "studio": 3, "body": [1, 0]}], "mates": []}],
    "drawings": [{"name": "Plate drawing", "views": [{"id": 1, "studio": 0, "dir": "front"}], "bom": None},
                 {"name": "Top drawing", "views": [{"id": 1, "studio": 4, "assembly": 0}], "bom": [1, [10, 10]]}],
    "cams": [{"name": "Op 1", "studio": 0}, {"name": "Op 2", "studio": 1, "follows": "Op 1"}],
    "simulations": [{"name": "Beam", "studio": 1}],
    "pcbs": [{"name": "Board", "parts": [], "sim": {"links": []}}, {"name": "Arm", "sim": {"links": [{"part": "M1", "assembly": 0, "mate": 1}], "mcus": [{"part": "U1", "firmware": "fw.uf2"}]}}],
    "active": {"Studio": 0}, "versions": [], "machines": [{"id": "DMC2", "hash": 1}],
}
TABS = [(k, i) for k, n in pg.TAB_LISTS.items() for i in range(len(WS[n]))]


def keys(ws, **kw):
    ix = pg.DocIndex(json.dumps(ws).encode())
    return {t: ix.tab_digest(*t, **kw) for t in TABS}


class KeyTest(unittest.TestCase):
    def changed(self, change):
        """The tabs whose key a change to the document changes."""
        ws = copy.deepcopy(WS)
        change(ws)
        old, new = keys(WS), keys(ws)
        return {f"{k}{i}" for (k, i) in TABS if old[k, i] != new[k, i]}

    def test_a_studio_changes_what_is_made_from_it(self):
        depth = lambda i: lambda ws: ws["studios"][i]["doc"]["features"][-1]["op"].update(depth="6")
        cams = {"cam0", "cam1"}
        self.assertEqual(self.changed(depth(0)), {"studio0", "assembly0", "assembly1", "drawing0", "drawing1", "pcb1"} | cams)
        # through two Derived features, into the assembly and the drawing with its BOM
        self.assertEqual(self.changed(depth(1)), {"studio1", "studio2", "studio3", "assembly1", "drawing1", "simulation0"} | cams)
        # the studio number beside a sub-assembly or an assembly view means nothing
        self.assertEqual(self.changed(depth(4)), {"studio4"})

    def test_anything_in_a_studio_counts(self):
        for f in (lambda d: d["variables"][0].update(expr="11"), lambda d: d.update(units="inch"), lambda d: d.update(rollback=1),
                  lambda d: d["parts"].update({"2:0": {"color": [255, 0, 0]}}), lambda d: d.update(something_new=1),
                  lambda d: d["features"][0].update(suppressed=True)):
            self.assertEqual(self.changed(lambda ws: f(ws["studios"][4]["doc"])), {"studio4"})
        self.assertEqual(self.changed(lambda ws: ws["studios"][4].update(name="Renamed")), {"studio4"})

    def test_what_no_page_shows_does_not_count(self):
        def f(ws):
            ws["studios"][0]["doc"].update(notes=[{"id": 1, "text": "here", "at": [0, 0, 0]}], view={"hide_sketches": True})
            # a frame a build wrote back, a bit off in its last digit
            ws["studios"][0]["doc"]["features"][0]["op"]["frame"]["origin"] = [1.0000000000000002, -0.0, 0]
            ws.update(active={"Cam": 0}, versions=[{"name": "V1", "data": "{}"}], tab_order=[{"Studio": 1}])
        self.assertEqual(self.changed(f), set())
        self.assertIn("studio0", self.changed(lambda ws: ws["studios"][0]["doc"]["features"][0]["op"]["frame"].update(origin=[1.00001, 0, 0])))

    def test_the_tabs_themselves(self):
        self.assertEqual(self.changed(lambda ws: ws["assemblies"][0]["mates"].append({"id": 1})), {"assembly0", "assembly1", "drawing1", "pcb1"})
        self.assertEqual(self.changed(lambda ws: ws["assemblies"][1]["instances"][0].update(hidden=True)), {"assembly1", "drawing1"})
        self.assertEqual(self.changed(lambda ws: ws["drawings"][0].update(sheet="A4")), {"drawing0"})
        self.assertEqual(self.changed(lambda ws: ws["cams"][0].update(ops=[1])), {"cam0", "cam1"})  # setups follow each other
        self.assertEqual(self.changed(lambda ws: ws["simulations"][0].update(modes=3)), {"simulation0"})
        self.assertEqual(self.changed(lambda ws: ws["pcbs"][0].update(width=4)), {"pcb0"})
        self.assertEqual(self.changed(lambda ws: ws["machines"][0].update(hash=2)), {"cam0", "cam1"})
        # a tab that takes another's place, and a part of the document this version doesn't know
        self.assertIn("studio3", self.changed(lambda ws: ws["studios"].insert(0, studio("New"))))
        self.assertEqual(len(self.changed(lambda ws: ws.update(new_kind_of_thing=[1]))), len(TABS))

    def test_a_new_tab_changes_no_other(self):
        self.assertEqual(self.changed(lambda ws: ws["studios"].append(studio("New"))), set())
        self.assertEqual(self.changed(lambda ws: ws["drawings"].append({"name": "New"})), set())

    def test_files_and_machines_of_this_computer(self):
        a = keys(WS, file_digest=lambda f: "1", machines_digest=lambda: "m")
        b = keys(WS, file_digest=lambda f: "2", machines_digest=lambda: "n")
        self.assertEqual({f"{k}{i}" for k, i in TABS if a[k, i] != b[k, i]}, {"cam0", "cam1", "pcb1"})

    def test_documents_that_cannot_be_taken_apart(self):
        for raw in (b'{"format": "cad-rust-app/1", "features": []}', b"{broken", b'{"studios": [1]}', b'{"studios": [], "cams": {}}'):
            a, b = pg.DocIndex(raw), pg.DocIndex(raw + b" ")
            self.assertTrue(a.whole)
            self.assertNotEqual(a.tab_digest("studio", 0), a.tab_digest("studio", 1))
            self.assertNotEqual(a.tab_digest("studio", 0), b.tab_digest("studio", 0))


class PagesTest(test_projects.ProjectsTest):
    """The pages over HTTP, with the stub rcad."""

    def setUp(self):
        super().setUp()
        self.path = os.path.join(self.projects_dir, "Bracket", "bracket.json")
        ws = copy.deepcopy(WS)
        json.dump(ws, open(self.path, "w"))
        self.projects = test_projects.r.Handler.app.projects
        self.did = self.doc()[0]["id"]
        self.at = f"/api/doc/{self.did}/view"

    def flag(self, name, on=True):
        p = os.path.join(self.tmp, name)
        open(p, "w").close() if on else os.unlink(p)

    def runs(self):
        try:
            return len(open(os.path.join(self.tmp, "runs.log")).readlines())
        except OSError:
            return 0

    def change(self, f):
        ws = json.load(open(self.path))
        f(ws)
        with open(self.path + ".tmp", "w") as out:
            json.dump(ws, out)
        os.replace(self.path + ".tmp", self.path)

    rename = staticmethod(lambda i, name: lambda ws: ws["studios"][i].update(name=name))

    def page(self, sel="studio=0", etag=None):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
        c.request("GET", f"{self.at}?{sel}", headers={"Authorization": "Bearer tok", **({"If-None-Match": etag} if etag else {})})
        res = c.getresponse()
        body = res.read().decode()
        c.close()
        return res.status, res.getheader("ETag"), body

    @staticmethod
    def key(etag):
        return etag.strip('"').split("-")[0].split(".")[0]

    def state(self, etag, sel="studio=0", more=""):
        return self.req("GET", f"{self.at}/state?{sel}&have={self.key(etag)}{more}")[1]

    def wait_state(self, etag, want, sel="studio=0"):
        for _ in range(100):
            s = self.state(etag, sel)
            if s["state"] == want:
                return s
            time.sleep(0.05)
        self.fail(f"still {s}")

    def test_a_save_of_another_tab_keeps_the_page(self):
        _, tag, page = self.page()
        self.assertIn("Plate", page)
        self.assertEqual(self.runs(), 1)
        self.change(self.rename(4, "Renamed"))
        st, tag2, _ = self.page()
        self.assertEqual((st, tag2, self.runs()), (200, tag, 1))
        self.assertEqual(self.state(tag)["state"], "current")
        self.assertEqual(self.page(etag=tag)[0::2], (304, ""))

    def test_the_last_page_comes_at_once_and_the_new_one_follows(self):
        _, tag, _ = self.page()
        self.flag("slow")
        self.change(self.rename(0, "Thicker"))
        t0 = time.time()
        st, old, page = self.page()
        self.assertLess(time.time() - t0, 1)
        self.assertEqual((st, old), (200, tag))  # with its own key, which is how it knows it is old
        self.assertIn(self.key(tag), page)
        self.assertEqual(self.state(tag)["state"], "building")
        st, t = self.req("GET", f"/api/doc/{self.did}/tree?studio=0")
        self.assertTrue(t["stale"])
        self.flag("slow", False)
        new = self.wait_state(tag, "ready")["key"]
        _, tag2, page = self.page()
        self.assertEqual(self.key(tag2), new)
        self.assertIn("Thicker", page)
        self.assertEqual(self.state(tag2)["state"], "current")
        self.assertNotIn("stale", self.req("GET", f"/api/doc/{self.did}/tree?studio=0")[1])
        self.assertEqual(self.runs(), 2)
        # back to how it was: the first page is right again
        self.change(self.rename(0, "Plate"))
        self.assertEqual(self.page()[1], tag)
        self.assertEqual(self.runs(), 2)

    def test_a_failed_build_says_so_beside_the_old_page(self):
        _, tag, _ = self.page()
        self.flag("fail")
        self.change(self.rename(0, "Broken"))
        self.assertEqual(self.page()[1], tag)
        self.assertEqual(self.wait_state(tag, "failed")["error"], "the kernel gave up")
        n = self.runs()
        self.assertEqual(self.state(tag)["state"], "failed")  # asking again doesn't try again by itself
        self.assertEqual(self.runs(), n)
        self.flag("fail", False)
        self.assertEqual(self.state(tag, more="&retry=1")["state"], "building")
        self.wait_state(tag, "ready")

    def test_pages_outlive_the_service(self):
        _, tag, _ = self.page()
        again = rp.Projects([self.projects_dir], os.path.join(self.tmp, "rcad"))
        self.assertIn(self.key(tag), again.view(self.did)[0])
        self.change(self.rename(0, "Thicker"))
        again = rp.Projects([self.projects_dir], os.path.join(self.tmp, "rcad"))
        self.assertIn(self.key(tag), again.view(self.did)[0])  # the last page, while the new one is made
        while again.building:
            time.sleep(0.05)
        self.assertEqual(self.runs(), 2)

    def test_a_document_saved_as_rcad_opens_it(self):
        # what rCAD read then may not be what the key was worked out from: that page is thrown away
        real, n = self.projects._run_lines, []

        def run(cmd, cwd, timeout, env, stderr, watch):
            n.append(1)
            if len(n) == 1:
                self.change(self.rename(0, "Second"))
                time.sleep(0.01)
            return real(cmd, cwd, timeout, env, stderr, watch)
        self.projects._run_lines = run
        _, tag, page = self.page()
        self.assertIn("Second", page)
        self.assertEqual(self.state(tag)["state"], "current")
        self.assertEqual(len(n), 2)
        self.assertEqual(len([x for x in os.listdir(rp.CACHE_DIR) if x.endswith(".html")]), 1)

    def test_a_gone_tab(self):
        _, tag, _ = self.page("drawing=1")
        self.change(lambda ws: ws["drawings"].pop())
        self.assertEqual(self.state(tag, "drawing=1")["state"], "gone")

    def test_a_note_waits_for_the_current_model(self):
        _, tag, _ = self.page()
        note = {"studio": 0, "at": [1, 2, 3], "normal": [0, 0, 1], "text": "Here", "view": self.key(tag)}
        self.assertEqual(self.req("POST", f"/api/doc/{self.did}/note", note)[0], 200)
        self.assertEqual(self.state(tag)["state"], "current")  # (a note changes no page)
        self.change(self.rename(0, "Moved"))
        st, res = self.req("POST", f"/api/doc/{self.did}/note", note)
        self.assertEqual(st, 409)
        self.assertIn("changed since", res["error"])

    def ahead(self, quiet=0):
        a = pg.Ahead(self.projects)
        a.QUIET, a.REST = quiet, 0
        return a

    def test_building_ahead(self):
        a = self.ahead()
        self.assertFalse(a.step())  # nothing looked at yet
        _, tag, _ = self.page()
        self.assertFalse(a.step())  # nothing out of date
        self.change(self.rename(4, "Renamed"))
        self.assertFalse(a.step())  # nor by another tab
        self.change(self.rename(0, "Thicker"))
        self.assertTrue(a.step())
        self.assertEqual(self.runs(), 2)
        _, tag2, page = self.page()
        self.assertIn("Thicker", page)
        self.assertNotEqual(tag, tag2)
        self.assertEqual(self.runs(), 2)

    def test_building_ahead_waits_for_the_saves_to_pause(self):
        self.page()
        a = self.ahead(quiet=60)
        self.change(self.rename(0, "Thicker"))
        self.assertFalse(a.step())
        self.assertFalse(a.step())
        a.PATIENCE = 0  # but not for ever
        self.assertTrue(a.step())

    def test_building_ahead_stops_when_out_of_date(self):
        self.page()
        self.flag("slow")
        self.change(self.rename(0, "Second"))
        import threading
        t = threading.Thread(target=self.ahead().step)
        t.start()
        while self.runs() < 2:
            time.sleep(0.02)
        time.sleep(0.3)
        self.change(self.rename(0, "Third"))
        t.join(10)
        self.assertFalse(t.is_alive())  # (it would still be waiting on "slow")
        self.assertFalse(self.projects.building)
        self.assertFalse(self.projects.build_errors)
        pid = int(open(os.path.join(self.tmp, "runs.log")).read().split()[-1])
        self.assertRaises(OSError, os.kill, pid, 0)
        self.flag("slow", False)

    def test_a_page_by_another_build_of_rcad_is_made_again_quietly(self):
        _, tag, _ = self.page()
        os.utime(os.path.join(self.tmp, "rcad"), (1, 1))  # another build, the same version
        self.assertEqual((self.page()[1], self.state(tag)["state"], self.runs()), (tag, "current", 1))
        self.assertTrue(self.ahead().step())
        _, tag2, _ = self.page()
        self.assertEqual(self.key(tag2), self.key(tag))
        self.assertNotEqual(tag2, tag)  # the phone's copy is replaced
        self.assertFalse(self.ahead().step())

    def test_prune_by_last_use_and_size(self):
        d = os.path.join(self.tmp, "c")
        os.makedirs(d)
        now = time.time()
        for i, days in enumerate((1, 70, 3, 2)):
            for ext in ("html", "tree.json"):
                p = os.path.join(d, f"{i:024x}.{ext}")
                open(p, "w").write("x" * 100)
                os.utime(p, (now - days * 86400,) * 2)
        open(os.path.join(d, "other"), "w").close()
        os.utime(os.path.join(d, f"{2:024x}.html"), (now - 90 * 86400,) * 2)  # made long ago, used lately
        left = lambda: sorted({int(n.split(".")[0], 16) for n in os.listdir(d) if n != "other"})
        pg.prune(d)
        self.assertEqual(left(), [0, 2, 3])
        pg.prune(d, limit=400)
        self.assertEqual(left(), [0, 3])
        pg.prune(d, keep={f"{3:024x}"}, limit=200)
        self.assertEqual(left(), [3])
        self.assertTrue(os.path.exists(os.path.join(d, "other")))

    def test_the_script_goes_before_the_pages_own(self):
        orbit = '<script src="https://cdn.jsdelivr.net/npm/three@0.147.0/examples/js/controls/OrbitControls.js"></script>'
        page = pg.with_script(f"<body>{orbit}<script>main()</script></body>", "ab", 5)
        self.assertLess(page.index("rcad-view"), page.index("main()"))
        self.assertGreater(page.index("rcad-view"), page.index("OrbitControls.js"))
        self.assertTrue(pg.with_script("<body>x</body></html>", "ab", 5).endswith("</script></body></html>"))


# only this file's own tests, not the ones PagesTest takes its set-up from
for name in dir(test_projects.ProjectsTest):
    if name.startswith("test_") and name not in PagesTest.__dict__:
        setattr(PagesTest, name, None)
del name

if __name__ == "__main__":
    unittest.main()
