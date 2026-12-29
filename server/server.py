#!/usr/bin/env python3
"""squadprob homeserver data endpoint for the v2 desktop app. Standard library only.

The v1 web app (SPA and its /api/sessions, /api/paint, /api/mapintel, /api/history routes) was
retired; it is preserved in the v1.0.0 release. Its saved data was archived on the homeserver.

  GET  /data/...                       built map data (--data)
  GET  /api/v2/health
  GET  /api/v2/matches                 list of matches (newest first)
  GET|PUT|DELETE /api/v2/matches/<id>  one match session; an older revision never overwrites a newer one.
                                       A match with "excluded": true is a test: listed, never counted as played
  GET  /api/v2/scenarios               list of scenarios (newest first)
  GET|PUT|DELETE /api/v2/scenarios/<id> one scenario; an older revision never overwrites a newer one
  GET  /api/v2/outcomes?layer=<raw>    logged outcomes with their match context
  GET  /api/v2/weights?layer=<raw>     learned rule weights: global, layer, and the layer's outcome count
  PUT  /api/v2/weights/global
  PUT  /api/v2/weights/layer/<raw>
  PUT  /api/v2/weights/undo                 {"layer"?} restore the weights from before the last update

Outside data, fetched by this server only, cached under <store>/feeds and rate limited (feeds.py):
  GET  /api/v2/feeds/squadcalc/layers?map=<mapId>      SquadCalc layer list for a map
  GET  /api/v2/feeds/squadcalc/layer?name=<raw>        SquadCalc layer data
  GET  /api/v2/feeds/priors?layer=<raw>[&weapon=&res=] crowdsourced weapon/target density grids
  GET  /api/v2/feeds/servers?search=<text>             Squad server search (Steam list, or BattleMetrics with a token)
  GET  /api/v2/feeds/servers/<ip:port | bm id>         live layer, next layer, teams, players, enemy headcount (A2S)
  GET  /api/v2/precomputed?layer=<raw>                 manifest of precomputed grids (squadprob-precompute)
  GET  /api/v2/history?layer=<raw>&enemy_team=<1|2>    where the enemy spawned and was seen in past matches
  GET  /api/v2/history/impacts?layer=<raw>[&weapon=&kind=impact|weapon&res=]
                                                       every recorded weapon impact / emplacement mark, all matches
  GET  /api/v2/history/fobs                            FOB and HAB marks, flags and factions of every match, both teams
  GET  /api/v2/assets/<vehicle|flag|unit|vehicle-icon>/<name>[?mod=vanilla]
                                                       game art cached from SquadCalc's site (never in git)
  GET  /api/v2/scenery/<mapId>/<props|trees>.<json|bin>, landscape.png, <basemap|terrainmap|topomap>.webp
                                                       3D buildings and trees from SquadCalc's 3D mode (never in git)
  GET  /api/v2/credits                                 where outside data comes from
"""
from __future__ import annotations

import argparse
import json
import mimetypes
import os
import re
import sys
import tempfile
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

sys.path.insert(0, str(Path(__file__).resolve().parent))
from feeds import BATTLEMETRICS_CREDIT, SQUADCALC_CREDIT, STEAM_CREDIT, FeedError, Feeds, density_grid  # noqa: E402

SAFE = re.compile(r"^[A-Za-z0-9_.-]{1,120}$")
MAX_BODY = 32 * 1024 * 1024

mimetypes.add_type("image/webp", ".webp")
mimetypes.add_type("application/octet-stream", ".bin")


def atomic_write(path: Path, data: bytes):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".tmp")
    with os.fdopen(fd, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


def prev_path(path: Path) -> Path:
    """Where the weights from before the last update are kept (#172)."""
    return path.with_name(path.stem + ".prev.json")


def is_real(m: dict) -> bool:
    """Whether a saved match was played. A match the user marked as a test never counts (#427), runs from
    the Scenario Builder are made up, and a Planning Tool match counts once its clock was started (#237).
    Same rules as Session::is_real in the app."""
    if m.get("excluded") is True:
        return False
    origin = m.get("origin") or "match"
    if origin == "planning":
        clock = m.get("clock") or {}
        return clock.get("start_wall_ms") is not None or (clock.get("offset") or 0) > 0
    name = m.get("name") or ""
    # scenario runs saved before the origin was kept are known by their name
    return origin != "scenario" and name != "Scenario" and not name.startswith("Scenario: ")


class Handler(BaseHTTPRequestHandler):
    @staticmethod
    def put_weights(path: Path, body: dict):
        # keep the outgoing weights so a bad update can be undone
        if path.exists():
            atomic_write(prev_path(path), path.read_bytes())
        atomic_write(path, json.dumps(body).encode())

    server_version = "squadprob/2"
    data: Path
    store: Path
    feeds: Feeds

    def log_message(self, fmt, *args):  # quieter logs
        if not self.path.startswith("/data"):
            super().log_message(fmt, *args)

    # ---- helpers ----
    def send_json(self, obj, code=200):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.send_header("cache-control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def read_json(self):
        n = int(self.headers.get("content-length") or 0)
        if n <= 0 or n > MAX_BODY:
            raise ValueError("bad body size")
        return json.loads(self.rfile.read(n))

    def send_file(self, path: Path, cache: str):
        try:
            data = path.read_bytes()
        except OSError:
            return self.send_error(404)
        ctype = mimetypes.guess_type(path.name)[0] or "application/octet-stream"
        self.send_response(200)
        self.send_header("content-type", ctype)
        self.send_header("content-length", str(len(data)))
        self.send_header("cache-control", cache)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def static(self, root: Path, rel: str, cache: str):
        p = (root / rel).resolve()
        if not p.is_relative_to(root.resolve()) or not p.is_file():
            return False
        self.send_file(p, cache)
        return True

    # ---- routes ----
    def route(self):
        url = urlparse(self.path)
        parts = [unquote(p) for p in url.path.split("/") if p]
        return parts

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        parts = self.route()
        if parts[:1] == ["api"]:
            return self.api_get(parts[1:])
        if parts[:1] == ["data"]:
            if not self.static(self.data, "/".join(parts[1:]), "public, max-age=3600"):
                self.send_error(404)
            return
        if not parts:
            return self.send_json({"app": "squadprob", "web": "retired", "api": "/api/v2/health"})
        self.send_error(404)

    # ---- v2 ----
    def v2_dir(self, *parts):
        return self.store.joinpath("v2", *parts)

    def v2_matches(self):
        out = []
        for f in self.v2_dir("matches").glob("*.json"):
            try:
                out.append(json.loads(f.read_text()))
            except (OSError, ValueError):
                continue
        return out

    def played_matches(self):
        """The saved matches that history and learning may use."""
        return [m for m in self.v2_matches() if is_real(m)]

    def v2_get(self, p):
        q = parse_qs(urlparse(self.path).query)
        layer = (q.get("layer") or [""])[0]
        if p == ["health"]:
            return self.send_json({"ok": True, "version": 2, "feeds": True, "precomputed": True})
        if len(p) == 3 and p[0] == "assets":
            try:
                body, ext = self.feeds.assets.get(p[1], p[2], (q.get("mod") or ["vanilla"])[0])
            except FeedError as e:
                return self.send_json({"error": str(e)}, e.code)
            self.send_response(200)
            self.send_header("content-type", "image/webp" if ext == "webp" else "image/svg+xml")
            self.send_header("content-length", str(len(body)))
            self.send_header("cache-control", "public, max-age=604800")
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)
            return
        if len(p) == 3 and p[0] == "scenery":
            return self.v2_scenery(p[1], p[2])
        if p[:1] == ["feeds"]:
            return self.v2_feeds(p[1:], q)
        if p == ["precomputed"]:
            return self.v2_precomputed(layer)
        if p == ["history", "impacts"]:
            return self.v2_impacts(layer, q)
        if p == ["history", "fobs"]:
            return self.v2_fobs()
        if p == ["history"]:
            return self.v2_history(layer, (q.get("enemy_team") or [""])[0], (q.get("res") or ["64"])[0])
        if p == ["credits"]:
            return self.send_json({"squadcalc": SQUADCALC_CREDIT, "battlemetrics": BATTLEMETRICS_CREDIT, "steam": STEAM_CREDIT,
                                   "map_data": "Squad Wiki map pipeline, SquadCalc, squadmc; game data (c) Offworld Industries",
                                   "scenery": "3D buildings and trees from SquadCalc's 3D mode (sh4rkman/SquadCalc); geometry from the Squad SDK, (c) Offworld Industries"})
        if p == ["matches"]:
            out = [{"id": m.get("id"), "name": m.get("name", ""), "layer": m.get("layer", ""), "updated": m.get("updated", 0),
                    "revision": m.get("revision", 0), "marks": len(m.get("marks", [])), "outcomes": len(m.get("outcomes", [])),
                    "excluded": m.get("excluded") is True}
                   for m in self.v2_matches()]
            out.sort(key=lambda m: -(m["updated"] or 0))
            return self.send_json(out)
        if len(p) == 2 and p[0] == "matches" and SAFE.match(p[1]):
            f = self.v2_dir("matches", f"{p[1]}.json")
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"error": "not found"}, 404)
        if p == ["scenarios"]:
            out = []
            sdir = self.v2_dir("scenarios")
            if sdir.exists():
                for f in sdir.glob("*.json"):
                    try:
                        out.append(json.loads(f.read_text()))
                    except (OSError, ValueError):
                        continue
            out.sort(key=lambda s: -(s.get("updated") or 0))
            return self.send_json(out)
        if len(p) == 2 and p[0] == "scenarios" and SAFE.match(p[1]):
            f = self.v2_dir("scenarios", f"{p[1]}.json")
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"error": "not found"}, 404)
        if p == ["stats"]:
            out = []
            sdir = self.v2_dir("stats")
            if sdir.exists():
                for f in sdir.glob("*.json"):
                    try:
                        out.append(json.loads(f.read_text()))
                    except (OSError, ValueError):
                        continue
            out.sort(key=lambda s: (s.get("played_at") or "", s.get("updated_ms") or 0), reverse=True)
            return self.send_json(out)
        if p == ["crashes"]:
            out = []
            cdir = self.v2_dir("crashes")
            if cdir.exists():
                for f in cdir.glob("*.json"):
                    try:
                        c = json.loads(f.read_text())
                    except (OSError, ValueError):
                        continue
                    if not isinstance(c, dict):
                        continue
                    out.append({
                        "id": c.get("id") or f.stem,
                        "timestamp_ms": c.get("timestamp_ms") or 0,
                        "version": c.get("version") or "",
                        "os": c.get("os") or "",
                        "arch": c.get("arch") or "",
                        "thread": c.get("thread") or "",
                        "message": c.get("message") or "",
                        "location": c.get("location"),
                        "context": c.get("context") or {},
                    })
            out.sort(key=lambda c: -(c.get("timestamp_ms") or 0))
            return self.send_json(out[:50])
        if len(p) == 2 and p[0] == "stats" and SAFE.match(p[1]):
            f = self.v2_dir("stats", f"{p[1]}.json")
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"error": "not found"}, 404)
        if p == ["outcomes"]:
            out = []
            for m in self.played_matches():
                if layer and m.get("layer") != layer:
                    continue
                for o in m.get("outcomes", []):
                    out.append({"match": m.get("id"), "layer": m.get("layer"), "my_team": m.get("my_team"),
                                "team1": m.get("team1"), "team2": m.get("team2"), **o})
            return self.send_json(out)
        if p == ["weights"]:
            def load(f):
                try:
                    return json.loads(f.read_text())
                except (OSError, ValueError):
                    return None
            glob = load(self.v2_dir("weights", "global.json")) or {}
            lw = load(self.v2_dir("weights", "layers", f"{layer}.json")) if SAFE.match(layer or "") else None
            n = sum(len(m.get("outcomes", [])) for m in self.played_matches() if m.get("layer") == layer) if layer else 0
            return self.send_json({"global": glob, "layer": lw, "layer_outcomes": n, "k": glob.get("k", 20) if isinstance(glob, dict) else 20})
        return self.send_json({"error": "not found"}, 404)

    def v2_scenery(self, map_id, name):
        """A map's 3D buildings and trees (feeds.Scenery), gzip-encoded when the client takes it."""
        if not SAFE.match(map_id):
            return self.send_json({"error": "bad map"}, 400)
        try:
            f = self.feeds.scenery.get(map_id, name)
        except FeedError as e:
            return self.send_json({"error": str(e)}, e.code)
        gz = f.with_name(f.name + ".gz")
        use_gz = "gzip" in (self.headers.get("accept-encoding") or "") and gz.is_file()
        try:
            body = (gz if use_gz else f).read_bytes()
        except OSError:
            return self.send_json({"error": "not available"}, 404)
        self.send_response(200)
        ctype = {".json": "application/json", ".png": "image/png", ".webp": "image/webp"}.get(f.suffix, "application/octet-stream")
        self.send_header("content-type", ctype)
        if use_gz:
            self.send_header("content-encoding", "gzip")
        self.send_header("content-length", str(len(body)))
        self.send_header("last-modified", self.date_time_string(int(f.stat().st_mtime)))
        self.send_header("cache-control", "public, max-age=86400")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def v2_feeds(self, p, q):
        arg = lambda k: (q.get(k) or [""])[0]
        try:
            if p == ["squadcalc", "layers"] and arg("map"):
                return self.send_json(self.feeds.sc_layers(arg("map")))
            if p == ["squadcalc", "layer"] and arg("name"):
                return self.send_json(self.feeds.sc_layer(arg("name")))
            if p == ["priors"] and (arg("layer") or arg("map")):
                return self.send_json(self.feeds.sc_priors(arg("layer") or arg("map"), arg("weapon") or None,
                                                           int(arg("res") or 64)))
            if p == ["servers"]:
                return self.send_json(self.feeds.servers_search(arg("search"), int(arg("limit") or 10)))
            if len(p) == 2 and p[0] == "servers":
                return self.send_json(self.feeds.server(p[1]))
        except FeedError as e:
            return self.send_json({"error": str(e)}, e.code)
        except ValueError:
            return self.send_json({"error": "bad parameter"}, 400)
        return self.send_json({"error": "not found"}, 404)

    def v2_precomputed(self, layer):
        """Which precomputed files exist for a layer's variant (built by tools/precompute on this server)."""
        rec = self.feeds.layers.match(layer) if layer else None
        if not rec:
            return self.send_json({"error": "unknown layer"}, 404)
        root = self.data / "precomputed"
        out = {"layer": rec["raw_name"], "variant": rec["variant"], "variant_manifest": None, "layer_manifest": None}
        for key, f in (("variant_manifest", root / "variants" / rec["variant"] / "manifest.json"),
                       ("layer_manifest", root / "layers" / f"{rec['raw_name']}.json")):
            try:
                out[key] = json.loads(f.read_text())
            except (OSError, ValueError):
                pass
        return self.send_json(out)

    SPAWN_KINDS = {"rally", "hab", "fob"}
    CONTACT_KINDS = {"seen", "sound", "death", "vehicle"}

    def v2_history(self, layer, enemy_team, res):
        """Enemy marks from every saved match on this layer where the enemy held the same side, as
        density grids. Sides swap between matches, so only matches with the same enemy team count."""
        rec = self.feeds.layers.match(layer) if layer else None
        if not rec or enemy_team not in ("1", "2"):
            return self.send_json({"error": "need layer and enemy_team=1|2"}, 400)
        try:
            meta = json.loads((self.data / "variants" / rec["variant"] / "meta.json").read_text())
            w, h = float(meta["width"]), float(meta["height"])
        except (OSError, ValueError, KeyError):
            return self.send_json({"error": "variant meta missing"}, 404)
        try:
            res = max(16, min(128, int(res)))
        except ValueError:
            res = 64
        spawns, contacts, fobs, matches = [], [], [], 0
        for m in self.played_matches():
            if m.get("layer") != rec["raw_name"]:
                continue
            try:
                my_team = int(m.get("my_team") or 0)
            except (ValueError, TypeError):
                continue
            if str(3 - my_team) != enemy_team:
                continue
            matches += 1
            for k in m.get("marks", []):
                kind = k.get("kind")
                try:
                    u, v = float(k["x"]) / w, float(k["y"]) / h
                except (KeyError, TypeError, ValueError):
                    continue
                if not (0 <= u <= 1 and 0 <= v <= 1):
                    continue
                wt = max(1.0, float(k.get("count") or 1))
                if kind == "fob":
                    # single positions too, for the hidden-FOB search (#157)
                    fobs.append({"match": m.get("id"), "x": round(float(k["x"]), 1), "y": round(float(k["y"]), 1)})
                if kind in self.SPAWN_KINDS:
                    spawns.append((u, v, wt))
                elif kind in self.CONTACT_KINDS:
                    contacts.append((u, v, wt))
        grid = lambda pts: density_grid(pts, res, 1.2) if pts else None
        return self.send_json({"layer": rec["raw_name"], "variant": rec["variant"], "enemy_team": int(enemy_team),
                               "matches": matches, "res": res, "coords": "u,v fractions of the minimap (u east, v south)",
                               "spawns": {"count": len(spawns), "grid": grid(spawns)},
                               "fobs": fobs,
                               "contacts": {"count": len(contacts), "grid": grid(contacts)}})

    def v2_fobs(self):
        """What the app's FOB model learns from (#62): every match with a FOB or HAB marked, on any
        layer, ours and the enemy's, cut down to those marks and what gives them their context."""
        out = []
        for m in self.played_matches():
            marks = [k for k in m.get("marks", []) if k.get("kind") in ("fob", "hab")
                     or (k.get("kind") == "friendly" and k.get("friendly") in ("fob", "hab"))]
            if marks and m.get("layer") and m.get("my_team") in (1, 2):
                out.append({"id": m.get("id"), "layer": m["layer"], "my_team": m["my_team"], "team1": m.get("team1") or {},
                            "team2": m.get("team2") or {}, "updated": m.get("updated", 0), "marks": marks,
                            "flag_events": m.get("flag_events", [])})
        out.sort(key=lambda m: m["updated"] or 0)
        return self.send_json({"matches": out})

    IMPACT_KINDS = {"impact", "weapon"}

    def v2_impacts(self, layer, q):
        """One record per weapon mark saved in any match on this layer (or on any layer of the same map
        variant with all_variant=1): kind "impact" is where a round landed, "weapon" where a mortar,
        rocket or other emplacement was seen. Positions are layer metres, like the marks themselves."""
        rec = self.feeds.layers.match(layer) if layer else None
        if not rec:
            return self.send_json({"error": "need layer=<raw>"}, 400)
        arg = lambda k: (q.get(k) or [""])[0]
        want_weapon, want_kind = arg("weapon").strip().lower(), arg("kind").strip().lower()
        if want_kind and want_kind not in self.IMPACT_KINDS:
            return self.send_json({"error": "kind must be impact or weapon"}, 400)
        same_variant = arg("all_variant") == "1"
        try:
            meta = json.loads((self.data / "variants" / rec["variant"] / "meta.json").read_text())
            w, h = float(meta["width"]), float(meta["height"])
        except (OSError, ValueError, KeyError):
            w = h = 0.0
        records, matches = [], set()
        for m in self.played_matches():
            ml = m.get("layer")
            if ml != rec["raw_name"]:
                other = self.feeds.layers.match(ml) if same_variant and ml else None
                if not other or other["variant"] != rec["variant"]:
                    continue
            for k in m.get("marks", []):
                kind = k.get("kind")
                if kind not in self.IMPACT_KINDS or (want_kind and kind != want_kind):
                    continue
                weapon = k.get("weapon") or k.get("deployable") or k.get("kit") or k.get("vehicle") or None
                if want_weapon and (weapon or "").lower() != want_weapon:
                    continue
                try:
                    x, y = float(k["x"]), float(k["y"])
                except (KeyError, TypeError, ValueError):
                    continue
                matches.add(m.get("id"))
                records.append({"match": m.get("id"), "layer": ml, "variant": rec["variant"] if ml == rec["raw_name"]
                                else self.feeds.layers.match(ml)["variant"], "kind": kind, "x": round(x, 1), "y": round(y, 1),
                                "t": k.get("t"), "weapon": weapon, "count": int(k.get("count") or 1),
                                "my_team": m.get("my_team")})
        out = {"layer": rec["raw_name"], "variant": rec["variant"], "matches": len(matches), "count": len(records),
               "coords": "x east, y south, metres from the minimap's top-left corner (same as marks)",
               "records": records}
        if arg("res") and w and h:
            try:
                res = max(16, min(128, int(arg("res"))))
            except ValueError:
                res = 64
            pts = [(r["x"] / w, r["y"] / h, float(r["count"])) for r in records if 0 <= r["x"] <= w and 0 <= r["y"] <= h]
            out["res"], out["grid"] = res, (density_grid(pts, res, 1.2) if pts else None)
        return self.send_json(out)

    def v2_put(self, p, body):
        if len(p) == 2 and p[0] == "matches" and SAFE.match(p[1]):
            if not isinstance(body, dict) or body.get("id") != p[1]:
                return self.send_json({"error": "id mismatch"}, 400)
            f = self.v2_dir("matches", f"{p[1]}.json")
            try:
                cur = json.loads(f.read_text())
                if int(cur.get("revision", 0)) > int(body.get("revision", 0)):
                    return self.send_json({"ok": True, "kept": "newer"})
            except (OSError, ValueError, TypeError):
                pass
            atomic_write(f, json.dumps(body).encode())
            return self.send_json({"ok": True})
        if len(p) == 2 and p[0] == "scenarios" and SAFE.match(p[1]):
            if not isinstance(body, dict) or body.get("id") != p[1]:
                return self.send_json({"error": "id mismatch"}, 400)
            f = self.v2_dir("scenarios", f"{p[1]}.json")
            try:
                cur = json.loads(f.read_text())
                if int(cur.get("revision", 0)) > int(body.get("revision", 0)):
                    return self.send_json({"ok": True, "kept": "newer"})
            except (OSError, ValueError, TypeError):
                pass
            atomic_write(f, json.dumps(body).encode())
            return self.send_json({"ok": True})
        if len(p) == 2 and p[0] == "stats" and SAFE.match(p[1]):
            if not isinstance(body, dict) or body.get("id") != p[1]:
                return self.send_json({"error": "id mismatch"}, 400)
            return self.send_json(self._upsert_stat(body))
        if p == ["weights", "global"] and isinstance(body, dict):
            self.put_weights(self.v2_dir("weights", "global.json"), body)
            return self.send_json({"ok": True})
        if len(p) == 3 and p[:2] == ["weights", "layer"] and SAFE.match(p[2]) and isinstance(body, dict):
            self.put_weights(self.v2_dir("weights", "layers", f"{p[2]}.json"), body)
            return self.send_json({"ok": True})
        if p == ["weights", "undo"] and isinstance(body, dict):
            # Restore the weights kept before the last update (#172). "layer" picks a layer, else global.
            layer = body.get("layer")
            if layer is None:
                target = self.v2_dir("weights", "global.json")
            elif isinstance(layer, str) and SAFE.match(layer):
                target = self.v2_dir("weights", "layers", f"{layer}.json")
            else:
                return self.send_json({"error": "bad layer"}, 400)
            prev = prev_path(target)
            if not prev.exists():
                return self.send_json({"error": "nothing to undo"}, 404)
            # swap, so a second undo redoes the update
            cur = target.read_bytes() if target.exists() else None
            atomic_write(target, prev.read_bytes())
            if cur is None:
                prev.unlink()
            else:
                atomic_write(prev, cur)
            return self.send_json({"ok": True})
        return self.send_json({"error": "not found"}, 404)

    def api_get(self, p):
        if p[:1] == ["v2"]:
            return self.v2_get(p[1:])
        self.send_json({"error": "not found"}, 404)

    def do_PUT(self):
        p = self.route()
        try:
            body = self.read_json()
        except ValueError as e:
            return self.send_json({"error": str(e)}, 400)
        if p[:2] == ["api", "v2"]:
            return self.v2_put(p[2:], body)
        self.send_json({"error": "not found"}, 404)

    def _upsert_stat(self, body: dict) -> dict:
        if (
            not body.get("layer")
            and not body.get("matchup")
            and not body.get("kills")
            and not body.get("deaths")
            and not body.get("total_score")
        ):
            return {"ok": True, "skipped": "blank"}
        sid = body.get("id", "")
        f = self.v2_dir("stats", f"{sid}.json")
        try:
            cur = json.loads(f.read_text())
            if int(cur.get("revision", 0)) > int(body.get("revision", 0)):
                return {"ok": True, "kept": "newer"}
        except (OSError, ValueError, TypeError):
            pass
        atomic_write(f, json.dumps(body).encode())
        return {"ok": True}

    def do_POST(self):
        p = self.route()
        if p == ["api", "v2", "crashes"]:
            return self._post_crash()
        try:
            body = self.read_json()
        except ValueError as e:
            return self.send_json({"error": str(e)}, 400)
        if p == ["api", "v2", "stats", "batch"] and isinstance(body, list):
            upserted, kept = 0, 0
            for item in body:
                if not isinstance(item, dict) or not SAFE.match(str(item.get("id", ""))):
                    return self.send_json({"error": "invalid stat entry in batch"}, 400)
                res = self._upsert_stat(item)
                if res.get("kept") == "newer":
                    kept += 1
                else:
                    upserted += 1
            return self.send_json({"ok": True, "upserted": upserted, "kept": kept})
        self.send_json({"error": "not found"}, 404)

    def _post_crash(self):
        max_bytes = 256 * 1024
        max_files = 100
        try:
            n = int(self.headers.get("content-length") or 0)
        except ValueError:
            return self.send_json({"error": "bad content-length"}, 400)
        if n <= 0:
            return self.send_json({"error": "empty body"}, 400)
        if n > max_bytes:
            return self.send_json({"error": "crash report too large"}, 413)
        raw = self.rfile.read(n)
        try:
            body = json.loads(raw)
        except ValueError:
            return self.send_json({"error": "invalid json"}, 400)
        if not isinstance(body, dict):
            return self.send_json({"error": "expected json object"}, 400)
        ts = int(time.time() * 1000)
        raw_id = str(body.get("id") or "")
        safe_id = raw_id if SAFE.match(raw_id) else f"crash-{ts}-{os.getpid()}"
        cdir = self.v2_dir("crashes")
        cdir.mkdir(parents=True, exist_ok=True)
        fname = f"{ts:013d}-{safe_id}.json"
        atomic_write(cdir / fname, json.dumps(body).encode())
        # Prune oldest crash logs beyond retention cap.
        files = sorted(cdir.glob("*.json"))
        for old in files[:-max_files]:
            try:
                old.unlink()
            except OSError:
                pass
        return self.send_json({"ok": True, "id": safe_id})

    def do_DELETE(self):
        p = self.route()
        if len(p) == 4 and p[:3] == ["api", "v2", "matches"] and SAFE.match(p[3]):
            # a test match the user threw away (#427); history and the list read the files, so it is gone
            # from them at once
            f = self.v2_dir("matches", f"{p[3]}.json")
            try:
                f.unlink()
            except FileNotFoundError:
                return self.send_json({"error": "not found"}, 404)
            return self.send_json({"deleted": p[3]})
        if len(p) == 4 and p[:3] == ["api", "v2", "scenarios"] and SAFE.match(p[3]):
            f = self.v2_dir("scenarios", f"{p[3]}.json")
            if f.exists():
                f.unlink()
                return self.send_json({"ok": True})
            return self.send_json({"error": "not found"}, 404)
        if len(p) == 4 and p[:3] == ["api", "v2", "stats"] and SAFE.match(p[3]):
            f = self.v2_dir("stats", f"{p[3]}.json")
            if f.exists():
                f.unlink()
                return self.send_json({"ok": True})
            return self.send_json({"error": "not found"}, 404)
        self.send_json({"error": "not found"}, 404)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=5001)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--data", required=True, help="built map data dir")
    ap.add_argument("--store", required=True, help="where v2 matches and weights are saved")
    a = ap.parse_args()
    Handler.data = Path(a.data)
    Handler.store = Path(a.store)
    Handler.feeds = Feeds(Handler.store, Handler.data, bm_token=os.environ.get("BATTLEMETRICS_TOKEN") or None,
                          steam_key=os.environ.get("STEAM_API_KEY") or None)
    (Handler.store / "v2" / "matches").mkdir(parents=True, exist_ok=True)
    (Handler.store / "v2" / "scenarios").mkdir(parents=True, exist_ok=True)
    (Handler.store / "v2" / "stats").mkdir(parents=True, exist_ok=True)
    (Handler.store / "v2" / "crashes").mkdir(parents=True, exist_ok=True)
    srv = ThreadingHTTPServer((a.host, a.port), Handler)
    print(f"squadprob on http://{a.host}:{a.port}", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
