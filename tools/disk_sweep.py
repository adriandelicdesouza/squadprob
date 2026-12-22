#!/usr/bin/env python3
"""Clears squadprob build output nobody is using, so work copies can't fill the disk.

    python3 tools/disk_sweep.py --dry-run     say what would go
    python3 tools/disk_sweep.py               clear it

Looks at the cargo `target` folder of a checkout and of every git worktree that belongs to it. A build is
cleared once it has been idle for --idle-hours, or for --low-idle-minutes when the disk has less than
--low-gb free. Only cargo's own output goes: never source, uncommitted work, map data or Docker. A build
that is running, or whose programs are running, is left alone, and so is the squadprob-precompute program
that the weekly data refresh uses. What is cleared comes back with the next build.

deploy/install_disk_guard.sh runs this every 10 minutes on the homeserver.
"""
import argparse
import fcntl
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

GB = 1024 ** 3
KEEP = {"squadprob-precompute"}


def worktrees(repo):
    """The checkout and all its git worktrees that still exist."""
    out = subprocess.run(["git", "-C", str(repo), "worktree", "list", "--porcelain", "-z"],
                         check=True, capture_output=True, text=True).stdout
    paths = [Path(f[len("worktree "):]) for f in out.split("\0") if f.startswith("worktree ")]
    return [p for p in paths if p.is_dir()]


def builds(tree):
    """Build folders in a tree: target/debug, target/release, target/<triple>/release and so on."""
    target = tree / "target"
    # cargo tags the folders it creates; anything else called `target` is not ours to touch
    if target.is_symlink() or not (target / "CACHEDIR.TAG").is_file():
        return []
    found = [*target.glob("*/.cargo-lock"), *target.glob("*/*/.cargo-lock")]
    return sorted(lock.parent for lock in found if not lock.parent.is_symlink())


def is_lock(path):
    return path.name.startswith(".cargo") and path.name.endswith("lock")


def measure(build):
    """(bytes on disk, time of the last write) for the parts of a build that would be cleared."""
    size, newest, seen = 0, 0.0, set()
    for root, _, files in os.walk(build):
        for name in files:
            path = Path(root, name)
            try:
                st = path.lstat()
            except FileNotFoundError:
                continue
            newest = max(newest, st.st_mtime)
            if Path(root) == build and (name in KEEP or is_lock(path)):
                continue
            # cargo hard links its programs into place: count each file once
            if st.st_ino not in seen:
                seen.add(st.st_ino)
                size += st.st_blocks * 512
    return size, newest


def running_in(build):
    """True if a process runs a program from the build or has it as its working folder."""
    prefix = str(build.resolve()) + os.sep
    for proc in Path("/proc").glob("[0-9]*"):
        for link in ("exe", "cwd"):
            try:
                if (os.readlink(proc / link) + os.sep).startswith(prefix):
                    return True
            except OSError:
                pass  # gone, or another user's
    return False


def clear(build):
    """Empties a build while holding cargo's locks. False if a build or program is using it."""
    held = []
    try:
        for path in build.iterdir():
            if is_lock(path):
                lock = open(path, "r+")
                held.append(lock)
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    return False
        if running_in(build):
            return False
        for path in list(build.iterdir()):
            if is_lock(path) or path.name in KEEP:
                continue
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            else:
                path.unlink()
        return True
    finally:
        for lock in held:
            lock.close()


def sweep(repo, idle_hours=6, low_gb=25, low_idle_minutes=20, dry_run=False, free=None, now=None):
    """Clears idle builds, returns the bytes freed (or that would be)."""
    free = shutil.disk_usage(repo).free if free is None else free
    now = time.time() if now is None else now
    low = free < low_gb * GB
    limit = low_idle_minutes * 60 if low else idle_hours * 3600
    freed = 0
    for tree in worktrees(repo):
        for build in builds(tree):
            size, newest = measure(build)
            idle = now - newest
            if size == 0 or idle < limit:
                continue
            if dry_run:
                verdict = "would clear"
            else:
                try:
                    verdict = "cleared" if clear(build) else "in use, kept"
                except OSError as e:
                    print(f"could not clear {build}: {e}", file=sys.stderr)
                    continue
            if verdict != "in use, kept":
                freed += size
            print(f"{verdict}: {build} ({size / GB:.1f} GB, idle {idle / 3600:.1f} h)")
    if freed or low:
        print(f"{free / GB:.0f} GB was free{' (low)' if low else ''}, "
              f"{freed / GB:.1f} GB {'would be ' if dry_run else ''}cleared")
    return freed


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--repo", type=Path, default=Path(__file__).resolve().parent.parent)
    ap.add_argument("--idle-hours", type=float, default=6)
    ap.add_argument("--low-gb", type=float, default=25)
    ap.add_argument("--low-idle-minutes", type=float, default=20)
    ap.add_argument("--dry-run", action="store_true")
    a = ap.parse_args()
    sweep(a.repo, a.idle_hours, a.low_gb, a.low_idle_minutes, a.dry_run)


if __name__ == "__main__":
    main()
