#!/usr/bin/env bash
# Rebuild map data on the homeserver. Sources are cached under ~/squadprob-data/src.
set -euo pipefail
D=~/squadprob-data
mkdir -p "$D/src"
cd "$D/src"
[ -d wiki ] || git clone --depth 1 https://github.com/Squad-Wiki-Editorial/squad-wiki-pipeline-map-data wiki
[ -d squadmc-maps ] || git clone --depth 1 https://github.com/Endebert/squadmc-maps squadmc-maps
[ -d squadcalc ] || git clone --depth 1 --filter=blob:none --sparse https://github.com/sh4rkman/SquadCalc squadcalc
(cd squadcalc && git sparse-checkout set src/data)
python3 ~/squadprob/tools/build_data.py \
  --wiki "$D/src/wiki/completed_output/_Current Version" \
  --squadmc "$D/src/squadmc-maps/public" \
  --squadcalc-maps "$D/src/squadcalc/src/data/maps.js" \
  --squadcalc-dir "$D/squadcalc" \
  --out "$D/build.new"
# the redrawn topographic base maps (#174), day and night, from the heightmap, minimap and the fetched 3D files
python3 ~/squadprob/tools/topo_base.py --data-dir "$D/build.new" --scenery-root "$D/store/scenery"
rm -rf "$D/build.old"; [ -d "$D/build" ] && mv "$D/build" "$D/build.old"; mv "$D/build.new" "$D/build"
echo "data built at $D/build"
