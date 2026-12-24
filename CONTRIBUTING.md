# Working on squadprob

Coding agents: read [AGENTS.md](AGENTS.md) too.

## Branches
- `main` is the only long-lived branch. It always builds, and every release and every homeserver deploy
  comes from it. Nobody pushes to it directly.
- Everything else is a short-lived branch cut from the latest `main`, one per issue: `feat/…`, `fix/…`,
  `docs/…` or `chore/…`. Claude's cloud sessions are given names like `claude/project-thread-…`; those
  follow the same rules.
- A branch is deleted once its PR is merged. Start the next piece of work from `main` again.

```
git fetch origin main
git switch -c fix/short-name origin/main
```

## Pull requests
1. Open an issue first, and put `Closes #N` in the PR.
2. Keep to one issue per PR. The PR title becomes the commit on `main`, so say what changes in the app.
3. The `CI passed` check must be green: Rust tests, Python tests, and both Windows builds. Each PR build
   attaches the zips, so a change can be tried before it is merged.
4. Squash merge.

Don't run `cargo fmt` over the repo: it is not rustfmt-clean, and the diff would bury the change. Never
commit game assets (minimaps, heightmaps, icons).

## Releases
Versions follow semver: patch for fixes, minor for features, major for a new generation of the app.

1. In one PR, bump `[workspace.package] version` in `Cargo.toml`, run `cargo check` to update
   `Cargo.lock`, and write `docs/releases/v<version>.md`. CI fails if the notes are missing.
2. Merge it. The build of `main` sees a version without a tag, so it creates the tag and publishes the
   release with both zips and their checksums.

So merging a version bump is what publishes. Versions like `3.4.0-rc.1` become prereleases. A tag pushed by
hand still works if it matches the version in `Cargo.toml`.

To fix a bad release, fix it on `main` and release the next patch version. Tags are never moved.

## Disk space
A build folder is several gigabytes and every work copy has its own, which has filled the homeserver before.
So on any of our machines (the homeserver, the Surface, the desktop):

- **Build elsewhere if you can.** CI builds every PR, and Claude's cloud sessions have their own disk.
- **Check first.** Run `df -h .` before building or copying anything large. Under 25 GB free, clear idle
  builds before starting (`python3 tools/disk_sweep.py --idle-hours 0.3`). Under 10 GB, don't build.
- **Clean up in the same session.** Finished, paused or abandoned, run `cargo clean` in the work copy, and
  delete the archives, downloads and scratch data the work made. Once the PR is merged, remove the work copy
  too: `git worktree remove <path>`.
- **Only remove what is yours.** Never remove uncommitted work, another session's work copy, map data, or
  Docker volumes.

The homeserver enforces the build part itself, for `~/squadprob` and its worktrees: a timer clears build
output that has been idle for 2 hours (20 minutes when less than 25 GB is free), and builds stop with an
error when less than 10 GB is free. Worktrees must be inside `~/squadprob` for the stop to work.
`bash deploy/install_disk_guard.sh` installs or updates it, and `--uninstall` removes it.

## Homeserver
`~/squadprob` on the homeserver is a checkout of `main`. After a merge that touches `server/`, `tools/` or
`deploy/`:

```
cd ~/squadprob && git pull --ff-only && systemctl --user restart squadprob.service
```

Add `bash deploy/refresh_data.sh --force` if the built map data changed.

### Backup of the saved matches
`bash deploy/install_backup.sh` installs a timer that backs up the saved matches, scenarios and learned weights
every night at 03:30 to `~/squadprob-backups`, when something changed. The newest 30 are kept, and the last one
of each month for a year. `python3 tools/backup_store.py --check` reads the newest one back; the same file says how
to restore.

The backups are the plain JSON files, so they don't depend on the version that made them. Newer versions must keep
opening them: `crates/core/tests/old_saves.rs` loads made-up matches written by old versions.
