"""python3 -m unittest tools/test_build_data.py  (needs Pillow, like build_data.py)"""
import sys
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

    def test_side_capsule_rotation(self):
        o = dict(CAPSULE, boxExtent=dict(CAPSULE["boxExtent"], rotation_x=10.0, rotation_y=90.0, rotation_z=30.0))
        self.assertEqual(build_data.shapes_of([o], 0, 0)[0]["rot"], -70.0)
        o = dict(CAPSULE, capsuleLength="1700.0")
        self.assertEqual(build_data.shapes_of([o], 0, 0)[0]["rot"], 0.0)

    def test_point_keeps_radius_and_adds_shapes(self):
        p = build_data.point_of({"name": "X", "location_x": 0, "location_y": 0, "objects": [BOX]}, 0, 0)
        self.assertEqual(p["r"], 88.0)
        self.assertEqual(p["shapes"][0]["kind"], "box")


if __name__ == "__main__":
    unittest.main()
