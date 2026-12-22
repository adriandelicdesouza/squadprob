#!/usr/bin/env bash
# Installs (or updates) the disk guard for ~/squadprob and its worktrees on the homeserver:
#   - a user timer that clears idle build output every 10 minutes (tools/disk_sweep.py)
#   - a cargo setting that stops builds while the disk is nearly full (deploy/rustc_guard.sh)
# Copies are installed, so the guard doesn't depend on what the checkout has out.
# Remove it with --uninstall.
set -euo pipefail
SRC=$(cd "$(dirname "$0")/.." && pwd)
REPO=${SQUADPROB_REPO:-$HOME/squadprob}
LIB=$HOME/.local/share/squadprob-disk-guard
UNITS=$HOME/.config/systemd/user
CONF=$REPO/.cargo/config.toml
MARK="# written by squadprob deploy/install_disk_guard.sh"

if [ "${1:-}" = --uninstall ]; then
  systemctl --user disable --now squadprob-disk-sweep.timer || true
  rm -f "$UNITS"/squadprob-disk-sweep.{service,timer}
  if grep -qsF "$MARK" "$CONF"; then rm -f "$CONF"; fi
  rm -rf "$LIB"
  systemctl --user daemon-reload
  echo "disk guard removed"
  exit
fi

if [ -e "$CONF" ] && ! grep -qF "$MARK" "$CONF"; then
  echo "$CONF exists and isn't ours; add build.rustc-wrapper to it by hand" >&2
  exit 1
fi

mkdir -p "$LIB" "$UNITS" "$REPO/.cargo"
install -m 755 "$SRC/tools/disk_sweep.py" "$SRC/deploy/rustc_guard.sh" "$LIB/"
install -m 644 "$SRC"/deploy/squadprob-disk-sweep.{service,timer} "$UNITS/"

# worktrees under the checkout pick this up too, because cargo reads the config of every parent folder
printf '%s\n[build]\nrustc-wrapper = "%s"\n' "$MARK" "$LIB/rustc_guard.sh" > "$CONF"
exclude=$(git -C "$REPO" rev-parse --path-format=absolute --git-path info/exclude)
mkdir -p "$(dirname "$exclude")"
grep -qxF '/.cargo/' "$exclude" 2>/dev/null || echo '/.cargo/' >> "$exclude"

systemctl --user daemon-reload
systemctl --user enable --now squadprob-disk-sweep.timer
echo "disk guard installed; see what it cleared with: journalctl --user -u squadprob-disk-sweep"
