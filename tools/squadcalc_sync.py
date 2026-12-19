#!/usr/bin/env python3
"""Refresh the SquadCalc layer cache from SquadCalc's public API (https://squadcalc.app, by
Maxime "sharkman" Boussard, MIT Non-Commercial; game data from the Squad SDK, (c) Offworld Industries).

build_data.py prefers these layers over the Squad Wiki pipeline (Oct 2024), so a refresh brings in new
layers, capture zones, lanes, factions and vehicles after a game update. Runs on the homeserver only.

Polite by design: the full layer pass runs only when SquadCalc's API version (= game version) changed
or with --force, one request per --interval seconds, and a file is rewritten only when its content changed.

  python3 tools/squadcalc_sync.py --dir ~/squadprob-data/squadcalc [--force] [--maps Narva,Harju]
Exit code 0 = something changed, 3 = nothing changed, 1 = error.
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "server"))
from feeds import SQUADCALC, SQUADCALC_MAPS, FeedError, http_json  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", required=True, help="SquadCalc cache dir (layers/ is written under it)")
    ap.add_argument("--force", action="store_true", help="fetch every layer even if the game version is unchanged")
    ap.add_argument("--maps", help="comma-separated SquadCalc map names (default: all)")
    ap.add_argument("--interval", type=float, default=1.0, help="seconds between requests")
    a = ap.parse_args()

    root = Path(a.dir)
    ldir = root / "layers"
    ldir.mkdir(parents=True, exist_ok=True)
    state_f = ldir / "_sync.json"
    try:
        state = json.loads(state_f.read_text())
    except (OSError, ValueError):
        state = {}

    last = [0.0]

    def get(path, **params):
        wait = last[0] + a.interval - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        last[0] = time.monotonic()
        q = "&".join(f"{k}={v}" for k, v in params.items())
        return http_json(f"{SQUADCALC}{path}" + (f"?{q}" if q else ""))

    try:
        health = get("/api/health")
    except FeedError as e:
        print(f"SquadCalc API unreachable: {e}", file=sys.stderr)
        return 1
    version = str(health.get("version", ""))
    if version and version == state.get("version") and not a.force and not a.maps:
        print(f"SquadCalc game version {version} unchanged since {state.get('synced')}; nothing to do")
        return 3

    maps = a.maps.split(",") if a.maps else SQUADCALC_MAPS
    changed = added = same = failed = 0
    for m in maps:
        try:
            layers = get("/api/get/layers", map=m)
        except FeedError as e:
            print(f"{m}: {e}", file=sys.stderr)
            failed += 1
            continue
        for entry in layers or []:
            raw = (entry or {}).get("rawName")
            if not raw or "/" in raw or raw.startswith("."):
                continue
            try:
                L = get("/api/get/layer", name=raw.lower())
            except FeedError as e:
                print(f"  {raw}: {e}", file=sys.stderr)
                failed += 1
                continue
            if not isinstance(L, dict) or not L.get("rawName") or not L.get("mapId"):
                failed += 1
                continue
            f = ldir / f"{L['rawName']}.json"
            body = json.dumps(L, sort_keys=True)
            try:
                old = json.dumps(json.loads(f.read_text()), sort_keys=True)
            except (OSError, ValueError):
                old = None
            if old == body:
                same += 1
                continue
            tmp = f.with_suffix(".tmp")
            tmp.write_text(body)
            tmp.replace(f)
            if old is None:
                added += 1
            else:
                changed += 1
            print(f"  {'new' if old is None else 'updated'} {L['rawName']}")
        print(f"{m}: {len(layers or [])} layers")
    if not a.maps and failed == 0:
        state = {"version": version, "synced": time.strftime("%Y-%m-%d %H:%M:%S")}
        state_f.write_text(json.dumps(state))
    print(f"SquadCalc {version}: {added} new, {changed} updated, {same} unchanged, {failed} failed")
    if failed and not (added or changed):
        return 1
    return 0 if (added or changed) else 3


if __name__ == "__main__":
    sys.exit(main())
