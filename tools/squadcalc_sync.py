#!/usr/bin/env python3
"""Refresh the SquadCalc layer cache from SquadCalc's public API (https://squadcalc.app, by
Maxime "sharkman" Boussard, MIT Non-Commercial; game data from the Squad SDK, (c) Offworld Industries).

With --maps-js it also fetches each map's picture (basemap.webp, 4096 px) and heightmap when they are new.
build_data.py prefers these layers over the Squad Wiki pipeline (Oct 2024), so a refresh brings in new
layers, capture zones, lanes, factions and vehicles after a game update. Runs on the homeserver only.

Polite by design: the full layer pass runs only when SquadCalc's API version (= game version) changed
or with --force, one request per --interval seconds, and a file is rewritten only when its content changed.

  python3 tools/squadcalc_sync.py --dir ~/squadprob-data/squadcalc [--force] [--maps Narva,Harju]
      [--maps-js ~/squadprob-data/src/squadcalc/src/data/maps.js]

The map list comes from SquadCalc's own src/data/maps.js (vanilla maps) when --maps-js is given, else the
built-in list. A map SquadCalc no longer offers (HTTP 404, e.g. Belaya and Narva_f, removed in 2026) is
skipped and logged; any other per-map or per-layer error is logged and the rest is still synced.
Exit code 0 = something changed, 3 = nothing changed, 1 = SquadCalc unreachable or every map failed.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "server"))
from feeds import SQUADCALC, SQUADCALC_MAPS, FeedError, Scenery, http_json  # noqa: E402


def map_urls(path: Path) -> dict[str, str]:
    """Vanilla map names and their picture folders (mapURL) from SquadCalc's src/data/maps.js: entries that are not commented out and whose
    mapURL is not under /img/maps/MODS/. Empty when the file can't be read."""
    try:
        src = path.read_text()
    except OSError:
        return {}
    src = re.sub(r"/\*.*?\*/", "", src, flags=re.S)  # block comments
    src = re.sub(r"(^|\s)//.*$", r"\1", src, flags=re.M)  # line comments (not the // in a URL)
    urls: dict[str, str] = {}
    for m in re.finditer(r"\bname:\s*[\"'`]([^\"'`]+)[\"'`]\s*,\s*mapURL:\s*[\"'`]([^\"'`]+)[\"'`]", src):
        name, url = m.group(1), m.group(2)
        if "/MODS/" in url or name in urls:
            continue
        urls[name] = url
    return urls


def maps_from_js(path: Path) -> list[str]:
    return list(map_urls(path))


# what build_data.py reads per map: the 4096 px map picture and the heightmap that goes with maps.js's scale
PICTURES = (("basemap.webp", "images/{}_basemap.webp", b"RIFF"), ("heightmap.png", "heightmaps/{}/heightmap.png", b"\x89PNG"))


def sync_pictures(root: Path, url: str, fetch) -> tuple[int, int]:
    """Fetch one map's picture and heightmap where they are missing or newer than ours.
    Returns (files written, files that failed). A failed one keeps the copy we have."""
    base = url.strip("/").split("/")[-1]
    new = failed = 0
    for name, rel, magic in PICTURES:
        f = root / rel.format(base)
        try:
            since = f.stat().st_mtime
        except OSError:
            since = None
        try:
            body, _ = fetch(f"{SQUADCALC}/api/{url.strip('/')}/{name}", since)
            if body is not None and not body.startswith(magic):
                raise FeedError("not a picture")
        except FeedError as e:
            print(f"  {base}/{name}: {e}", file=sys.stderr)
            failed += 1
            continue
        if body is None or (since is not None and f.read_bytes() == body):
            if since is not None:
                os.utime(f)
            continue
        f.parent.mkdir(parents=True, exist_ok=True)
        tmp = f.with_name(f.name + ".tmp")
        tmp.write_bytes(body)
        tmp.replace(f)
        new += 1
        print(f"  {'new' if since is None else 'updated'} {f.relative_to(root)}")
    return new, failed


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", required=True, help="SquadCalc cache dir (layers/ is written under it)")
    ap.add_argument("--force", action="store_true", help="fetch every layer even if the game version is unchanged")
    ap.add_argument("--maps", help="comma-separated SquadCalc map names (default: all)")
    ap.add_argument("--maps-js", help="SquadCalc src/data/maps.js: take the map list from it (vanilla maps), and fetch map pictures and heightmaps")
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

    def picture(url, since):
        time.sleep(a.interval)
        return Scenery._http(url, since)

    try:
        health = get("/api/health")
    except FeedError as e:
        print(f"SquadCalc API unreachable: {e}", file=sys.stderr)
        return 1
    version = str(health.get("version", ""))
    if version and version == state.get("version") and not a.force and not a.maps:
        print(f"SquadCalc game version {version} unchanged since {state.get('synced')}; nothing to do")
        return 3

    if a.maps:
        maps = a.maps.split(",")
    else:
        maps = maps_from_js(Path(a.maps_js)) if a.maps_js else []
        if a.maps_js and not maps:
            print(f"no maps found in {a.maps_js}; using the built-in list", file=sys.stderr)
        maps = maps or SQUADCALC_MAPS
    urls = map_urls(Path(a.maps_js)) if a.maps_js else {}
    pictures = pictures_failed = 0
    changed = added = same = failed = maps_failed = 0
    skipped = []
    for m in maps:
        try:
            layers = get("/api/get/layers", map=m)
        except FeedError as e:
            if e.code == 404:
                # SquadCalc dropped or renamed the map: not an error, the rest still syncs
                print(f"{m}: not offered by SquadCalc (HTTP 404), skipped", file=sys.stderr)
                skipped.append(m)
            else:
                print(f"{m}: {e}", file=sys.stderr)
                maps_failed += 1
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
                print(f"  {raw}: unexpected layer data, skipped", file=sys.stderr)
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
        if m in urls:
            n, bad = sync_pictures(root, urls[m], picture)
            pictures += n
            pictures_failed += bad
    # skipped (404) maps don't block saving the version; real failures do, so next week retries them
    if not a.maps and failed == 0 and maps_failed == 0 and pictures_failed == 0:
        state = {"version": version, "synced": time.strftime("%Y-%m-%d %H:%M:%S"), "skipped": skipped}
        state_f.write_text(json.dumps(state))
    print(f"SquadCalc {version}: {added} new, {changed} updated, {same} unchanged, {failed} layers failed, "
          f"{pictures} pictures updated, {pictures_failed} failed, {maps_failed} maps failed, {len(skipped)} maps skipped" + (f" ({', '.join(skipped)})" if skipped else ""))
    if maps_failed and maps_failed + len(skipped) >= len(maps):
        return 1
    return 0 if (added or changed or pictures) else 3


if __name__ == "__main__":
    sys.exit(main())
