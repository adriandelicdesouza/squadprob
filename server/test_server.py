"""Tests for server.py's match routes: test matches (#427) and which matches count as played.
Run: python3 -m unittest discover -s server"""
import json
import sys
import tempfile
import threading
import unittest
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent))
import feeds  # noqa: E402
import importlib.util  # noqa: E402

_spec = importlib.util.spec_from_file_location("squadprob_server", Path(__file__).resolve().parent / "server.py")
server = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(server)

INDEX = [{"mapId": "Narva", "mapName": "Narva", "variants": [{"id": "narvamain", "layers": [
    {"rawName": "Narva_RAAS_v1", "name": "Narva RAAS v1", "gamemode": "RAAS"}]}]}]


def no_network(*args, **kwargs):
    raise AssertionError("these routes must not fetch anything")


class IsRealTests(unittest.TestCase):
    """The same cases as Session::is_real's tests in crates/core/src/session.rs."""

    def test_an_excluded_match_is_never_real(self):
        played = [{}, {"origin": "match", "name": "Narva RAAS v1"},
                  {"origin": "planning", "clock": {"start_wall_ms": 10, "offset": 0.0}},
                  {"origin": "planning", "clock": {"start_wall_ms": None, "offset": 60.0}}]
        for m in played:
            self.assertTrue(server.is_real(m), m)
            self.assertTrue(server.is_real({**m, "excluded": False}), m)
            self.assertFalse(server.is_real({**m, "excluded": True}), m)
        for m in [{"origin": "scenario", "clock": {"start_wall_ms": 10, "offset": 0.0}}, {"name": "Scenario: What if"},
                  {"origin": "planning", "clock": {"start_wall_ms": None, "offset": 0.0}}]:
            self.assertFalse(server.is_real(m), m)
            self.assertFalse(server.is_real({**m, "excluded": True}), m)


class MatchRouteTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        (root / "data" / "variants" / "narvamain").mkdir(parents=True)
        (root / "data" / "index.json").write_text(json.dumps(INDEX))
        (root / "data" / "variants" / "narvamain" / "meta.json").write_text('{"width": 2000, "height": 2000}')
        server.Handler.data = root / "data"
        server.Handler.store = root / "store"
        server.Handler.feeds = feeds.Feeds(root / "store", root / "data", fetch=no_network)
        self.md = root / "store" / "v2" / "matches"
        self.md.mkdir(parents=True)
        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.srv.server_port}"

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.tmp.cleanup()

    def call(self, path, method="GET"):
        try:
            with urlopen(Request(self.base + path, method=method)) as r:
                return r.status, json.loads(r.read())
        except Exception as e:  # HTTPError
            return e.code, json.loads(e.read())

    def save(self, mid, **extra):
        marks = [{"kind": "fob", "x": 500, "y": 500}, {"kind": "hab", "x": 520, "y": 520},
                 {"kind": "seen", "x": 900, "y": 900}, {"kind": "impact", "x": 600, "y": 600, "weapon": "Mortar"}]
        m = {"id": mid, "name": "Narva RAAS v1", "layer": "Narva_RAAS_v1", "my_team": 1, "marks": marks,
             "flag_events": [], "outcomes": [{"t": 1}], "updated": 5, **extra}
        (self.md / f"{mid}.json").write_text(json.dumps(m))

    def counted(self):
        """The ids each history route uses."""
        h = self.call("/api/v2/history?layer=Narva_RAAS_v1&enemy_team=2&res=16")[1]
        return {
            "history": {f["match"] for f in h["fobs"]},
            "history_matches": h["matches"],
            "fobs": {m["id"] for m in self.call("/api/v2/history/fobs")[1]["matches"]},
            "impacts": {r["match"] for r in self.call("/api/v2/history/impacts?layer=Narva_RAAS_v1")[1]["records"]},
            "outcomes": {o["match"] for o in self.call("/api/v2/outcomes")[1]},
        }

    def test_excluded_matches_never_reach_history(self):
        self.save("real")
        self.save("test", excluded=True)
        self.save("notest", excluded=False)
        # a test run from the Planning Tool with its clock started would otherwise count
        self.save("plantest", origin="planning", clock={"start_wall_ms": 5, "offset": 0.0}, excluded=True)
        c = self.counted()
        real = {"real", "notest"}
        self.assertEqual(c, {"history": real, "history_matches": 2, "fobs": real, "impacts": real, "outcomes": real})
        # still listed, flagged, and there to open
        listed = {m["id"]: m["excluded"] for m in self.call("/api/v2/matches")[1]}
        self.assertEqual(listed, {"real": False, "test": True, "notest": False, "plantest": True})
        self.assertEqual(self.call("/api/v2/matches/test")[1]["excluded"], True)

    def test_data_static_rejects_sibling_prefix_traversal(self):
        sibling = Path(self.tmp.name) / "data-secret"
        sibling.mkdir()
        (sibling / "x.txt").write_text("secret")
        try:
            urlopen(Request(self.base + "/data/..%2Fdata-secret%2Fx.txt"))
            self.fail("expected 404")
        except Exception as e:
            self.assertEqual(e.code, 404)
        # a legitimate file still serves
        with urlopen(Request(self.base + "/data/index.json")) as r:
            self.assertEqual(r.status, 200)

    def test_history_skips_non_integer_my_team(self):
        self.save("good")
        self.save("bad", my_team="abc")
        self.save("none", my_team=None)
        s, h = self.call("/api/v2/history?layer=Narva_RAAS_v1&enemy_team=2&res=16")
        self.assertEqual(s, 200)
        self.assertEqual(h["matches"], 1)

    def test_delete_a_match(self):
        self.save("keep")
        self.save("gone")
        self.assertEqual(self.counted()["fobs"], {"keep", "gone"})
        self.assertEqual(self.call("/api/v2/matches/gone", "DELETE"), (200, {"deleted": "gone"}))
        self.assertFalse((self.md / "gone.json").exists())
        self.assertTrue((self.md / "keep.json").exists())
        self.assertEqual(self.call("/api/v2/matches/gone")[0], 404)
        self.assertEqual([m["id"] for m in self.call("/api/v2/matches")[1]], ["keep"])
        c = self.counted()
        self.assertEqual((c["history"], c["history_matches"], c["fobs"], c["impacts"]), ({"keep"}, 1, {"keep"}, {"keep"}))
        # a second time, or one that never was, is not found
        self.assertEqual(self.call("/api/v2/matches/gone", "DELETE")[0], 404)
        self.assertEqual(self.call("/api/v2/matches/never", "DELETE")[0], 404)

    def test_delete_takes_only_a_safe_id(self):
        self.save("keep")
        (self.md.parent / "secret.json").write_text("{}")
        for bad in ["..%2Fsecret", "a%20b", "%2E%2E%2Fsecret"]:
            self.assertEqual(self.call(f"/api/v2/matches/{bad}", "DELETE")[0], 404, bad)
        self.assertTrue((self.md.parent / "secret.json").exists())
        self.assertTrue((self.md / "keep.json").exists())
        # deleting a match leaves scenarios alone, and the other way round
        self.assertEqual(self.call("/api/v2/scenarios/keep", "DELETE")[0], 404)
        self.assertTrue((self.md / "keep.json").exists())

    def post_raw(self, path, data: bytes):
        req = Request(self.base + path, data=data, method="POST", headers={"content-type": "application/json"})
        try:
            with urlopen(req) as r:
                return r.status, json.loads(r.read())
        except Exception as e:  # HTTPError
            return e.code, json.loads(e.read())

    def test_crash_upload_and_list(self):
        payload = {
            "id": "crash-1700000000000-42",
            "version": "6.1.0-rc3",
            "os": "windows",
            "arch": "aarch64",
            "timestamp_ms": 1700000000000,
            "thread": "main",
            "message": "test panic",
            "location": "crates/app/src/live.rs:10:1",
            "backtrace": "0: main",
            "context": {"screen": "Live", "layer": "Narva_RAAS_v1", "view_3d": True},
        }
        code, body = self.post_raw("/api/v2/crashes", json.dumps(payload).encode())
        self.assertEqual(code, 200)
        self.assertEqual(body, {"ok": True, "id": "crash-1700000000000-42"})
        code, listed = self.call("/api/v2/crashes")
        self.assertEqual(code, 200)
        self.assertEqual(len(listed), 1)
        self.assertEqual(listed[0]["id"], "crash-1700000000000-42")
        self.assertEqual(listed[0]["version"], "6.1.0-rc3")
        self.assertEqual(listed[0]["message"], "test panic")
        self.assertNotIn("backtrace", listed[0])

    def test_crash_upload_rejects_bad_and_oversized(self):
        self.assertEqual(self.post_raw("/api/v2/crashes", b"not json")[0], 400)
        self.assertEqual(self.post_raw("/api/v2/crashes", b"[1, 2]")[0], 400)
        big = b'{"x":"' + (b"a" * (260 * 1024)) + b'"}'
        self.assertEqual(self.post_raw("/api/v2/crashes", big)[0], 413)


if __name__ == "__main__":
    unittest.main()
