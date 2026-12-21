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

# keep SquadCalc's maps.js current: the sync takes its map list from it, build_data its map frames.
# A failed update only means last week's list is used.
SC_SRC="$D/src/squadcalc"
if [ -d "$SC_SRC/.git" ]; then
  { git -C "$SC_SRC" fetch -q --depth 1 origin HEAD && git -C "$SC_SRC" reset -q --hard FETCH_HEAD; } \
    || echo "could not update $SC_SRC; using the checked-out maps.js" >&2
fi
MAPS_JS="$SC_SRC/src/data/maps.js"

# maps SquadCalc no longer offers are skipped and logged, so they don't hold back the rebuild
python3 "$R/tools/squadcalc_sync.py" --dir "$D/squadcalc" ${FORCE:+--force} ${MAPS_JS:+--maps-js "$MAPS_JS"}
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
