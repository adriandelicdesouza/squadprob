#!/usr/bin/env bash
# Installs (or updates) the nightly backup of the saved matches on the homeserver (tools/backup_store.py),
# and makes the first one. A copy is installed, so it doesn't depend on what the checkout has out.
# Remove it with --uninstall; the backups in ~/squadprob-backups stay.
set -euo pipefail
SRC=$(cd "$(dirname "$0")/.." && pwd)
LIB=$HOME/.local/share/squadprob-backup
UNITS=$HOME/.config/systemd/user

if [ "${1:-}" = --uninstall ]; then
  systemctl --user disable --now squadprob-backup.timer || true
  rm -f "$UNITS"/squadprob-backup.{service,timer}
  rm -rf "$LIB"
  systemctl --user daemon-reload
  echo "backup removed; the backups made so far are still in ~/squadprob-backups"
  exit
fi

mkdir -p "$LIB" "$UNITS"
install -m 755 "$SRC/tools/backup_store.py" "$LIB/"
install -m 644 "$SRC"/deploy/squadprob-backup.{service,timer} "$UNITS/"
systemctl --user daemon-reload
systemctl --user enable --now squadprob-backup.timer
systemctl --user start squadprob-backup.service
python3 "$LIB/backup_store.py" --check
systemctl --user list-timers squadprob-backup.timer --no-pager
