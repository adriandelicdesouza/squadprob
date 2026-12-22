# squadprob

Read [CONTRIBUTING.md](CONTRIBUTING.md) before branching, opening a PR or releasing, and [README.md](README.md)
for the layout and how to run it.

- Branch from `origin/main` and open PRs into `main`. Never push to `main` directly.
- Squash merge once `CI passed` is green. If `Closes #N` did not close the issue, close it by hand.
- Merging a version bump publishes a release, so only bump the version when a release is wanted.
- Never run `cargo fmt`, and never commit game assets.
