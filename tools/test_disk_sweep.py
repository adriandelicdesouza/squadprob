"""python3 -m unittest tools/test_disk_sweep.py"""
import fcntl
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import disk_sweep as ds  # noqa: E402

GUARD = Path(__file__).resolve().parent.parent / "deploy" / "rustc_guard.sh"
HOUR = 3600


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", *args],
                   check=True, capture_output=True)


def make_build(tree, profile="debug", hours_ago=10.0):
    build = tree / "target" / profile
    (build / "deps").mkdir(parents=True)
    (tree / "target" / "CACHEDIR.TAG").write_text("tag")
    for name in (".cargo-lock", ".cargo-build-lock", "squadprob-precompute", "deps/big.rlib"):
        (build / name).write_bytes(b"x" * 5000)
    when = time.time() - hours_ago * HOUR
    for path in build.rglob("*"):
        os.utime(path, (when, when))
    return build


class Sweep(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name).resolve() / "squadprob"
        self.repo.mkdir()
        git(self.repo, "init", "-q")
        git(self.repo, "commit", "-q", "--allow-empty", "-m", "x")
        self.copy = self.repo / ".claude" / "worktrees" / "a b"
        git(self.repo, "worktree", "add", "-q", "-b", "copy", str(self.copy))

    def sweep(self, free_gb=100, **kw):
        return ds.sweep(self.repo, free=free_gb * ds.GB, **kw)

    def test_clears_idle_builds_everywhere_and_keeps_the_rest(self):
        main, triple = make_build(self.repo, "release"), make_build(self.copy, "x86_64-pc-windows-msvc/release")
        (self.copy / "work.rs").write_text("uncommitted")
        self.assertGreater(self.sweep(), 0)
        for build in (main, triple):
            self.assertFalse((build / "deps").exists())
            self.assertTrue((build / "squadprob-precompute").exists())
        self.assertEqual((self.copy / "work.rs").read_text(), "uncommitted")
        self.assertEqual(self.sweep(), 0)

    def test_recent_build_goes_only_when_the_disk_is_low(self):
        build = make_build(self.copy, hours_ago=1)
        self.sweep(free_gb=100)
        self.assertTrue((build / "deps").exists())
        self.sweep(free_gb=5)
        self.assertFalse((build / "deps").exists())

    def test_build_of_the_last_minutes_stays_even_when_low(self):
        build = make_build(self.copy, hours_ago=0.1)
        self.sweep(free_gb=5)
        self.assertTrue((build / "deps").exists())

    def test_running_build_stays(self):
        build = make_build(self.copy)
        with open(build / ".cargo-build-lock", "r+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.assertEqual(self.sweep(), 0)
        self.assertTrue((build / "deps" / "big.rlib").exists())

    def test_build_with_a_running_program_stays(self):
        build = make_build(self.copy)
        program = build / "deps" / "sleep"  # keeps its name: some systems ship one binary for many tools
        shutil.copy2(shutil.which("sleep"), program)
        os.utime(program, (0, 0))
        proc = subprocess.Popen([str(program), "60"])
        try:
            self.assertEqual(self.sweep(), 0)
            self.assertIsNone(proc.poll(), "the test program should still be running")
            self.assertTrue(program.exists())
        finally:
            proc.kill()
            proc.wait()

    def test_dry_run_and_foreign_target_folders_are_left_alone(self):
        build = make_build(self.copy)
        self.assertGreater(self.sweep(dry_run=True), 0)
        self.assertTrue((build / "deps").exists())
        (self.copy / "target" / "CACHEDIR.TAG").unlink()
        self.assertEqual(self.sweep(), 0)
        self.assertTrue((build / "deps").exists())


class Guard(unittest.TestCase):
    def run_guard(self, min_gb):
        return subprocess.run(["sh", str(GUARD), "echo", "compiled"], capture_output=True, text=True,
                              env={**os.environ, "SQUADPROB_MIN_FREE_GB": str(min_gb)})

    def test_compiles_with_room_and_stops_without(self):
        self.assertEqual(self.run_guard(0).stdout, "compiled\n")
        full = self.run_guard(10 ** 6)
        self.assertEqual((full.returncode, full.stdout), (1, ""))
        self.assertIn("build stopped", full.stderr)


if __name__ == "__main__":
    unittest.main()
