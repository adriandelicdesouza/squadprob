#!/usr/bin/env python3
"""squadprob server: static files + tiny JSON save API. Standard library only.

  GET  /                      web/dist (SPA)
  GET  /data/...              built map data (--data)
  GET  /api/sessions          list sessions
  GET|PUT|DELETE /api/sessions/<id>
  GET|PUT /api/paint/<variant>
  GET|PUT /api/mapintel/<layer>  past HABs/FOBs and zones entered in the map editor

v2 (desktop app; the server is a data endpoint only):
  GET  /api/v2/health
  GET  /api/v2/matches                 list of matches (newest first)
  GET|PUT /api/v2/matches/<id>         one match session; an older revision never overwrites a newer one
  GET  /api/v2/outcomes?layer=<raw>    logged outcomes with their match context
  GET  /api/v2/weights?layer=<raw>     learned rule weights: global, layer, and the layer's outcome count
  PUT  /api/v2/weights/global
  PUT  /api/v2/weights/layer/<raw>
"""
from __future__ import annotations

import argparse
import json
import mimetypes
import os
import re
import tempfile
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

SAFE = re.compile(r"^[A-Za-z0-9_.-]{1,120}$")
MAX_BODY = 32 * 1024 * 1024

mimetypes.add_type("application/javascript", ".js")
mimetypes.add_type("image/webp", ".webp")
mimetypes.add_type("application/octet-stream", ".bin")


def atomic_write(path: Path, data: bytes):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".tmp")
    with os.fdopen(fd, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


class Handler(BaseHTTPRequestHandler):
    server_version = "squadprob/1"
    dist: Path
    data: Path
    store: Path

    def log_message(self, fmt, *args):  # quieter logs
        if not self.path.startswith(("/assets", "/data")):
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
        if not str(p).startswith(str(root.resolve())) or not p.is_file():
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
        rel = "/".join(parts) or "index.html"
        cache = "public, max-age=31536000, immutable" if rel.startswith("assets/") else "no-cache"
        if not self.static(self.dist, rel, cache):
            self.send_file(self.dist / "index.html", "no-cache")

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

    def v2_get(self, p):
        q = parse_qs(urlparse(self.path).query)
        layer = (q.get("layer") or [""])[0]
        if p == ["health"]:
            return self.send_json({"ok": True, "version": 2})
        if p == ["matches"]:
            out = [{"id": m.get("id"), "name": m.get("name", ""), "layer": m.get("layer", ""), "updated": m.get("updated", 0),
                    "revision": m.get("revision", 0), "marks": len(m.get("marks", [])), "outcomes": len(m.get("outcomes", []))}
                   for m in self.v2_matches()]
            out.sort(key=lambda m: -(m["updated"] or 0))
            return self.send_json(out)
        if len(p) == 2 and p[0] == "matches" and SAFE.match(p[1]):
            f = self.v2_dir("matches", f"{p[1]}.json")
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"error": "not found"}, 404)
        if p == ["outcomes"]:
            out = []
            for m in self.v2_matches():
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
            n = sum(len(m.get("outcomes", [])) for m in self.v2_matches() if m.get("layer") == layer) if layer else 0
            return self.send_json({"global": glob, "layer": lw, "layer_outcomes": n, "k": glob.get("k", 20) if isinstance(glob, dict) else 20})
        return self.send_json({"error": "not found"}, 404)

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
        if p == ["weights", "global"] and isinstance(body, dict):
            atomic_write(self.v2_dir("weights", "global.json"), json.dumps(body).encode())
            return self.send_json({"ok": True})
        if len(p) == 3 and p[:2] == ["weights", "layer"] and SAFE.match(p[2]) and isinstance(body, dict):
            atomic_write(self.v2_dir("weights", "layers", f"{p[2]}.json"), json.dumps(body).encode())
            return self.send_json({"ok": True})
        return self.send_json({"error": "not found"}, 404)

    def api_get(self, p):
        if p[:1] == ["v2"]:
            return self.v2_get(p[1:])
        if p == ["health"]:
            return self.send_json({"ok": True})
        if p == ["sessions"]:
            out = []
            for f in sorted((self.store / "sessions").glob("*.json")):
                try:
                    s = json.loads(f.read_text())
                    out.append({"id": s["id"], "name": s.get("name", ""), "layer": s.get("layer", ""),
                                "updated": s.get("updated", 0), "marks": len(s.get("marks", []))})
                except (OSError, ValueError, KeyError):
                    continue
            out.sort(key=lambda s: -s["updated"])
            return self.send_json(out)
        if p == ["history"]:
            return self.send_json(self.history())
        if len(p) == 2 and p[0] == "sessions" and SAFE.match(p[1]):
            f = self.store / "sessions" / f"{p[1]}.json"
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"error": "not found"}, 404)
        if len(p) == 2 and p[0] == "paint" and SAFE.match(p[1]):
            f = self.store / "paint" / f"{p[1]}.json"
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"data": ""})
        if len(p) == 2 and p[0] == "mapintel" and SAFE.match(p[1]):
            f = self.store / "mapintel" / f"{p[1]}.json"
            return self.send_file(f, "no-store") if f.exists() else self.send_json({"items": []})
        self.send_json({"error": "not found"}, 404)

    def layer_variant(self, raw: str):
        if not SAFE.match(raw or ""):
            return None
        cache = getattr(Handler, "_lv", None)
        if cache is None:
            cache = Handler._lv = {}
        if raw not in cache:
            try:
                cache[raw] = json.loads((self.data / "layers" / f"{raw}.json").read_text()).get("variant")
            except (OSError, ValueError):
                cache[raw] = None
        return cache[raw]

    def history(self):
        """Aggregate saved matches into baselines for one layer / variant / enemy side."""
        q = parse_qs(urlparse(self.path).query)
        layer = (q.get("layer") or [""])[0]
        enemy = (q.get("enemy") or [""])[0]
        exclude = (q.get("exclude") or [""])[0]
        variant = self.layer_variant(layer)
        out = {"matches": 0, "laneCounts": {}, "pointCounts": {}, "sightings": [], "habs": []}
        for f in (self.store / "sessions").glob("*.json"):
            try:
                s = json.loads(f.read_text())
            except (OSError, ValueError):
                continue
            if s.get("id") == exclude or not s.get("marks") and not s.get("summary"):
                continue
            same_layer = s.get("layer") == layer
            if not same_layer and (variant is None or self.layer_variant(s.get("layer", "")) != variant):
                continue
            s_enemy = "2" if s.get("myTeam") == 1 else "1"
            out["matches"] += 1
            summ = s.get("summary") or {}
            if same_layer:
                if summ.get("lane"):
                    out["laneCounts"][summ["lane"]] = out["laneCounts"].get(summ["lane"], 0) + 1
                for slot, pt in (summ.get("points") or {}).items():
                    d = out["pointCounts"].setdefault(slot, {})
                    d[pt] = d.get(pt, 0) + 1
            if s_enemy != enemy:
                continue  # positions only make sense with the enemy on the same side of the map
            for m in s.get("marks", []):
                try:
                    x, y, t = float(m["x"]), float(m["y"]), float(m["t"])
                except (KeyError, TypeError, ValueError):
                    continue
                if m.get("type") in ("seen", "sound", "death"):
                    out["sightings"].append([round(x), round(y), round(t), int(m.get("count") or 1)])
                elif m.get("type") == "vehicle" and m.get("dismounts"):
                    out["sightings"].append([round(x), round(y), round(t), int(m["dismounts"])])
                elif m.get("type") in ("hab", "rally"):
                    out["habs"].append([round(x), round(y)])
        return out

    def do_PUT(self):
        p = self.route()
        try:
            body = self.read_json()
        except ValueError as e:
            return self.send_json({"error": str(e)}, 400)
        if p[:2] == ["api", "v2"]:
            return self.v2_put(p[2:], body)
        if len(p) == 3 and p[:2] == ["api", "sessions"] and SAFE.match(p[2]):
            if not isinstance(body, dict) or body.get("id") != p[2]:
                return self.send_json({"error": "id mismatch"}, 400)
            body["savedAt"] = int(time.time() * 1000)
            atomic_write(self.store / "sessions" / f"{p[2]}.json", json.dumps(body).encode())
            return self.send_json({"ok": True})
        if len(p) == 3 and p[:2] == ["api", "paint"] and SAFE.match(p[2]):
            if not isinstance(body, dict) or not isinstance(body.get("data"), str):
                return self.send_json({"error": "bad paint"}, 400)
            atomic_write(self.store / "paint" / f"{p[2]}.json", json.dumps({"data": body["data"]}).encode())
            return self.send_json({"ok": True})
        if len(p) == 3 and p[:2] == ["api", "mapintel"] and SAFE.match(p[2]):
            if not isinstance(body, dict) or not isinstance(body.get("items"), list):
                return self.send_json({"error": "bad map intel"}, 400)
            atomic_write(self.store / "mapintel" / f"{p[2]}.json", json.dumps({"items": body["items"]}).encode())
            return self.send_json({"ok": True})
        self.send_json({"error": "not found"}, 404)

    def do_DELETE(self):
        p = self.route()
        if len(p) == 3 and p[:2] == ["api", "sessions"] and SAFE.match(p[2]):
            f = self.store / "sessions" / f"{p[2]}.json"
            if f.exists():
                trash = self.store / "trash"
                trash.mkdir(parents=True, exist_ok=True)
                os.replace(f, trash / f"{p[2]}.{int(time.time())}.json")  # soft delete
            return self.send_json({"ok": True})
        self.send_json({"error": "not found"}, 404)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=5001)
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--dist", default=str(Path(__file__).resolve().parent.parent / "web" / "dist"))
    ap.add_argument("--data", required=True, help="built map data dir")
    ap.add_argument("--store", required=True, help="where sessions and paint are saved")
    a = ap.parse_args()
    Handler.dist = Path(a.dist)
    Handler.data = Path(a.data)
    Handler.store = Path(a.store)
    (Handler.store / "sessions").mkdir(parents=True, exist_ok=True)
    (Handler.store / "paint").mkdir(parents=True, exist_ok=True)
    srv = ThreadingHTTPServer((a.host, a.port), Handler)
    print(f"squadprob on http://{a.host}:{a.port}", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
