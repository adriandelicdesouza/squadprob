# squadprob

Read [CONTRIBUTING.md](CONTRIBUTING.md) before branching, opening a PR or releasing, and [README.md](README.md)
for the layout and how to run it. [AGENTS.md](AGENTS.md) holds the build rules: hard limits, how the interface
behaves, code that is easy to get wrong, and testing.

- Branch from `origin/main` and open PRs into `main`. Never push to `main` directly.
- Squash merge once `CI passed` is green. If `Closes #N` did not close the issue, close it by hand.
- Merging a version bump publishes a release, so only bump the version when a release is wanted.
- Never run `cargo fmt`, and never commit game assets.
- Never fill a disk: check `df -h .` before building, and before you finish run `cargo clean` in your work copy
  and delete whatever else the work created. See "Disk space" in CONTRIBUTING.md.
