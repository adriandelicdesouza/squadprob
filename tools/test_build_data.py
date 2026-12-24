"""python3 -m unittest tools/test_build_data.py  (needs Pillow, like build_data.py)"""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402

# real objects from the SquadCalc layer cache (AlBasrah_AAS_v1, Anvil_AAS_v1)
BOX = {"objectName": "Box", "location_x": 34850.21484375, "location_y": 28142.6875, "isSphere": False, "sphereRadius": "8800.3125",
       "isBox": True, "boxExtent": {"extent_x": 7110.26904296875, "extent_y": 4229.607421875, "extent_z": 3000, "rotation_x": 0,
                                    "rotation_y": 0, "rotation_z": 0, "scaling_x": 1, "scaling_y": 1, "scaling_z": 1}, "isCapsule": False}
CAPSULE = {"objectName": "Capsule", "location_x": -74907, "location_y": -58740, "isSphere": False, "sphereRadius": "5000.0", "isBox": False,
           "boxExtent": {"extent_x": 4516.2, "extent_y": 4922.9, "extent_z": 1700.0, "rotation_x": 90.00000762939453, "rotation_y": 0,
                         "rotation_z": 140.0001220703125}, "isCapsule": True, "capsuleRadius": "1700.0", "capsuleLength": "5000.0"}
SPHERE = {"objectName": "Sphere", "location_x": 71904.640625, "location_y": -50547.71875, "isSphere": True, "sphereRadius": "3000.0",
          "isBox": False, "boxExtent": {"extent_x": 3000, "extent_y": 3000, "extent_z": 3000, "rotation_x": 0, "rotation_y": 0, "rotation_z": 0},
          "isCapsule": False}


class Shapes(unittest.TestCase):
    def test_kinds(self):
        c, b, k = build_data.shapes_of([SPHERE, BOX, CAPSULE], -935.0, -1140.0)
        self.assertEqual(c, {"kind": "circle", "x": round(719.04640625 + 935, 1), "y": round(-505.4771875 + 1140, 1), "r": 30.0})
        self.assertEqual((b["kind"], b["hx"], b["hy"], b["rot"]), ("box", 71.1, 42.3, 0.0))
        # box half extents, not the 88 m bounding radius
        self.assertEqual((k["kind"], k["r"], k["half"], k["rot"]), ("capsule", 17.0, 33.0, 140.0))

    def test_heights(self):
        # the 3D view gets each piece's centre height (abs game m) and a box's half height (#119)
        c, b, k = build_data.shapes_of([dict(SPHERE, location_z=-4209.4), dict(BOX, location_z=1250.0), CAPSULE], 0.0, 0.0)
        self.assertEqual(c["z"], -42.1)
        self.assertEqual((b["z"], b["hz"]), (12.5, 30.0))
        self.assertNotIn("z", k)

    def test_side_capsule_rotation(self):
        o = dict(CAPSULE, boxExtent=dict(CAPSULE["boxExtent"], rotation_x=10.0, rotation_y=90.0, rotation_z=30.0))
        self.assertEqual(build_data.shapes_of([o], 0, 0)[0]["rot"], -70.0)
        o = dict(CAPSULE, capsuleLength="1700.0")
        self.assertEqual(build_data.shapes_of([o], 0, 0)[0]["rot"], 0.0)

    def test_point_keeps_radius_and_adds_shapes(self):
        p = build_data.point_of({"name": "X", "location_x": 0, "location_y": 0, "objects": [BOX]}, 0, 0)
        self.assertEqual(p["r"], 88.0)
        self.assertEqual(p["shapes"][0]["kind"], "box")


class Camera(unittest.TestCase):
    # the two real samples in issue #271, with a map corner at (-1000, -2000) m
    def test_position_and_angles(self):
        a = {"name": "MapCameraLocation", "location_x": 21388.2, "location_y": -15047.2, "location_z": 6349.3,
             "rotation_x": 0.44, "rotation_y": -0.77, "rotation_z": 68.8}
        b = {"name": "MapCameraLocation", "location_x": 43072.5, "location_y": 65766.6, "location_z": 773.7,
             "rotation_x": 0.0, "rotation_y": 23.09, "rotation_z": -73.45}
        self.assertEqual(build_data.map_camera({"mapCameraActor": a}, -1000.0, -2000.0), {"x": 1213.9, "y": 1849.5, "z": 63.5, "yaw": 68.8, "pitch": -0.77})
        self.assertEqual(build_data.map_camera({"mapCameraActor": b}, -1000.0, -2000.0), {"x": 1430.7, "y": 2657.7, "z": 7.7, "yaw": -73.45, "pitch": 23.09})

    def test_none_without_numbers(self):
        for L in ({}, {"mapCameraActor": None}, {"mapCameraActor": {"name": "MapCameraLocation"}}, {"mapCameraActor": {"location_x": "nan"}}):
            self.assertIsNone(build_data.map_camera(L, 0.0, 0.0))


class SquadmcHeightScale(unittest.TestCase):
    # Belaya (#393): z factor 1 with levels 0..726 -> 0.0726 m per unit, not 1 m
    def test_belaya_uses_level_range(self):
        self.assertAlmostEqual(build_data.squadmc_zscale({"scale": [1, 1, 1], "levels": [0, 726]}), 0.0726)

    def test_z_factor_still_applies(self):
        self.assertAlmostEqual(build_data.squadmc_zscale({"scale": [1, 1, 0.1], "levels": [0, 1000]}), 0.01)

    def test_fallback_without_levels(self):
        self.assertEqual(build_data.squadmc_zscale({"scale": [1, 1, 0.1]}), 0.1)
        self.assertEqual(build_data.squadmc_zscale({}), 0.1)


class Zones(unittest.TestCase):
    def test_protection_box(self):
        L = {"mapAssets": {"protectionZones": [{"displayName": "Team1 Protection Zone", "deployableLockDistance": 15000, "teamid": "1",
             "objects": [{"objectName": "Box", "isSphere": False, "sphereRadius": 35580.89, "location_x": -134448.05, "location_y": -151368.39,
                          "isBox": True, "boxExtent": {"extent_x": 25000, "extent_y": 25000, "extent_z": 4000, "rotation_x": 0, "rotation_y": 0,
                                                       "rotation_z": 9.999999046325684}, "isCapsule": False}]}]}}
        z = build_data.protection_zones(L, -1990.0, -1999.0)[0]
        self.assertEqual((z["team"], z["r"], z["lockDistance"]), (1, 355.8, 150.0))
        self.assertEqual(z["shapes"], [{"kind": "box", "x": 645.5, "y": 485.3, "hx": 250.0, "hy": 250.0, "rot": 10.0, "hz": 40.0}])

    def test_no_deploy(self):
        L = {"capturePoints": {"destructionObject": {"noDeployZones": [{"name": "BP_NoDeployZone_X_29", "objects": [
            {"location_x": -97040, "location_y": -57810, "sphereRadius": "68516.59", "boxExtent": {"location_x": 26584, "location_y": 62824, "location_z": 6400}},
            {"location_x": -92600, "location_y": -56420, "sphereRadius": "69.28", "boxExtent": {"location_x": 40, "location_y": 40, "location_z": 40}}]}]}}}
        z = build_data.no_deploy_zones(L, -1000.0, -1000.0)
        self.assertEqual(z, [{"name": "BP_NoDeployZone_X_29", "shapes": [{"kind": "box", "x": 29.6, "y": 421.9, "hx": 265.8, "hy": 628.2, "rot": 0.0}]}])
        self.assertEqual(build_data.no_deploy_zones({}, 0, 0), [])
        # SquadCalc's layer data (Narva Destruction): full-size box plus a 1 cm marker that is skipped
        L = {"capturePoints": {"destructionObject": {"noDeployZones": [{"name": "NoDeployPrePhase2", "objects": [
            {"location_x": 12826.93, "location_y": 53928.84, "boxExtent": {"location_x": 30000, "location_y": 50000, "location_z": 6000}},
            {"location_x": 12826.93, "location_y": 53928.84, "boxExtent": {"location_x": 1, "location_y": 1, "location_z": 1}}]}]}}}
        self.assertEqual(build_data.no_deploy_zones(L, 0.0, 0.0),
                         [{"name": "NoDeployPrePhase2", "shapes": [{"kind": "box", "x": 128.3, "y": 539.3, "hx": 300.0, "hy": 500.0, "rot": 0.0}]}])

    def test_round_timer(self):
        L = {"capturePoints": {"destructionObject": {"roundTimerIncrease": 1980, "timerIncreasePerPhaseActive": True}}}
        self.assertEqual(build_data.round_timer(L), {"timeLimit": None, "roundTimerIncrease": 1980})
        self.assertEqual(build_data.round_timer({"capturePoints": {}}), {"timeLimit": None, "roundTimerIncrease": None})

    def test_picture_named_after_content(self):
        # the app keeps a map picture for good once it has it, so a new picture needs a new name
        with tempfile.TemporaryDirectory() as d:
            a = build_data.put_image(Path(d), build_data.webp(build_data.Image.new("RGB", (8, 8), "red")))
            b = build_data.put_image(Path(d), build_data.webp(build_data.Image.new("RGB", (8, 8), "blue")))
            self.assertNotEqual(a, b)
            self.assertTrue((Path(d) / a).is_file() and a.startswith("minimap-") and a.endswith(".webp"))

    def test_images_past_the_edge(self):
        # Manicouagan Seed v1 sticks 12 m past SquadCalc's image: still covered
        self.assertTrue(build_data.covers((-2016, -2016, 2015, 2015), (-401.2, 262.2, 1363.8, 2027.2)))
        self.assertFalse(build_data.covers((0, 0, 100, 100), (50, 50, 150, 150)))
        from PIL import Image
        im = Image.new("L", (4, 4))
        im.putpixel((3, 3), 200)
        out = build_data.padded(im, (2.0, 2.0, 8.0, 8.0), (6, 6), Image.NEAREST)
        self.assertEqual(out.getpixel((5, 5)), 200)  # the edge pixel is stretched outward
        self.assertEqual(out.getpixel((0, 0)), 0)

    def test_map_frames_are_square(self):
        # Skorpo's corners as SquadCalc has them, and a square map given from its other corner
        self.assertEqual(build_data.square_frame((-3611, -3293), (3238, 3576)), (-3611, -3293, 3258, 3576))
        self.assertEqual(build_data.square_frame((100, 100), (-100, -100)), (-100, -100, 100, 100))

    def test_wiki_aliases(self):
        self.assertEqual(list(build_data.wiki_names("Manicouagan_AAS_v1")), ["manicouagan_aas_v1.jpg", "manic_aas_v1.jpg"])
        self.assertEqual(list(build_data.wiki_names("Narva_RAAS_v1")), ["narva_raas_v1.jpg"])


if __name__ == "__main__":
    unittest.main()
