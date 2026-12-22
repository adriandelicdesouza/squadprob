# Working on squadprob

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

## Homeserver
`~/squadprob` on the homeserver is a checkout of `main`. After a merge that touches `server/`, `tools/` or
`deploy/`:

```
cd ~/squadprob && git pull --ff-only && systemctl --user restart squadprob.service
```

Add `bash deploy/refresh_data.sh --force` if the built map data changed.
