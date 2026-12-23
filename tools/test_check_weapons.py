"""Tests for tools/check_weapons.py: parsing, sanity checks and upstream comparison, all offline.

  python3 -m unittest tools/test_check_weapons.py
"""
import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_weapons as cw  # noqa: E402

SAMPLE = """
pub const WEAPONS: [Weapon; 2] = [
    Weapon { name: "Mortar", velocity: 110.0, gravity_scale: 1.0, min_distance: 51.0, moa: 50.0, damage: Damage { max: 350.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High, decel: 0.0, decel_time: 0.0, min_elev: 45.0, max_elev: 88.875, readout_offset: 0.0 },
    Weapon { name: "UB-32", velocity: 300.0, gravity_scale: 2.0, min_distance: 0.0, moa: 300.0, damage: Damage { max: 115.0, start: 5.0, end: 18.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 50.0, decel_time: 2.0, min_elev: -25.0, max_elev: 35.0, readout_offset: 0.0 },
];
"""


def upstream_of(parsed):
    return [dict(w, damage=dict(w["damage"])) for w in parsed["weapons"]]


class ParseTests(unittest.TestCase):
    def test_parses_entries(self):
        p = cw.parse(SAMPLE)
        self.assertEqual(p["declared"], 2)
        self.assertEqual([w["name"] for w in p["weapons"]], ["Mortar", "UB-32"])
        ub = p["weapons"][1]
        self.assertEqual(ub["unit"], "Degrees")
        self.assertEqual(ub["arc"], "Low")
        self.assertEqual(ub["decel_time"], 2.0)
        self.assertEqual(ub["damage"], {"max": 115.0, "start": 5.0, "end": 18.0, "falloff": 1.0})
        self.assertEqual(ub["min_elev"], -25.0)

    def test_missing_table_raises(self):
        with self.assertRaises(ValueError):
            cw.parse("const X: u32 = 1;")

    def test_entry_missing_field_raises(self):
        bad = SAMPLE.replace("readout_offset: 0.0 },", "},", 1)
        with self.assertRaises(ValueError):
            cw.parse(bad)

    def test_parses_real_table(self):
        real = (Path(__file__).resolve().parent.parent / "crates/core/src/mortar.rs").read_text()
        p = cw.parse(real)
        self.assertEqual(len(p["weapons"]), p["declared"])
        self.assertEqual(cw.sanity(p), [])


class SanityTests(unittest.TestCase):
    def test_clean_table_has_no_problems(self):
        self.assertEqual(cw.sanity(cw.parse(SAMPLE)), [])

    def test_flags_bad_values(self):
        p = cw.parse(SAMPLE)
        p["weapons"][0]["min_elev"] = 90.0
        p["weapons"][1]["decel_time"] = 0.0
        problems = cw.sanity(p)
        self.assertTrue(any("min_elev" in x for x in problems))
        self.assertTrue(any("decel" in x for x in problems))

    def test_flags_count_and_duplicates(self):
        p = cw.parse(SAMPLE)  # declares 2
        p["weapons"].append(dict(p["weapons"][0]))  # now 3 entries, a duplicate of Mortar
        problems = cw.sanity(p)
        self.assertIn("table declares 2 weapons, found 3", problems)
        self.assertTrue(any("duplicate name: Mortar" in x for x in problems))


class CompareTests(unittest.TestCase):
    def test_identical_upstream_has_no_drift(self):
        p = cw.parse(SAMPLE)
        self.assertEqual(cw.compare(p, upstream_of(p)), [])

    def test_reports_changed_field_and_missing_names(self):
        p = cw.parse(SAMPLE)
        up = upstream_of(p)
        up[0]["velocity"] = 120.0
        up[1]["damage"]["max"] = 999.0
        up.append({"name": "New", "velocity": 1.0})
        diffs = cw.compare(p, up)
        self.assertIn("Mortar: velocity table=110.0 upstream=120.0", diffs)
        self.assertIn("UB-32: damage.max table=115.0 upstream=999.0", diffs)
        self.assertIn("New: in upstream, missing from table", diffs)

    def test_tolerance_and_partial_upstream(self):
        p = cw.parse(SAMPLE)
        # Within tolerance: no field diff. UB-32 is absent upstream, so it is reported as table-only.
        self.assertEqual(
            cw.compare(p, [{"name": "Mortar", "velocity": 110.0004}]),
            ["UB-32: in table, missing from upstream"],
        )

    def test_load_upstream_shapes(self):
        self.assertEqual(cw.load_upstream({"weapons": [{"name": "a"}]}), [{"name": "a"}])
        with self.assertRaises(ValueError):
            cw.load_upstream({"nope": 1})


class MainTests(unittest.TestCase):
    def _run(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = cw.main(list(argv))
        return code, out.getvalue()

    def test_json_summary_and_exit_zero(self):
        with tempfile.TemporaryDirectory() as d:
            src = Path(d) / "mortar.rs"
            src.write_text(SAMPLE)
            code, out = self._run("--source", str(src), "--json")
        self.assertEqual(code, 0)
        data = json.loads(out)
        self.assertEqual(data["count"], 2)
        self.assertFalse(data["upstream_checked"])

    def test_drift_exit_two(self):
        with tempfile.TemporaryDirectory() as d:
            src = Path(d) / "mortar.rs"
            src.write_text(SAMPLE)
            up = Path(d) / "up.json"
            up.write_text(json.dumps([{"name": "Mortar", "velocity": 1.0}]))
            code, out = self._run("--source", str(src), "--upstream", str(up), "--json")
        self.assertEqual(code, 2)
        self.assertTrue(json.loads(out)["drift"])

    def test_unreadable_source_exit_one(self):
        code, _ = self._run("--source", "/nonexistent/mortar.rs")
        self.assertEqual(code, 1)


if __name__ == "__main__":
    unittest.main()
