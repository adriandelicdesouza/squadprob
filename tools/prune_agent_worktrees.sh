#!/usr/bin/env bash
# Prune agent worktrees under .claude/worktrees/ that are finished.
#
# A worktree is removed only when ALL of these hold:
#   - it is not locked (git worktree lock)
#   - its branch is merged into origin/main, or it has no branch (detached)
#   - it has no uncommitted changes
#
# Each removed worktree takes its target/ build directory with it (typically
# 4-5 GB per worktree for a debug build).
#
# Default is a dry run. Pass --apply to actually remove.

set -euo pipefail

apply=0
[[ "${1:-}" == "--apply" ]] && apply=1

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"
git fetch -q origin main

worktree_root="$repo_root/.claude/worktrees"
[[ -d "$worktree_root" ]] || { echo "No worktrees directory: $worktree_root"; exit 0; }

is_locked() {
  # git worktree list --porcelain prints "locked" on a line for locked trees.
  git worktree list --porcelain | awk -v p="$1" '
    $1=="worktree" {cur=$2}
    $1=="locked" && cur==p {found=1}
    END {exit !found}'
}

merged_into_main() {
  # True if the branch tip is reachable from origin/main.
  git merge-base --is-ancestor "$1" origin/main
}

removed=0
kept=0

while IFS= read -r -d '' wt; do
  [[ -d "$wt" ]] || continue
  branch="$(git -C "$wt" symbolic-ref --short -q HEAD || true)"
  reason=""

  if is_locked "$wt"; then
    reason="locked"
  elif [[ -n "$(git -C "$wt" status --porcelain)" ]]; then
    reason="uncommitted changes"
  elif [[ -z "$branch" ]]; then
    reason="detached HEAD, no branch (treated as finished)"
  elif ! merged_into_main "$branch"; then
    reason="branch $branch not merged into origin/main"
  fi

  if [[ -n "$reason" ]]; then
    echo "KEEP   $wt ($reason)"
    kept=$((kept + 1))
    continue
  fi

  if (( apply )); then
    git worktree remove "$wt"
    echo "REMOVED $wt (branch ${branch:-none})"
  else
    echo "WOULD REMOVE $wt (branch ${branch:-none})"
  fi
  removed=$((removed + 1))
done < <(find "$worktree_root" -mindepth 1 -maxdepth 1 -type d -print0)

git worktree prune
echo
if (( apply )); then
  echo "Removed: $removed   Kept: $kept"
else
  echo "Dry run. Would remove: $removed   Kept: $kept   (re-run with --apply to remove)"
fi
