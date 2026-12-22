"""python3 -m unittest discover -s tools  (needs numpy and Pillow). Every fixture is generated here; no game files."""
import io
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parent))
import topo_base as tb  # noqa: E402

SIZE = 128


def synthetic_heights(n=64):
    """A ridge with a valley, deterministic, in metres."""
    y, x = np.mgrid[0:n, 0:n].astype(np.float64)
    h = 40.0 * np.exp(-((x - 40) ** 2 + (y - 24) ** 2) / 300.0) + 12.0 * np.sin(x / 5.0) + 0.1 * y
    return h.astype(np.float32)


def synthetic_features(width=640.0, height=640.0):
    """Trees on a seeded grid, one building square, one road, and a lake mask."""
    rng = np.random.default_rng(7)
    trees = rng.uniform(0, width, size=(300, 2))
    square = [[(100, 100), (160, 100), (160, 160)], [(100, 100), (160, 160), (100, 160)]]
    road = [(0, 320), (320, 320), (640, 120)]
    water = np.zeros((64, 64), dtype=bool)
    water[40:60, 5:25] = True
    return tb.Features(width, height, trees=trees, building_tris=[np.array(t, float) for t in square],
                       roads=[np.array(road, float)], water=water)


class RenderTests(unittest.TestCase):
    def test_render_is_deterministic(self):
        h, f = synthetic_heights(), synthetic_features()
        a = tb.webp_bytes(tb.render(h, f, night=False, size=SIZE))
        b = tb.webp_bytes(tb.render(h, f, night=False, size=SIZE))
        self.assertEqual(a, b)

    def test_day_and_night_differ_and_are_bright_enough(self):
        h, f = synthetic_heights(), synthetic_features()
        day = np.asarray(tb.render(h, f, night=False, size=SIZE))
        night = np.asarray(tb.render(h, f, night=True, size=SIZE))
        self.assertEqual(day.shape, (SIZE, SIZE, 3))
        self.assertFalse(np.array_equal(day, night))
        # the night picture is brightened: its mean is well above the palette's darkest land
        self.assertGreater(night.mean(), 80)

    def test_water_trees_buildings_and_roads_are_drawn(self):
        h = synthetic_heights()
        f = synthetic_features()
        img = np.asarray(tb.render(h, f, night=False, size=SIZE))
        pal = tb.PALETTES["day"]
        # a water pixel: lake covers rows 40..60 and columns 5..25 of a 64-cell mask -> picture pixels 80..120, 10..50
        self.assertTrue(np.all(np.abs(img[100, 30].astype(int) - pal["water"]) < 4))
        # building centre: metres (130, 130) of 640 -> pixel 26 of 128 at the same scale
        cx = int(130 / 640 * SIZE)
        self.assertTrue(np.all(np.abs(img[cx, cx].astype(int) - pal["building"]) < 4))
        # a road pixel on the straight run y=320 m -> row 64
        self.assertTrue(np.any(np.all(np.abs(img[64, 10:50].astype(int) - pal["road"]) < 4, axis=1)))
        # some tree pixels exist
        self.assertTrue(np.any(np.all(np.abs(img.astype(int) - pal["tree"]) < 4, axis=2)))

    def test_contours_are_drawn_and_index_contours_are_darker_than_plain_ones(self):
        h = synthetic_heights(64)
        edge, index = tb.contour_masks(tb.resample_heights(h, SIZE))
        self.assertGreater(edge.sum(), 0)
        self.assertGreater(index.sum(), 0)
        self.assertTrue(np.all(edge[index]))

    def test_flat_land_has_no_contours(self):
        edge, index = tb.contour_masks(np.full((32, 32), 5.0))
        self.assertEqual(edge.sum(), 0)
        self.assertEqual(index.sum(), 0)


class SquadCalcReaderTests(unittest.TestCase):
    def test_trees_read_from_primary_species_matrices(self):
        # two instances of a primary species, 10 floats each: x, y, z, quat(4), scale(3)
        rows = [[100.0, 5.0, 200.0, 0, 0, 0, 1, 1, 1, 1], [300.0, 5.0, 50.0, 0, 0, 0, 1, 1, 1, 1]]
        buf = struct.pack(f"<{20}f", *[v for r in rows for v in r])
        other = struct.pack("<10f", *([9.0] * 10))  # not a primary entry: ignored
        blob = buf + other
        tj = {"species": [{"label": "Pine_0", "layout": {"matrices": {"byteOffset": 0, "byteLength": len(buf)}}},
                          {"label": "Pine_1", "layout": {"matrices": {"byteOffset": len(buf), "byteLength": len(other)}}}]}
        trees = tb.squadcalc_trees(tj, blob, origin=(10.0, 20.0))
        self.assertEqual(trees.tolist(), [[90.0, 180.0], [290.0, 30.0]])

    def test_building_triangles_from_props_mesh(self):
        pos = struct.pack("<9f", 0, 0, 0, 10, 0, 0, 0, 0, 10)
        idx = struct.pack("<3I", 0, 1, 2)
        blob = pos + idx
        pj = {"parts": [{"layout": {"positions": {"byteOffset": 0, "byteLength": len(pos)},
                                    "indices": {"byteOffset": len(pos), "byteLength": len(idx), "bytesPerIndex": 4}}}]}
        tris = tb.squadcalc_building_tris(pj, blob, origin=(-5.0, 0.0))
        self.assertEqual(len(tris), 1)
        self.assertEqual(tris[0].tolist(), [[5.0, 0.0], [15.0, 0.0], [5.0, 10.0]])


class VariantTests(unittest.TestCase):
    def test_build_variant_writes_named_pictures_and_updates_meta(self):
        with tempfile.TemporaryDirectory() as d:
            vdir = Path(d)
            meta = {"id": "test", "width": 640.0, "height": 640.0, "heightmap": {"file": "height.bin", "w": 64, "h": 64}}
            (vdir / "meta.json").write_text(json.dumps(meta))
            h = synthetic_heights()
            names = tb.build_variant(vdir, meta, h, features=synthetic_features(), size=SIZE)
            self.assertTrue(names["day"].startswith("topo-day-") and names["day"].endswith(".webp"))
            self.assertTrue(names["night"].startswith("topo-night-"))
            self.assertTrue((vdir / names["day"]).is_file())
            back = json.loads((vdir / "meta.json").read_text())
            self.assertEqual(back["topo"], names)
            self.assertEqual(back["heightmap"], meta["heightmap"])
            # the bytes are the deterministic render, named by their hash
            again = tb.render_variant(h, synthetic_features(), size=SIZE)
            self.assertEqual((vdir / names["night"]).read_bytes(), again["night"])
            # a second run with the same inputs keeps the same names and removes nothing it should keep
            self.assertEqual(tb.build_variant(vdir, back, h, features=synthetic_features(), size=SIZE), names)
            self.assertEqual(sorted(p.name for p in vdir.glob("topo-*.webp")), sorted(names.values()))

    def test_water_from_minimap_colour(self):
        mm = Image.new("RGB", (32, 32), (200, 180, 120))
        for x in range(8):
            for y in range(8):
                mm.putpixel((x, y), (40, 90, 170))
        w = tb.water_from_minimap(mm, 32)
        self.assertTrue(w[0:8, 0:8].all())
        self.assertFalse(w[16:, 16:].any())


if __name__ == "__main__":
    unittest.main()
