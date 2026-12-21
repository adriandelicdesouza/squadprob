"""Tests for tools/squadcalc_sync.py: maps SquadCalc doesn't offer are skipped, the rest still syncs.

  python3 -m unittest tools/test_squadcalc_sync.py
"""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import squadcalc_sync as sync  # noqa: E402
from feeds import FeedError  # noqa: E402

MAPS_JS = """
export const MAPS = [
    {
        name: "Narva", // trailing comment
        mapURL: "/img/maps/narva/",
    },
    // {
    //     name: "Belaya",
    //     mapURL: "/img/maps/belaya/",
    // },
    /* { name: "Gone", mapURL: "/img/maps/gone/", }, */
    {
        name: "OskilRiver",
        mapURL: "/img/maps/oskilriver/",
    },
    {
        name: "Chornivsk",
        mapURL: "/img/maps/MODS/SPM/chornivsk/",
        mod: "SuperMod",
    },
];
"""


def fake_api(missing=(), broken=()):
    def get(url, *a, **k):
        if url.endswith("/api/health"):
            return {"version": "9.1"}
        path, _, q = url.partition("?")
        arg = q.split("=", 1)[1]
        if path.endswith("/api/get/layers"):
            if arg in missing:
                raise FeedError(f"{path}: HTTP 404", 404)
            if arg in broken:
                raise FeedError(f"{path}: HTTP 500", 502)
            return [{"rawName": f"{arg}_RAAS_v1"}]
        if path.endswith("/api/get/layer"):
            return {"rawName": arg, "mapId": arg.split("_")[0]}
        raise AssertionError(url)
    return get


class SyncTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def run_sync(self, api, *args, picture=lambda url, since: (None, None)):
        argv = ["squadcalc_sync.py", "--dir", str(self.dir), "--interval", "0", *args]
        with mock.patch.object(sync, "http_json", api), mock.patch.object(sys, "argv", argv), \
                mock.patch.object(sync.Scenery, "_http", picture), \
                mock.patch.object(sync, "SQUADCALC_MAPS", ["Narva", "Belaya", "Harju"]):
            return sync.main()

    def state(self):
        return json.loads((self.dir / "layers" / "_sync.json").read_text())

    def test_maps_from_js(self):
        f = self.dir / "maps.js"
        f.write_text(MAPS_JS)
        self.assertEqual(sync.maps_from_js(f), ["Narva", "OskilRiver"])
        self.assertEqual(sync.maps_from_js(self.dir / "nope.js"), [])

    def test_missing_map_is_skipped_and_rest_syncs(self):
        rc = self.run_sync(fake_api(missing={"Belaya"}))
        self.assertEqual(rc, 0)
        self.assertTrue((self.dir / "layers" / "narva_raas_v1.json").exists())
        self.assertTrue((self.dir / "layers" / "harju_raas_v1.json").exists())
        self.assertEqual(self.state()["version"], "9.1")  # a skipped map doesn't block saving the version
        self.assertEqual(self.state()["skipped"], ["Belaya"])
        # next run: version unchanged, nothing to do
        self.assertEqual(self.run_sync(fake_api(missing={"Belaya"})), 3)

    def test_nothing_new_with_skipped_map_is_not_an_error(self):
        self.run_sync(fake_api(missing={"Belaya"}))
        self.assertEqual(self.run_sync(fake_api(missing={"Belaya"}), "--force"), 3)

    def test_other_failure_keeps_building_but_retries_next_week(self):
        rc = self.run_sync(fake_api(broken={"Harju"}))
        self.assertEqual(rc, 0)
        self.assertTrue((self.dir / "layers" / "narva_raas_v1.json").exists())
        self.assertFalse((self.dir / "layers" / "_sync.json").exists())

    def test_all_maps_failing_is_an_error(self):
        self.assertEqual(self.run_sync(fake_api(missing={"Belaya"}, broken={"Narva", "Harju"})), 1)

    def test_map_list_from_maps_js(self):
        f = self.dir / "maps.js"
        f.write_text(MAPS_JS)
        self.assertEqual(self.run_sync(fake_api(), "--maps-js", str(f)), 0)
        self.assertTrue((self.dir / "layers" / "oskilriver_raas_v1.json").exists())
        self.assertFalse((self.dir / "layers" / "harju_raas_v1.json").exists())

    def test_pictures_are_fetched_and_kept_current(self):
        js = self.dir / "maps.js"
        js.write_text(MAPS_JS)
        img, hm = self.dir / "images" / "narva_basemap.webp", self.dir / "heightmaps" / "narva" / "heightmap.png"
        img.parent.mkdir()
        img.write_bytes(b"RIFF old small picture")
        asked = []

        def picture(url, since):
            asked.append(url)
            return (b"RIFF 4096" if url.endswith(".webp") else b"\x89PNG heights"), "image"

        self.assertEqual(self.run_sync(fake_api(), "--maps-js", str(js), picture=picture), 0)
        self.assertIn("https://squadcalc.app/api/img/maps/narva/basemap.webp", asked)
        self.assertEqual((img.read_bytes(), hm.read_bytes()), (b"RIFF 4096", b"\x89PNG heights"))
        self.assertTrue((self.dir / "images" / "oskilriver_basemap.webp").exists())
        # same content again: nothing changed
        self.assertEqual(self.run_sync(fake_api(), "--maps-js", str(js), "--force", picture=picture), 3)

        # a page instead of a picture, or an error, leaves our copy alone and is retried next week
        def bad(url, since):
            if url.endswith(".png"):
                raise FeedError("HTTP 500", 502)
            return b"<html>", "text/plain"

        self.assertEqual(self.run_sync(fake_api(), "--maps-js", str(js), "--force", picture=bad), 3)
        self.assertEqual(img.read_bytes(), b"RIFF 4096")


if __name__ == "__main__":
    unittest.main()
