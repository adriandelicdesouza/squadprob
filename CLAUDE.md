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

## Multi-agent orchestration workflow
- The orchestrator coordinates parallel Gemini subagents in isolated git worktrees (`.claude/worktrees/<name>`), each owning a focused set of GitHub issues.
- Subagents may invoke lightweight Claude Code (`claude -p --model haiku`) helpers to gather info, cross-check, and iterate on fixes.
- Each subagent posts start/progress comments and PR links directly on its assigned GitHub issues, runs `cargo test`, and cleans up `target/` and its worktree when finished.
