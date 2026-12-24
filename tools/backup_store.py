#!/usr/bin/env python3
"""Backs up the saved matches, scenarios and learned weights on the homeserver.

    python3 tools/backup_store.py             make a backup if anything changed since the last one
    python3 tools/backup_store.py --check     read the newest backup back and compare it with the store

Each backup is one .tar.gz of <store>/v2, plain JSON files, so it does not depend on the app or server version.
Feeds and scenery next to it are left out: they are downloaded again when needed. A backup is read back
before it counts. The newest 30 are kept, and the newest of each of the last 12 months that have one.
Nothing in the store is ever changed.

To put everything back: stop squadprob.service, move <store>/v2 aside, unpack the backup in <store>, start the
service. For a single match, take its file out of matches/ and drop it on the app window.

deploy/install_backup.sh runs this every night.
"""
import argparse
import hashlib
import os
import sys
import tarfile
import time
from pathlib import Path

HOME = Path.home()
NAME = "squadprob-store-"
END = ".tar.gz"


def store_files(store):
    """Name in the archive -> sha256, for every file under <store>/v2."""
    out = {}
    for f in sorted((store / "v2").rglob("*")):
        # the server writes to a .tmp… file and renames it into place
        if f.is_file() and not f.is_symlink() and not f.name.startswith(".tmp"):
            out[f.relative_to(store).as_posix()] = hashlib.sha256(f.read_bytes()).hexdigest()
    return out


def archive_files(path):
    """The same for a backup. Raises when it can't be read to the end."""
    with tarfile.open(path, "r:gz") as tar:
        return {m.name: hashlib.sha256(tar.extractfile(m).read()).hexdigest() for m in tar if m.isfile()}


def backups(dest):
    """Oldest first: the names sort by time."""
    return sorted(p for p in dest.glob(f"{NAME}*{END}") if p.is_file())


def to_drop(names, days=30, months=12):
    """The backups past the limit, from names sorted oldest first."""
    keep = set(names[-days:]) if days else set()
    newest = {}
    for n in names:
        newest[n[len(NAME):len(NAME) + 6]] = n  # by year and month, the last one wins
    keep.update(newest[m] for m in sorted(newest)[-months:])
    return [n for n in names if n not in keep]


def newest_readable(dest):
    for p in reversed(backups(dest)):
        try:
            return p, archive_files(p)
        except (OSError, EOFError, tarfile.TarError) as e:
            print(f"cannot read {p.name}: {e}", file=sys.stderr)
    return None, None


def backup(store, dest, now=None):
    """Makes a backup and returns its path, or None when nothing changed."""
    want = store_files(store)
    if not want:
        raise SystemExit(f"nothing to back up in {store / 'v2'}: is the path right?")
    dest.mkdir(parents=True, exist_ok=True)
    os.chmod(dest, 0o700)
    if newest_readable(dest)[1] == want:
        return None
    stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime(now))
    path = dest / f"{NAME}{stamp}{END}"
    part = dest / f"{path.name}.part"
    try:
        with tarfile.open(part, "w:gz") as tar:
            for name in want:
                tar.add(store / name, arcname=name, recursive=False)
        # a match saved in the meantime may differ; every file has to be there and readable
        if set(archive_files(part)) != set(want):
            raise SystemExit("the backup does not hold every file; not kept")
        os.replace(part, path)
    finally:
        part.unlink(missing_ok=True)
    names = [p.name for p in backups(dest)]
    for name in to_drop(names):
        (dest / name).unlink()
    return path


def check(store, dest):
    path, have = newest_readable(dest)
    if path is None:
        raise SystemExit(f"no readable backup in {dest}")
    want = store_files(store)
    changed = sorted(n for n in want if have.get(n) != want[n])
    gone = sorted(n for n in have if n not in want)
    print(f"{path.name}: {len(have)} files, readable")
    print(f"changed or new in the store since: {len(changed)}, deleted since: {len(gone)}")
    return changed, gone


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--store", type=Path, default=HOME / "squadprob-data" / "store")
    ap.add_argument("--dest", type=Path, default=HOME / "squadprob-backups")
    ap.add_argument("--check", action="store_true")
    a = ap.parse_args()
    if a.check:
        check(a.store, a.dest)
        return
    path = backup(a.store, a.dest)
    print(f"wrote {path} ({path.stat().st_size} bytes)" if path else "nothing changed since the last backup")


if __name__ == "__main__":
    main()
