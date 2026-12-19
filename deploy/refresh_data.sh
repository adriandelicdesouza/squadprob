#!/usr/bin/env bash
# Weekly data refresh on the homeserver (squadprob-refresh.timer):
#   1. pull newer layers from SquadCalc's API when the game version changed (tools/squadcalc_sync.py)
#   2. rebuild map data if anything changed (deploy/build_data.sh), keeping the old precomputed grids
#   3. precompute terrain, exposure and travel grids for new or changed inputs (squadprob-precompute)
# Pass --force to rebuild everything.
set -uo pipefail
D=~/squadprob-data
R=~/squadprob
FORCE=${1:-}
BIN="$R/target/release/squadprob-precompute"

python3 "$R/tools/squadcalc_sync.py" --dir "$D/squadcalc" ${FORCE:+--force}
rc=$?
if [ $rc -eq 0 ] || [ -n "$FORCE" ] || [ ! -d "$D/build" ]; then
  bash "$R/deploy/build_data.sh" || exit 1
  # build_data.sh moved the previous build to build.old: carry its precomputed grids over so only
  # changed inputs are recomputed
  if [ -d "$D/build.old/precomputed" ] && [ ! -d "$D/build/precomputed" ]; then
    cp -a "$D/build.old/precomputed" "$D/build/precomputed"
  fi
elif [ $rc -ne 3 ]; then
  echo "SquadCalc sync failed (rc=$rc); keeping current data" >&2
fi

# keep the tool in step with the checkout (a no-op build when nothing changed)
CARGO=$(command -v cargo || echo "$HOME/.cargo/bin/cargo")
if [ -x "$CARGO" ]; then
  (cd "$R" && "$CARGO" build --release -q -p squadprob-precompute) || exit 1
fi
"$BIN" --data "$D/build" ${FORCE:+--force}
