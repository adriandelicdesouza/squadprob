"""python3 -m unittest tools/test_backup_store.py"""
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import backup_store as bs  # noqa: E402

DAY = 86400
T0 = 1_800_000_000


class Backup(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.store, self.dest = Path(tmp.name) / "store", Path(tmp.name) / "backups"
        self.match = self.store / "v2" / "matches" / "a.json"
        self.match.parent.mkdir(parents=True)
        self.match.write_text('{"id": "a"}')
        (self.store / "v2" / "weights").mkdir()
        (self.store / "v2" / "weights" / "global.json").write_text("{}")
        (self.store / "feeds").mkdir()
        (self.store / "feeds" / "big.bin").write_bytes(b"x")

    def test_a_backup_unpacks_to_what_was_saved(self):
        (self.match.parent / ".tmpab12").write_text("half")  # an upload in progress
        path = bs.backup(self.store, self.dest, T0)
        back = self.dest.parent / "back"
        with tarfile.open(path) as tar:
            tar.extractall(back, filter="data")
        self.assertEqual((back / "v2" / "matches" / "a.json").read_text(), '{"id": "a"}')
        self.assertEqual(bs.store_files(back), bs.store_files(self.store))
        self.assertFalse((back / "feeds").exists())
        self.assertFalse((back / "v2" / "matches" / ".tmpab12").exists())
        self.assertEqual(bs.check(self.store, self.dest), ([], []))

    def test_only_changes_make_a_new_one(self):
        self.assertIsNotNone(bs.backup(self.store, self.dest, T0))
        self.assertIsNone(bs.backup(self.store, self.dest, T0 + DAY))
        self.match.write_text('{"id": "a", "revision": 2}')
        self.assertIsNotNone(bs.backup(self.store, self.dest, T0 + 2 * DAY))
        self.match.unlink()
        self.assertEqual(bs.check(self.store, self.dest), ([], ["v2/matches/a.json"]))

    def test_an_empty_store_stops_and_deletes_nothing(self):
        bs.backup(self.store, self.dest, T0)
        for f in list((self.store / "v2").rglob("*.json")):
            f.unlink()
        with self.assertRaises(SystemExit):
            bs.backup(self.store, self.dest, T0 + DAY)
        self.assertEqual(len(bs.backups(self.dest)), 1)

    def test_a_broken_backup_is_replaced_by_a_new_one(self):
        first = bs.backup(self.store, self.dest, T0)
        first.write_bytes(first.read_bytes()[:40])
        self.assertIsNotNone(bs.backup(self.store, self.dest, T0 + DAY))
        self.assertEqual(bs.check(self.store, self.dest), ([], []))

    def test_keeps_the_last_30_and_one_a_month(self):
        names = [f"{bs.NAME}2027{m:02}{d:02}-030000{bs.END}" for m in range(1, 7) for d in range(1, 29)]
        left = [n for n in names if n not in bs.to_drop(names)]
        self.assertEqual(left[-30:], names[-30:])
        # January to April by their last backup; May and June are within the 30
        self.assertEqual([n[len(bs.NAME):][4:8] for n in left[:-30]], ["0128", "0228", "0328", "0428"])


if __name__ == "__main__":
    unittest.main()
