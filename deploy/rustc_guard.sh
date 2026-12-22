#!/bin/sh
# Stops a build before it fills the disk: cargo runs this in place of rustc (build.rustc-wrapper, set by
# install_disk_guard.sh) and it refuses to compile while less than 10 GB is free.
min_gb=${SQUADPROB_MIN_FREE_GB:-10}
free_kb=$(df --output=avail -k . 2>/dev/null | tail -n 1 | tr -d ' ')
if [ -n "$free_kb" ] && [ "$free_kb" -lt $((min_gb * 1024 * 1024)) ]; then
  echo "error: build stopped, only $((free_kb / 1024 / 1024)) GB is free on this disk (it needs $min_gb GB)." >&2
  echo "Clear target folders you no longer need. Idle ones are cleared every 10 minutes; to do it now, run:" >&2
  echo "  python3 $(dirname "$0")/disk_sweep.py --repo ~/squadprob --idle-hours 0.3" >&2
  exit 1
fi
exec "$@"
