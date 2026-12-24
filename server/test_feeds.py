"""Tests for feeds.py and the /api/v2/feeds routes, with the outside APIs faked. Run: python3 -m unittest server/test_feeds.py"""
import json
import sys
import tempfile
import threading
import unittest
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.request import urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent))
import a2s  # noqa: E402
import feeds  # noqa: E402
import importlib.util  # noqa: E402

_spec = importlib.util.spec_from_file_location("squadprob_server", Path(__file__).resolve().parent / "server.py")
server = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(server)

INDEX = [{"mapId": "Narva", "mapName": "Narva", "variants": [{"id": "narvamain", "layers": [
    {"rawName": "Narva_RAAS_v1", "name": "Narva RAAS v1", "gamemode": "RAAS"},
    {"rawName": "Narva_AAS_v2", "name": "Narva AAS v2", "gamemode": "AAS"}]}]},
    {"mapId": "AlBasrah", "mapName": "Al Basrah", "variants": [{"id": "albasrahmain", "layers": [
        {"rawName": "AlBasrah_Invasion_v1", "name": "Al Basrah Invasion v1", "gamemode": "Invasion"}]}]}]

BM_SERVER = {"data": {"type": "server", "id": "1234", "attributes": {
    "id": "1234", "name": "[TEST] Squad", "players": 87, "maxPlayers": 100, "status": "online", "country": "DE",
    "details": {"map": "Narva_RAAS_v1", "gameMode": "RAAS", "squad_nextLayer": "AlBasrah_Invasion_v1",
                "squad_publicQueue": 3, "squad_teamOne": "RGF_LO_CombinedArms", "squad_teamTwo": "USA_LO_CombinedArms"}}}}


class FakeAPI:
    def __init__(self):
        self.calls = []
        self.down = False
        self.layer = "Narva_RAAS_v1"

    def __call__(self, url, headers):
        self.calls.append(url)
        if self.down:
            raise feeds.FeedError("down")
        if "/api/get/layers" in url:
            return [{"rawName": "Narva_RAAS_v1", "shortName": "RAAS v1"}]
        if "/api/get/layer?" in url:
            return {"rawName": "Narva_RAAS_v1", "capturePoints": {}}
        if "/api/get/weapons" in url:
            return [[-128.0, 128.0, 0.35], [-10.0, 10.0, 0.35], [50.0, 300.0, 1.0]]  # last one is off the map
        if "/api/get/targets" in url:
            return [[-200.0, 60.0, 0.35]]
        if "/api/get/servers" in url:  # SquadCalc's real shape
            return {"success": True, "servers": [BM_SERVER["data"]]}
        if url.endswith("/servers/1234"):
            d = json.loads(json.dumps(BM_SERVER))
            d["data"]["attributes"]["details"]["map"] = self.layer
            return d
        if "/servers?" in url:
            return {"data": [BM_SERVER["data"]]}
        raise feeds.FeedError("HTTP 404", 404)


class FeedTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        (root / "data").mkdir()
        (root / "data" / "index.json").write_text(json.dumps(INDEX))
        self.api = FakeAPI()
        self.f = feeds.Feeds(root / "store", root / "data", fetch=self.api, bm_token="t")
        for feed in (self.f.squadcalc, self.f.battlemetrics):
            feed.limiter = feeds.RateLimiter(0, 1000)

    def tearDown(self):
        self.tmp.cleanup()

    def test_map_names(self):
        self.assertEqual(feeds.squadcalc_map_name("Al_Basrah"), "AlBasrah")
        self.assertIsNone(feeds.squadcalc_map_name("Narva_F"))  # removed from SquadCalc, not Narva
        self.assertIsNone(feeds.squadcalc_map_name("Belaya"))
        self.assertEqual(feeds.squadcalc_map_name("Oskil_River"), "OskilRiver")
        self.assertEqual(feeds.squadcalc_map_name("Narva"), "Narva")
        self.assertIsNone(feeds.squadcalc_map_name("Nowhere"))

    def test_sc_coords(self):
        self.assertEqual(feeds.sc_to_uv(-128, 128), (0.5, 0.5))
        self.assertEqual(feeds.sc_to_uv(0, 0), (0.0, 0.0))
        self.assertIsNone(feeds.sc_to_uv(50, 300))

    def test_cache_and_stale(self):
        a = self.f.sc_layers("Narva")
        self.assertFalse(a["cached"])
        b = self.f.sc_layers("Narva")
        self.assertTrue(b["cached"])
        self.assertEqual(len(self.api.calls), 1)
        # expired + upstream down -> stale copy
        p = next((Path(self.tmp.name) / "store" / "feeds" / "squadcalc").glob("*.json"))
        e = json.loads(p.read_text())
        e["fetched"] -= 10 ** 6
        p.write_text(json.dumps(e))
        self.api.down = True
        c = self.f.sc_layers("Narva")
        self.assertTrue(c["stale"])
        self.assertEqual(c["layers"][0]["rawName"], "Narva_RAAS_v1")

    def test_priors(self):
        p = self.f.sc_priors("Narva_RAAS_v1", "mortar", res=32)
        self.assertEqual(p["map"], "Narva")
        self.assertEqual(p["weapon"], "Mortar")
        self.assertEqual(p["variant"], "narvamain")
        self.assertEqual(p["weapons"]["count"], 2)
        g = p["weapons"]["grid"]
        self.assertEqual(len(g), 32 * 32)
        self.assertAlmostEqual(max(g), 1.0)
        # the peak sits where a point is
        self.assertGreater(g[16 * 32 + 16], 0.9)
        self.assertEqual(p["targets"]["count"], 1)
        self.assertIn("SquadCalc", p["credit"]["source"])
        with self.assertRaises(feeds.FeedError):
            self.f.sc_priors("Narva_RAAS_v1", "laser")

    def test_bm(self):
        s = self.f.servers_search("test")["servers"][0]
        self.assertEqual(s["layer_match"]["raw_name"], "Narva_RAAS_v1")
        r = self.f.server("1234")["server"]
        self.assertEqual(r["players"], 87)
        self.assertEqual(r["enemy_headcount"], 44)
        self.assertEqual(r["next_layer_match"]["variant"], "albasrahmain")
        self.assertEqual(r["team1"], "RGF_LO_CombinedArms")
        self.assertFalse(r["map_change"]["changed"])
        with self.assertRaises(feeds.FeedError):
            self.f.server("12; rm")
        self.f.bm_token = None
        with self.assertRaises(feeds.FeedError):
            self.f.server("999")  # without a token, only servers in SquadCalc's list

    def test_squadcalc_servers_without_keys(self):
        self.f.bm_token = None
        r = self.f.servers_search("test")
        self.assertEqual(r["servers"][0]["id"], "1234")
        self.assertIn("SquadCalc", r["credit"]["source"])
        self.assertEqual(self.f.servers_search("nomatch")["servers"], [])
        s = self.f.server("1234")["server"]
        self.assertEqual(s["next_layer_match"]["raw_name"], "AlBasrah_Invasion_v1")
        with self.assertRaises(feeds.FeedError):
            self.f.server("999")

    def test_assets(self):
        got = []
        webp = b"RIFF\x00\x00\x00\x00WEBPVP8 data"

        def fb(url):
            got.append(url)
            if "Nope" in url:
                raise feeds.FeedError("HTTP 404", 404)
            if "Html" in url:
                return b"<!doctype html>"
            return webp
        self.f.assets.fetch_bytes = fb
        self.f.assets.limiter = feeds.RateLimiter(0, 1000)
        body, ext = self.f.assets.get("vehicle", "M1A2 Abrams.webp")
        self.assertEqual((body, ext), (webp, "webp"))
        self.assertTrue(got[0].endswith("/img/vehicles/vanilla/M1A2 Abrams.webp"))
        self.f.assets.get("vehicle", "M1A2 Abrams")
        self.assertEqual(len(got), 1)  # cached
        self.f.assets.get("flag", "USA", "supermod")
        self.assertTrue(got[1].endswith("/img/flags/supermod/USA.webp"))
        for bad in [("vehicle", "../x"), ("vehicle", "a/b"), ("nope", "x")]:
            with self.assertRaises(feeds.FeedError):
                self.f.assets.get(*bad)
        with self.assertRaises(feeds.FeedError):
            self.f.assets.get("flag", "USA", "evilmod")
        for name in ("Nope", "Html"):
            with self.assertRaises(feeds.FeedError):
                self.f.assets.get("unit", name)
            n = len(got)
            with self.assertRaises(feeds.FeedError):
                self.f.assets.get("unit", name)
            self.assertEqual(len(got), n)  # remembered as missing

    def test_map_change(self):
        t = self.f.changes
        self.assertFalse(t.observe("9", "A", now=lambda: 1)["changed"])
        self.assertFalse(t.observe("9", "A", now=lambda: 2)["changed"])
        c = t.observe("9", "B", now=lambda: 3)
        self.assertTrue(c["changed"])
        self.assertEqual(c["previous"], "A")
        self.assertEqual(c["since"], 3)

    def test_headcount(self):
        self.assertEqual(feeds.enemy_headcount(0), 0)
        self.assertEqual(feeds.enemy_headcount(1), 1)
        self.assertEqual(feeds.enemy_headcount(100), 50)
        self.assertEqual(feeds.enemy_headcount(120), 50)

    def test_rate_limit(self):
        clock = [0.0]
        slept = []
        rl = feeds.RateLimiter(1.0, 3)
        now = lambda: clock[0]
        def sleep(d):
            slept.append(d)
            clock[0] += d
        for _ in range(3):
            rl.wait(now, sleep)
        self.assertEqual(slept, [1.0, 1.0])
        with self.assertRaises(feeds.FeedError):
            rl.wait(now, sleep, max_wait=5)  # 4th in a minute would wait ~58 s


def a2s_str(s):
    return s.encode() + b"\x00"


class FakeSquadServer:
    """Answers A2S_INFO directly and A2S_RULES after a challenge, like a Squad server."""

    def __init__(self, layer="Narva_RAAS_v1"):
        import socket
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", 0))
        self.addr = self.sock.getsockname()
        self.layer = layer
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        import struct
        while True:
            try:
                pkt, peer = self.sock.recvfrom(2048)
            except OSError:
                return
            body = pkt[4:]
            if body[:1] == b"T":
                if not body.endswith(b"\x01\x02\x03\x04"):
                    self.sock.sendto(a2s.HEADER + b"A\x01\x02\x03\x04", peer)
                    continue
                info = (b"I\x11" + a2s_str("[TEST] Squad") + a2s_str(self.layer) + a2s_str("squad") + a2s_str("Squad")
                        + struct.pack("<h", 0) + bytes([80, 100, 0]) + b"dl" + b"\x00\x01" + a2s_str("v10.7")
                        + b"\x80" + struct.pack("<h", 7787))
                self.sock.sendto(a2s.HEADER + info, peer)
            elif body[:1] == b"V":
                if body[1:5] != b"\x01\x02\x03\x04":
                    self.sock.sendto(a2s.HEADER + b"A\x01\x02\x03\x04", peer)
                    continue
                rules = {"MapName_s": self.layer, "GameMode_s": "RAAS", "TeamOne_s": "RGF_LO_CombinedArms",
                         "TeamTwo_s": "USA_LO_CombinedArms", "PlayerCount_I": "87", "PublicQueue_I": "3",
                         "NextLayer_s": "AlBasrah_Invasion_v1"}
                out = b"E" + struct.pack("<h", len(rules)) + b"".join(a2s_str(k) + a2s_str(v) for k, v in rules.items())
                self.sock.sendto(a2s.HEADER + out, peer)

    def close(self):
        self.sock.close()


class A2STests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        (root / "data").mkdir()
        (root / "data" / "index.json").write_text(json.dumps(INDEX))
        self.f = feeds.Feeds(root / "store", root / "data", fetch=FakeAPI())
        self.srv = FakeSquadServer()
        self.real_parse = a2s.parse_addr
        a2s.parse_addr = lambda s, default_port=27165: (self.srv.addr[0], int(s.rsplit(":", 1)[1]))

    def tearDown(self):
        a2s.parse_addr = self.real_parse
        self.srv.close()
        self.tmp.cleanup()

    def test_query(self):
        r = self.f.server(f"x:{self.srv.addr[1]}")["server"]
        self.assertEqual(r["name"], "[TEST] Squad")
        self.assertEqual(r["layer_match"]["raw_name"], "Narva_RAAS_v1")
        self.assertEqual(r["next_layer_match"]["raw_name"], "AlBasrah_Invasion_v1")
        self.assertEqual(r["players"], 87)
        self.assertEqual(r["enemy_headcount"], 44)
        self.assertEqual(r["team2"], "USA_LO_CombinedArms")
        self.assertEqual(r["queue"], 3)
        self.assertEqual(r["game_port"], 7787)
        # cached for a few seconds
        self.assertTrue(self.f.server(f"x:{self.srv.addr[1]}")["cached"])

    def test_search_without_keys_uses_squadcalc(self):
        r = self.f.servers_search("")
        self.assertIn("SquadCalc", r["credit"]["source"])

    def test_private_refused(self):
        with self.assertRaises(a2s.A2SError):
            self.real_parse("127.0.0.1:27165")
        with self.assertRaises(a2s.A2SError):
            self.real_parse("192.168.1.2:27165")


class SceneryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.calls = []
        self.body = b'{"parts": []}'

        def fetch(url, since):
            self.calls.append((url, since))
            if self.body is None:
                return None, None
            if isinstance(self.body, Exception):
                raise self.body
            return self.body, "application/json"
        self.sc = feeds.Scenery(Path(self.tmp.name), feeds.RateLimiter(0.0, 1000), fetch=fetch)

    def tearDown(self):
        self.tmp.cleanup()

    def test_map_dirs(self):
        self.assertEqual(feeds.scenery_dir("Narva"), "narva")
        self.assertEqual(feeds.scenery_dir("Al_Basrah"), "albasrah")
        self.assertEqual(feeds.scenery_dir("Narva_F"), "narva")
        self.assertEqual(feeds.scenery_dir("OskilRiver"), "oskilriver")
        self.assertIsNone(feeds.scenery_dir("Bespin"))

    def test_fetch_once_then_cached(self):
        f = self.sc.get("Narva", "props.json")
        self.assertEqual(f.read_bytes(), self.body)
        self.assertTrue(f.with_name("props.json.gz").is_file())
        self.assertEqual(self.calls, [("https://squadcalc.app/api/img/maps/narva/3d/props.json", None)])
        self.sc.get("Narva", "props.json")
        self.assertEqual(len(self.calls), 1)

    def test_ground_files(self):
        self.body = b"RIFFxxxxWEBP"
        f = self.sc.get("Narva", "basemap.webp")
        self.sc.get("Narva", "landscape.png")
        self.assertEqual([c[0] for c in self.calls], ["https://squadcalc.app/api/img/maps/narva/basemap.webp",
                                                     "https://squadcalc.app/api/img/maps/narva/3d/landscape.png"])
        self.assertFalse(f.with_name("basemap.webp.gz").exists())

    def test_weekly_recheck_and_stale(self):
        import os
        import time
        f = self.sc.get("Narva", "trees.json")
        old = time.time() - 8 * 24 * 3600
        os.utime(f, (old, old))
        self.body = None  # 304 Not Modified
        self.sc.get("Narva", "trees.json")
        self.assertAlmostEqual(self.calls[-1][1], old, delta=1)
        self.assertGreater(f.stat().st_mtime, old + 3600)
        os.utime(f, (old, old))
        self.body = feeds.FeedError("down")
        self.assertEqual(self.sc.get("Narva", "trees.json"), f)  # stale beats nothing

    def test_refused(self):
        with self.assertRaises(feeds.FeedError):
            self.sc.get("Narva", "../secret")
        with self.assertRaises(feeds.FeedError):
            self.sc.get("Bespin", "props.json")
        self.body = b"<html>"
        with self.assertRaises(feeds.FeedError):
            self.sc.get("Narva", "props.json")


class RouteTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        (root / "data" / "precomputed" / "variants" / "narvamain").mkdir(parents=True)
        (root / "data" / "index.json").write_text(json.dumps(INDEX))
        (root / "data" / "precomputed" / "variants" / "narvamain" / "manifest.json").write_text('{"version": 1}')
        api = FakeAPI()
        server.Handler.data = root / "data"
        server.Handler.store = root / "store"
        server.Handler.feeds = feeds.Feeds(root / "store", root / "data", fetch=api, bm_token="t")
        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), server.Handler)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.srv.server_port}"

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.tmp.cleanup()

    def get(self, path):
        try:
            with urlopen(self.base + path) as r:
                return r.status, json.loads(r.read())
        except Exception as e:  # HTTPError
            return e.code, json.loads(e.read())

    def test_routes(self):
        self.assertEqual(self.get("/api/v2/health")[1]["feeds"], True)
        code, body = self.get("/api/v2/feeds/servers/1234")
        self.assertEqual(code, 200)
        self.assertEqual(body["server"]["enemy_headcount"], 44)
        code, body = self.get("/api/v2/feeds/priors?layer=Narva_RAAS_v1&res=16")
        self.assertEqual(code, 200)
        self.assertEqual(len(body["weapons"]["grid"]), 256)
        self.assertEqual(self.get("/api/v2/feeds/servers/abc")[0], 400)
        self.assertEqual(self.get("/api/v2/feeds/priors?layer=Nowhere_x")[0], 404)
        code, body = self.get("/api/v2/precomputed?layer=Narva_RAAS_v1")
        self.assertEqual(body["variant_manifest"], {"version": 1})
        self.assertIsNone(body["layer_manifest"])
        self.assertIn("squadcalc", self.get("/api/v2/credits")[1])
        self.assertEqual(self.get("/api/v2/scenery/Bespin/props.json")[0], 404)
        self.assertEqual(self.get("/api/v2/scenery/Narva/hosts")[0], 404)

    def test_scenery_gzip(self):
        import gzip
        from urllib.request import Request
        server.Handler.feeds.scenery.fetch = lambda url, since: (b"\x01\x02" * 100, "application/octet-stream")
        with urlopen(Request(self.base + "/api/v2/scenery/Narva/props.bin", headers={"Accept-Encoding": "gzip"})) as r:
            self.assertEqual(r.headers["content-encoding"], "gzip")
            self.assertEqual(gzip.decompress(r.read()), b"\x01\x02" * 100)
        with urlopen(self.base + "/api/v2/scenery/Narva/props.bin") as r:
            self.assertIsNone(r.headers["content-encoding"])
            self.assertEqual(r.read(), b"\x01\x02" * 100)

    def test_history(self):
        root = server.Handler.data
        (root / "variants" / "narvamain").mkdir(parents=True)
        (root / "variants" / "narvamain" / "meta.json").write_text('{"width": 2000, "height": 2000}')
        md = server.Handler.store / "v2" / "matches"
        md.mkdir(parents=True)
        marks = [{"kind": "hab", "x": 500, "y": 500, "count": 1}, {"kind": "seen", "x": 1500, "y": 1500, "count": 3},
                 {"kind": "friendly", "x": 100, "y": 100}, {"kind": "fob", "x": 99999, "y": 0},
                 {"kind": "fob", "x": 510, "y": 520}]
        (md / "a.json").write_text(json.dumps({"id": "a", "layer": "Narva_RAAS_v1", "my_team": 1, "marks": marks}))
        (md / "b.json").write_text(json.dumps({"id": "b", "layer": "Narva_RAAS_v1", "my_team": 2, "marks": marks}))
        code, body = self.get("/api/v2/history?layer=Narva_RAAS_v1&enemy_team=2&res=16")
        self.assertEqual(code, 200)
        self.assertEqual(body["matches"], 1)
        self.assertEqual(body["spawns"]["count"], 2)
        self.assertEqual(body["fobs"], [{"match": "a", "x": 510.0, "y": 520.0}])
        self.assertEqual(body["contacts"]["count"], 1)
        g = body["spawns"]["grid"]
        self.assertEqual(max(range(256), key=lambda i: g[i]), 4 * 16 + 4)
        self.assertEqual(self.get("/api/v2/history?layer=Narva_RAAS_v1")[0], 400)

    def test_history_fobs(self):
        md = server.Handler.store / "v2" / "matches"
        md.mkdir(parents=True, exist_ok=True)
        marks = [{"kind": "fob", "x": 1, "y": 2, "t": 3}, {"kind": "friendly", "friendly": "fob", "x": 4, "y": 5, "t": 6},
                 {"kind": "friendly", "friendly": "squad", "x": 7, "y": 8, "t": 9}, {"kind": "seen", "x": 1, "y": 1, "t": 1}]
        rec = {"layer": "Narva_RAAS_v1", "my_team": 2, "team1": {"unit": "u1"}, "team2": {"unit": None}, "updated": 5,
               "flag_events": [{"t": 1, "key": "a/b", "state": "ours"}], "outcomes": [1]}
        (md / "f1.json").write_text(json.dumps({"id": "f1", "marks": marks, **rec}))
        (md / "f2.json").write_text(json.dumps({"id": "f2", "marks": marks[2:], **rec}))
        code, body = self.get("/api/v2/history/fobs")
        self.assertEqual(code, 200)
        got = {m["id"]: m for m in body["matches"]}
        self.assertNotIn("f2", got)
        self.assertEqual(got["f1"]["marks"], marks[:2])
        self.assertEqual(got["f1"]["flag_events"], rec["flag_events"])
        self.assertEqual(got["f1"]["team1"], {"unit": "u1"})
        self.assertNotIn("outcomes", got["f1"])

    def test_made_up_matches_are_kept_but_teach_nothing(self):
        root = server.Handler.data
        (root / "variants" / "narvamain").mkdir(parents=True, exist_ok=True)
        (root / "variants" / "narvamain" / "meta.json").write_text('{"width": 2000, "height": 2000}')
        md = server.Handler.store / "v2" / "matches"
        md.mkdir(parents=True, exist_ok=True)
        marks = [{"kind": "fob", "x": 500, "y": 500}, {"kind": "impact", "x": 500, "y": 500}]
        for i, extra in {
            "real": {"name": "Narva RAAS v1"},
            "scenario": {"origin": "scenario", "name": "renamed", "clock": {"start_wall_ms": 5, "offset": 9}},
            "oldscenario": {"name": "Scenario: What if"},
            "planned": {"origin": "planning", "clock": {"start_wall_ms": None, "offset": 0.0}},
            "played": {"origin": "planning", "clock": {"start_wall_ms": 5, "offset": 0.0}},
            "stopped": {"origin": "planning", "clock": {"start_wall_ms": None, "offset": 60.0}},
        }.items():
            (md / f"{i}.json").write_text(json.dumps({"id": i, "layer": "Narva_RAAS_v1", "my_team": 1, "marks": marks, "outcomes": [{"t": 1}], **extra}))
        real = {"real", "played", "stopped"}
        body = self.get("/api/v2/history?layer=Narva_RAAS_v1&enemy_team=2&res=16")[1]
        self.assertEqual((body["matches"], {f["match"] for f in body["fobs"]}), (3, real))
        self.assertEqual({m["id"] for m in self.get("/api/v2/history/fobs")[1]["matches"]}, real)
        self.assertEqual({r["match"] for r in self.get("/api/v2/history/impacts?layer=Narva_RAAS_v1")[1]["records"]}, real)
        self.assertEqual({o["match"] for o in self.get("/api/v2/outcomes")[1]}, real)
        # still there to open again
        self.assertEqual(len(self.get("/api/v2/matches")[1]), 6)
        self.assertEqual(self.get("/api/v2/matches/scenario")[1]["name"], "renamed")

    def test_impacts(self):
        root = server.Handler.data
        (root / "variants" / "narvamain").mkdir(parents=True, exist_ok=True)
        (root / "variants" / "narvamain" / "meta.json").write_text('{"width": 2000, "height": 2000}')
        md = server.Handler.store / "v2" / "matches"
        md.mkdir(parents=True, exist_ok=True)
        marks = [{"kind": "impact", "x": 500, "y": 600, "t": 90, "weapon": "Mortar"},
                 {"kind": "weapon", "x": 900, "y": 900, "t": 60, "weapon": "Mortar", "count": 2},
                 {"kind": "weapon", "x": 850, "y": 850, "t": 75, "deployable": "mortar"},
                 {"kind": "impact", "x": 700, "y": 700, "t": 95, "weapon": "Hell Cannon"},
                 {"kind": "seen", "x": 1, "y": 1}]
        (md / "c.json").write_text(json.dumps({"id": "c", "layer": "Narva_RAAS_v1", "my_team": 1, "marks": marks}))
        (md / "d.json").write_text(json.dumps({"id": "d", "layer": "Other_Layer", "my_team": 1, "marks": marks}))
        code, body = self.get("/api/v2/history/impacts?layer=Narva_RAAS_v1")
        self.assertEqual(code, 200)
        self.assertEqual((body["matches"], body["count"]), (1, 4))
        self.assertEqual(body["records"][0], {"match": "c", "layer": "Narva_RAAS_v1", "variant": "narvamain", "kind": "impact",
                                              "x": 500.0, "y": 600.0, "t": 90, "weapon": "Mortar", "count": 1, "my_team": 1})
        self.assertEqual(body["records"][2]["weapon"], "mortar")
        code, body = self.get("/api/v2/history/impacts?layer=Narva_RAAS_v1&kind=weapon&weapon=mortar")
        self.assertEqual(body["count"], 2)
        code, body = self.get("/api/v2/history/impacts?layer=Narva_RAAS_v1&kind=impact&weapon=mortar&res=16")
        self.assertEqual(body["count"], 1)
        self.assertEqual(len(body["grid"]), 256)
        self.assertEqual(self.get("/api/v2/history/impacts")[0], 400)
        self.assertEqual(self.get("/api/v2/history/impacts?layer=Narva_RAAS_v1&kind=bogus")[0], 400)


class WeightUndoTests(RouteTests):
    """Weights keep the previous version so a bad update can be undone (#172)."""

    def put(self, path, body):
        from urllib.request import Request
        req = Request(self.base + path, data=json.dumps(body).encode(), method="PUT",
                      headers={"Content-Type": "application/json"})
        try:
            with urlopen(req) as r:
                return r.status, json.loads(r.read())
        except Exception as e:
            return e.code, json.loads(e.read())

    def test_update_then_undo_restores_previous(self):
        self.assertEqual(self.put("/api/v2/weights/global", {"objective": 1.0})[0], 200)
        self.assertEqual(self.put("/api/v2/weights/global", {"objective": 3.0})[0], 200)
        self.assertEqual(self.get("/api/v2/weights")[1]["global"]["objective"], 3.0)
        self.assertEqual(self.put("/api/v2/weights/undo", {})[0], 200)
        self.assertEqual(self.get("/api/v2/weights")[1]["global"]["objective"], 1.0)
        # undoing again redoes the update
        self.assertEqual(self.put("/api/v2/weights/undo", {})[0], 200)
        self.assertEqual(self.get("/api/v2/weights")[1]["global"]["objective"], 3.0)

    def test_layer_undo_and_nothing_to_undo(self):
        self.assertEqual(self.put("/api/v2/weights/undo", {})[0], 404)
        self.assertEqual(self.put("/api/v2/weights/layer/Narva_RAAS_v1", {"lane": 0.2})[0], 200)
        self.assertEqual(self.put("/api/v2/weights/layer/Narva_RAAS_v1", {"lane": 0.9})[0], 200)
        self.assertEqual(self.put("/api/v2/weights/undo", {"layer": "Narva_RAAS_v1"})[0], 200)
        self.assertEqual(self.put("/api/v2/weights/undo", {"layer": "bad/name"})[0], 400)


class ScenarioRouteTests(WeightUndoTests):
    """Scenarios save, list, reload, respect revisions, and delete (#169)."""

    def delete(self, path):
        from urllib.request import Request
        req = Request(self.base + path, method="DELETE")
        try:
            with urlopen(req) as r:
                return r.status, json.loads(r.read())
        except Exception as e:
            return e.code, json.loads(e.read())

    def test_scenario_crud_and_revision_guard(self):
        self.assertEqual(self.get("/api/v2/scenarios")[1], [])
        self.assertEqual(self.get("/api/v2/scenarios/missing")[0], 404)

        sc = {"id": "sc_1", "name": "Harju Push", "layer": "Harju_RAAS_v1", "updated": 100, "revision": 2}
        self.assertEqual(self.put("/api/v2/scenarios/sc_1", sc)[0], 200)
        self.assertEqual(self.get("/api/v2/scenarios/sc_1")[1]["name"], "Harju Push")

        # older revision does not overwrite newer
        stale = {"id": "sc_1", "name": "Stale", "layer": "Harju_RAAS_v1", "updated": 50, "revision": 1}
        code, res = self.put("/api/v2/scenarios/sc_1", stale)
        self.assertEqual(code, 200)
        self.assertEqual(res.get("kept"), "newer")
        self.assertEqual(self.get("/api/v2/scenarios/sc_1")[1]["name"], "Harju Push")

        # list sorted newest first
        sc2 = {"id": "sc_2", "name": "Narva Flank", "layer": "Narva_RAAS_v1", "updated": 200, "revision": 1}
        self.assertEqual(self.put("/api/v2/scenarios/sc_2", sc2)[0], 200)
        listed = self.get("/api/v2/scenarios")[1]
        self.assertEqual([s["id"] for s in listed], ["sc_2", "sc_1"])

        # delete
        self.assertEqual(self.delete("/api/v2/scenarios/sc_1")[0], 200)
        self.assertEqual(self.get("/api/v2/scenarios/sc_1")[0], 404)
        self.assertEqual(self.delete("/api/v2/scenarios/sc_1")[0], 404)


if __name__ == "__main__":
    unittest.main()
