"""Outside data feeds for squadprob, fetched by the homeserver only, cached on disk and rate limited.

  SquadCalc public API (https://squadcalc.app, by Maxime "sharkman" Boussard, MIT Non-Commercial):
      layer list and layer data (fresher than the Oct 2024 wiki pipeline), and crowdsourced weapon and
      target positions, which squadprob turns into priors for enemy mortars/FOBs and hot zones.
  Game servers: Steam A2S queries to the server's public query port (layer, teams, players, queue) and
      the Steam server list for search. BattleMetrics is used instead when BATTLEMETRICS_TOKEN is set,
      since its API needs a subscription since 2026.

squadprob is personal and non-commercial. Every response that carries outside data names its source.
Standard library only.
"""
from __future__ import annotations

import gzip
import hashlib
import json
import math
import os
import re
import threading
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

import a2s

USER_AGENT = "squadprob/2 (personal non-commercial tool; credits SquadCalc and BattleMetrics)"

SQUADCALC = "https://squadcalc.app"
SQUADCALC_CREDIT = {
    "source": "SquadCalc",
    "url": "https://squadcalc.app",
    "author": "Maxime \"sharkman\" Boussard",
    "license": "MIT Non-Commercial (github.com/sh4rkman/SquadCalc)",
    "note": "Crowdsourced positions from SquadCalc users. Map data from the Squad SDK, (c) Offworld Industries.",
}
BATTLEMETRICS = "https://api.battlemetrics.com"
BATTLEMETRICS_CREDIT = {"source": "BattleMetrics", "url": "https://www.battlemetrics.com"}
SQUADCALC_SERVERS_CREDIT = {"source": "SquadCalc server browser (BattleMetrics data)", "url": "https://squadcalc.app"}
STEAM_CREDIT = {"source": "Steam server queries (A2S) and the Steam server list", "url": "https://developer.valvesoftware.com/wiki/Server_queries"}

# SquadCalc's vanilla maps (its src/data/maps.js; Belaya and Narva_f were removed there in 2026, OskilRiver added).
# The weekly sync reads maps.js itself when it can; this is the fallback and the map-id lookup.
SQUADCALC_MAPS = [
    "AlBasrah", "Anvil", "BlackCoast", "Chora", "Fallujah", "FoolsRoad", "GooseBay", "Gorodok",
    "Jensen", "Harju", "Kamdesh", "Kohat", "Kokan", "Lashkar", "Logar", "Manicouagan", "Mestia", "Mutaha",
    "Narva", "OskilRiver", "Pacific", "Sanxian", "Skorpo", "Sumari", "Tallil", "Yehorivka",
]
# maps SquadCalc no longer serves: no lookup for them (Narva_f must not fall back to Narva's positions)
SQUADCALC_REMOVED_MAPS = ["Belaya", "Narva_f"]
SQUADCALC_WEAPONS = [
    "Mortar", "UB-32", "HellCannon", "Tech.Mortar", "Tech.UB-32", "BM-21Grad", "M1064M121", "Mk19",
    "T62.DUMP.TRUCK", "MTLB_FAB500", "HIMARS", "TOS-1A", "M109", "BTR4-AGS", "M777", "MO120RTF1", "Ural-HellCannon",
]


def slug(s: str) -> str:
    return re.sub(r"[^a-z0-9]+", "", (s or "").lower())


class FeedError(Exception):
    def __init__(self, msg: str, code: int = 502):
        super().__init__(msg)
        self.code = code


class RateLimiter:
    """At most one request per `interval` seconds per host, and a cap per minute."""

    def __init__(self, interval: float, per_minute: int):
        self.interval = interval
        self.per_minute = per_minute
        self.lock = threading.Lock()
        self.last = float("-inf")
        self.window: list[float] = []

    def wait(self, now=time.monotonic, sleep=time.sleep, max_wait: float = 10.0):
        with self.lock:
            t = now()
            self.window = [w for w in self.window if t - w < 60]
            delay = max(0.0, self.last + self.interval - t)
            if len(self.window) >= self.per_minute:
                delay = max(delay, 60 - (t - self.window[0]))
            if delay > max_wait:
                raise FeedError("rate limited, try again shortly", 429)
            if delay > 0:
                sleep(delay)
                t = now()
            self.last = t
            self.window.append(t)


class Cache:
    """JSON files under <store>/feeds/<source>/, each {fetched: unix s, url, data}."""

    def __init__(self, root: Path):
        self.root = root
        self.locks: dict[str, threading.Lock] = {}
        self.guard = threading.Lock()

    def path(self, source: str, key: str) -> Path:
        safe = re.sub(r"[^A-Za-z0-9_.-]+", "_", key)[:80]
        h = hashlib.sha1(key.encode()).hexdigest()[:10]
        return self.root / source / f"{safe}-{h}.json"

    def lock(self, p: Path) -> threading.Lock:
        with self.guard:
            return self.locks.setdefault(str(p), threading.Lock())

    def read(self, p: Path):
        try:
            return json.loads(p.read_text())
        except (OSError, ValueError):
            return None

    def write(self, p: Path, entry):
        p.parent.mkdir(parents=True, exist_ok=True)
        tmp = p.with_suffix(f".tmp{os.getpid()}{threading.get_ident()}")
        tmp.write_text(json.dumps(entry))
        os.replace(tmp, p)


def http_json(url: str, headers: dict | None = None, timeout: float = 20.0):
    req = Request(url, headers={"User-Agent": USER_AGENT, "Accept": "application/json", **(headers or {})})
    try:
        with urlopen(req, timeout=timeout) as r:
            return json.loads(r.read(64 * 1024 * 1024))
    except HTTPError as e:
        raise FeedError(f"{url.split('?')[0]}: HTTP {e.code}", 404 if e.code == 404 else 502)
    except (URLError, TimeoutError, OSError) as e:
        raise FeedError(f"{url.split('?')[0]}: {getattr(e, 'reason', e)}")
    except ValueError:
        raise FeedError(f"{url.split('?')[0]}: not JSON")


class Feed:
    """One outside source: cached GETs with a TTL, a rate limit, and stale data served when it is down."""

    def __init__(self, name: str, base: str, cache: Cache, limiter: RateLimiter, headers=None, fetch=http_json):
        self.name, self.base, self.cache, self.limiter = name, base, cache, limiter
        self.headers = headers or {}
        self.fetch = fetch

    def get(self, path: str, params: dict | None, ttl: float, now=time.time):
        q = urlencode(sorted((k, v) for k, v in (params or {}).items() if v not in (None, "")))
        url = f"{self.base}{path}" + (f"?{q}" if q else "")
        p = self.cache.path(self.name, f"{path}?{q}")
        with self.cache.lock(p):
            entry = self.cache.read(p)
            age = now() - entry["fetched"] if entry else None
            if entry and age < ttl:
                return entry["data"], {"fetched": entry["fetched"], "cached": True, "stale": False}
            try:
                self.limiter.wait()
                data = self.fetch(url, self.headers)
            except FeedError as e:
                if entry and e.code != 404:
                    return entry["data"], {"fetched": entry["fetched"], "cached": True, "stale": True, "error": str(e)}
                raise
            t = now()
            self.cache.write(p, {"fetched": t, "url": url, "data": data})
            return data, {"fetched": t, "cached": False, "stale": False}


# ---------------------------------------------------------------- SquadCalc

def squadcalc_map_name(map_id: str) -> str | None:
    """Our mapId ('AlBasrah', 'Al_Basrah', 'Oskil_River') -> SquadCalc's map name."""
    s = slug(map_id)
    if any(slug(m) == s for m in SQUADCALC_REMOVED_MAPS):
        return None
    for m in SQUADCALC_MAPS:
        if slug(m) == s:
            return m
    for m in sorted(SQUADCALC_MAPS, key=len, reverse=True):
        if s.startswith(slug(m)):
            return m
    return None


def squadcalc_weapon(w: str) -> str | None:
    if not w:
        return None
    for x in SQUADCALC_WEAPONS:
        if slug(x) == slug(w):
            return x
    return None


def sc_to_uv(lat: float, lng: float) -> tuple[float, float] | None:
    """SquadCalc positions are on a 256 x 256 plane over the minimap: lng 0..256 east, lat 0..-256 south.
    Returns fractions of the minimap (u east, v south), or None when off the map."""
    u, v = lng / 256.0, -lat / 256.0
    if not (-0.02 <= u <= 1.02 and -0.02 <= v <= 1.02):
        return None
    return min(max(u, 0.0), 1.0), min(max(v, 0.0), 1.0)


def density_grid(points, res: int, sigma_cells: float = 1.5, cap_tops: int = 0):
    """Weighted points (u, v, w) -> res x res grid, Gaussian-smoothed, peak 1.0. Row-major, v down.

    `cap_tops` > 0 normalises to 1.5x the mean of the top local maxima instead of the single highest
    peak, so one runaway cluster does not wash out the other popular spots (#317)."""
    g = [0.0] * (res * res)
    for u, v, w in points:
        i = min(res - 1, int(u * res))
        j = min(res - 1, int(v * res))
        g[j * res + i] += w
    r = max(1, int(math.ceil(sigma_cells * 3)))
    k = [math.exp(-(d * d) / (2 * sigma_cells * sigma_cells)) for d in range(-r, r + 1)]
    tmp = [0.0] * (res * res)
    for j in range(res):
        row = j * res
        for i in range(res):
            s = 0.0
            for d in range(-r, r + 1):
                ii = i + d
                if 0 <= ii < res:
                    s += g[row + ii] * k[d + r]
            tmp[row + i] = s
    out = [0.0] * (res * res)
    for j in range(res):
        for i in range(res):
            s = 0.0
            for d in range(-r, r + 1):
                jj = j + d
                if 0 <= jj < res:
                    s += tmp[jj * res + i] * k[d + r]
            out[j * res + i] = s
    peak = max(out) or 1.0
    if cap_tops > 0:
        maxima = []
        for j in range(res):
            for i in range(res):
                v = out[j * res + i]
                if v > 0 and all(out[jj * res + ii] <= v
                                 for jj in range(max(0, j - 1), min(res, j + 2))
                                 for ii in range(max(0, i - 1), min(res, i + 2))):
                    maxima.append(v)
        tops = sorted(maxima, reverse=True)[:cap_tops]
        if tops:
            peak = min(peak, max(peak * 0.2, 1.5 * sum(tops) / len(tops)))
    return [round(min(1.0, x / peak), 4) for x in out]


def priors_from(weapons, targets, res: int):
    """SquadCalc [[lat, lng, weight], ...] lists -> normalized points and density grids."""
    def conv(rows):
        pts = []
        for r in rows or []:
            try:
                lat, lng = float(r[0]), float(r[1])
                w = float(r[2]) if len(r) > 2 else 1.0
            except (TypeError, ValueError, IndexError):
                continue
            uv = sc_to_uv(lat, lng)
            if uv:
                pts.append((uv[0], uv[1], w))
        return pts
    wp, tp = conv(weapons), conv(targets)
    return {
        "res": res,
        "coords": "u,v fractions of the minimap (u east, v south)",
        "weapons": {"count": len(wp), "grid": density_grid(wp, res, 0.8, 6) if wp else None,
                    "points": [[round(u, 4), round(v, 4), round(w, 3)] for u, v, w in wp[:2000]]},
        "targets": {"count": len(tp), "grid": density_grid(tp, res, 0.8, 6) if tp else None,
                    "points": [[round(u, 4), round(v, 4), round(w, 3)] for u, v, w in tp[:2000]]},
    }


# ---------------------------------------------------------------- game art (cached, never in git)

ASSET_KINDS = {
    # kind: (path template on squadcalc.app, extension)
    "vehicle": ("/img/vehicles/{mod}/{name}.webp", "webp"),
    "flag": ("/img/flags/{mod}/{name}.webp", "webp"),
    "unit": ("/img/units/{name}.webp", "webp"),
    "vehicle-icon": ("/img/icons/default/vehicles/{name}.svg", "svg"),
}
ASSET_MODS = {"vanilla", "supermod", "steeldivision", "galacticcontention", "warzone"}
ASSET_NAME = re.compile(r"^[A-Za-z0-9 _.()+'-]{1,80}$")


class Assets:
    """Vehicle pictures, faction flags and unit icons from SquadCalc's site, fetched on first use and
    kept under <store>/assets. Game art (c) Offworld Industries; served to squadprob only."""

    MISS_TTL = 24 * 3600

    def __init__(self, root: Path, limiter: RateLimiter, fetch_bytes=None):
        self.root, self.limiter = root, limiter
        self.fetch_bytes = fetch_bytes or self._http_bytes
        self.lock = threading.Lock()

    @staticmethod
    def _http_bytes(url: str) -> bytes:
        from urllib.parse import quote
        scheme, rest = url.split("://", 1)
        host, path = rest.split("/", 1)
        req = Request(f"{scheme}://{host}/{quote(path)}", headers={"User-Agent": USER_AGENT})
        try:
            with urlopen(req, timeout=20) as r:
                return r.read(8 * 1024 * 1024)
        except HTTPError as e:
            raise FeedError(f"HTTP {e.code}", 404 if e.code in (403, 404) else 502)
        except (URLError, TimeoutError, OSError) as e:
            raise FeedError(str(getattr(e, "reason", e)))

    def get(self, kind: str, name: str, mod: str = "vanilla") -> tuple[bytes, str]:
        if kind not in ASSET_KINDS:
            raise FeedError("unknown asset kind", 404)
        tmpl, ext = ASSET_KINDS[kind]
        if name.endswith("." + ext):
            name = name[: -len(ext) - 1]
        mod = (mod or "vanilla").lower()
        if not ASSET_NAME.match(name) or ".." in name or mod not in ASSET_MODS:
            raise FeedError("bad asset name", 400)
        f = self.root / kind / mod / f"{name}.{ext}"
        miss = f.with_suffix(f".{ext}.missing")
        if f.is_file():
            return f.read_bytes(), ext
        try:
            if time.time() - miss.stat().st_mtime < self.MISS_TTL:
                raise FeedError("not available", 404)
        except OSError:
            pass
        with self.lock:
            if f.is_file():
                return f.read_bytes(), ext
            self.limiter.wait()
            try:
                body = self.fetch_bytes(SQUADCALC + tmpl.format(mod=mod, name=name))
            except FeedError as e:
                if e.code == 404:
                    miss.parent.mkdir(parents=True, exist_ok=True)
                    miss.write_text(str(e))
                raise
            ok = body[:4] == b"RIFF" and body[8:12] == b"WEBP" if ext == "webp" else b"<svg" in body[:400]
            if not ok:  # an HTML error page, not the picture
                miss.parent.mkdir(parents=True, exist_ok=True)
                miss.write_text("not an image")
                raise FeedError("not available", 404)
            f.parent.mkdir(parents=True, exist_ok=True)
            tmp = f.with_suffix(f".tmp{threading.get_ident()}")
            tmp.write_bytes(body)
            os.replace(tmp, f)
            return body, ext


# ---------------------------------------------------------------- 3D scenery (cached, never in git)

# SquadCalc map name -> its map folder, which holds 3d/props.* (building meshes) and 3d/trees.* (vegetation)
SQUADCALC_3D_DIRS = {
    "AlBasrah": "albasrah", "Anvil": "anvil", "BlackCoast": "blackcoast", "Chora": "chora", "Fallujah": "fallujah",
    "FoolsRoad": "foolsroad", "GooseBay": "goosebay", "Gorodok": "gorodok", "Harju": "harju", "Jensen": "jensen",
    "Kamdesh": "kamdesh", "Kohat": "kohat", "Kokan": "kokan", "Lashkar": "lashkar", "Logar": "logar",
    "Manicouagan": "manicouagan", "Mestia": "mestia", "Mutaha": "mutaha", "Narva": "narva", "Narva_f": "narva",
    "OskilRiver": "oskilriver", "Pacific": "pacific", "Sanxian": "sanxian", "Skorpo": "skorpo", "Sumari": "sumari",
    "Tallil": "tallil", "Yehorivka": "yehorivka",
}
SCENERY_FILES = ("props.json", "props.bin", "trees.json", "trees.bin", "landscape.png")
# full-size ground pictures for the 3D view (#116), from the map's folder rather than its 3d/ folder
GROUND_FILES = ("basemap.webp", "terrainmap.webp", "topomap.webp")


def scenery_dir(map_id: str) -> str | None:
    """Our mapId ('Narva', 'Al_Basrah', 'OskilRiver') -> SquadCalc's map folder."""
    s = slug(map_id)
    for name, d in sorted(SQUADCALC_3D_DIRS.items(), key=lambda kv: -len(kv[0])):
        if s == slug(name) or s.startswith(slug(name)):
            return d
    return None


class Scenery:
    """Buildings, walls, bridges and trees of a map from SquadCalc's 3D mode (sh4rkman/SquadCalc, MIT
    Non-Commercial; geometry from the Squad SDK, (c) Offworld Industries). Fetched on first use, kept
    under <store>/scenery/<map>/ with a gzip copy, rechecked weekly. Served to squadprob only."""

    MAX_AGE = 7 * 24 * 3600
    MISS_TTL = 24 * 3600

    def __init__(self, root: Path, limiter: RateLimiter, fetch=None):
        self.root, self.limiter = root, limiter
        self.fetch = fetch or self._http
        self.lock = threading.Lock()

    @staticmethod
    def _http(url: str, since: float | None):
        """(body, last-modified) or (None, None) when unchanged since `since`."""
        from email.utils import formatdate
        headers = {"User-Agent": USER_AGENT}
        if since:
            headers["If-Modified-Since"] = formatdate(since, usegmt=True)
        try:
            with urlopen(Request(url, headers=headers), timeout=120) as r:
                ctype = r.headers.get("content-type") or ""
                body = r.read(256 * 1024 * 1024)
        except HTTPError as e:
            if e.code == 304:
                return None, None
            raise FeedError(f"HTTP {e.code}", 404 if e.code in (403, 404) else 502)
        except (URLError, TimeoutError, OSError) as e:
            raise FeedError(str(getattr(e, "reason", e)))
        if "html" in ctype:  # the site's page, not the file
            raise FeedError("not available", 404)
        return body, ctype

    def path(self, map_id: str, name: str) -> Path:
        d = scenery_dir(map_id)
        if not d or name not in SCENERY_FILES + GROUND_FILES:
            raise FeedError("no 3D scenery for this map", 404)
        return self.root / d / name

    def get(self, map_id: str, name: str, now=time.time) -> Path:
        """Path of the cached file (its gzip copy is the same path + '.gz'), fetching it when missing or old."""
        f = self.path(map_id, name)
        miss = f.with_name(f.name + ".missing")
        try:
            age = now() - f.stat().st_mtime
        except OSError:
            age = None
        if age is not None and age < self.MAX_AGE:
            return f
        try:
            if age is None and now() - miss.stat().st_mtime < self.MISS_TTL:
                raise FeedError("not available", 404)
        except OSError:
            pass
        with self.lock:
            try:
                age = now() - f.stat().st_mtime
                if age < self.MAX_AGE:
                    return f
                since = f.stat().st_mtime
            except OSError:
                since = None
            try:
                self.limiter.wait(max_wait=30.0)
                sub = "" if name in GROUND_FILES else "3d/"
                body, _ = self.fetch(f"{SQUADCALC}/api/img/maps/{f.parent.name}/{sub}{name}", since)
            except FeedError as e:
                if since is not None:
                    return f  # stale beats nothing
                if e.code == 404:
                    miss.parent.mkdir(parents=True, exist_ok=True)
                    miss.write_text(str(e))
                raise
            if body is None:  # unchanged: start the week again
                os.utime(f)
                return f
            if name.endswith(".json"):
                try:
                    json.loads(body)
                except ValueError:
                    raise FeedError("not JSON", 502)
            f.parent.mkdir(parents=True, exist_ok=True)
            tag = f".tmp{threading.get_ident()}"
            gz = f.with_name(f.name + ".gz")
            tmp, tmpgz = f.with_name(f.name + tag), gz.with_name(gz.name + tag)
            tmp.write_bytes(body)
            if name.endswith((".json", ".bin")):  # pictures are compressed already
                tmpgz.write_bytes(gzip.compress(body, 6))
                os.replace(tmpgz, gz)
            os.replace(tmp, f)
            return f


# ---------------------------------------------------------------- BattleMetrics

def _first(d: dict, *keys):
    for k in keys:
        v = d.get(k)
        if v not in (None, ""):
            return v
    return None


def bm_server_summary(doc: dict) -> dict:
    """A BattleMetrics server resource -> the fields squadprob uses."""
    a = doc.get("attributes") or {}
    det = a.get("details") or {}
    players = int(a.get("players") or 0)
    return {
        "id": str(doc.get("id") or a.get("id") or ""),
        "name": a.get("name") or "",
        "status": a.get("status"),
        "players": players,
        "max_players": a.get("maxPlayers"),
        "queue": _first(det, "squad_publicQueue", "publicQueue"),
        "country": a.get("country"),
        "rank": a.get("rank"),
        "layer": _first(det, "map", "layer", "squad_layer"),
        "next_layer": _first(det, "squad_nextLayer", "nextLayer", "squad_nextMap", "nextMap"),
        "game_mode": _first(det, "gameMode", "squad_gameMode"),
        "team1": _first(det, "squad_teamOne", "teamOne"),
        "team2": _first(det, "squad_teamTwo", "teamTwo"),
        "play_time": _first(det, "squad_playTime"),
        "updated": a.get("updatedAt"),
    }


def enemy_headcount(players: int, max_players=None) -> int:
    """Expected enemy team size: half the server, at least 1 when anyone is on, capped at 50."""
    if players <= 0:
        return 0
    return max(1, min(50, int(math.ceil(players / 2))))


class LayerIndex:
    """Map a layer name from BattleMetrics or SquadCalc to one of our built layers (index.json)."""

    def __init__(self, data_dir: Path):
        self.data_dir = data_dir
        self.mtime = None
        self.by_slug: dict[str, dict] = {}

    def refresh(self):
        f = self.data_dir / "index.json"
        try:
            m = f.stat().st_mtime
        except OSError:
            return
        if m == self.mtime:
            return
        try:
            idx = json.loads(f.read_text())
        except (OSError, ValueError):
            return
        by = {}
        for e in idx:
            for v in e.get("variants", []):
                for l in v.get("layers", []):
                    rec = {"raw_name": l.get("rawName"), "name": l.get("name"), "map_id": e.get("mapId"),
                           "variant": v.get("id"), "gamemode": l.get("gamemode")}
                    by[slug(l.get("rawName", ""))] = rec
                    by.setdefault(slug(l.get("name", "")), rec)
        self.by_slug, self.mtime = by, m

    def match(self, name: str | None) -> dict | None:
        if not name:
            return None
        self.refresh()
        s = slug(name)
        if s in self.by_slug:
            return self.by_slug[s]
        # 'Narva RAAS v1' vs 'Narva_RAAS_v1', or a raw name with a faction suffix
        for k, rec in self.by_slug.items():
            if k and (s.startswith(k) or k.startswith(s)) and len(min(s, k, key=len)) >= 8:
                return rec
        return None

    def variant_of(self, raw: str) -> dict | None:
        return self.match(raw)


class MapChangeTracker:
    """Remembers the last layer seen per server so a map change can be flagged."""

    def __init__(self, path: Path):
        self.path = path
        self.lock = threading.Lock()

    def observe(self, server_id: str, layer: str | None, now=time.time):
        with self.lock:
            try:
                state = json.loads(self.path.read_text())
            except (OSError, ValueError):
                state = {}
            cur = state.get(server_id) or {}
            changed = bool(layer) and cur.get("layer") not in (None, layer)
            if layer and cur.get("layer") != layer:
                cur = {"layer": layer, "since": now(), "previous": cur.get("layer")}
                state[server_id] = cur
                self.path.parent.mkdir(parents=True, exist_ok=True)
                tmp = self.path.with_suffix(".tmp")
                tmp.write_text(json.dumps(state))
                os.replace(tmp, self.path)
            return {"changed": changed, "since": cur.get("since"), "previous": cur.get("previous")}


class Feeds:
    """Everything server.py needs. TTLs in seconds."""

    TTL_SC_LAYERS = 24 * 3600
    TTL_SC_LAYER = 24 * 3600
    TTL_SC_POSITIONS = 6 * 3600
    TTL_BM_SEARCH = 60
    TTL_BM_SERVER = 20

    def __init__(self, store: Path, data_dir: Path, fetch=http_json, bm_token: str | None = None,
                 steam_key: str | None = None):
        cache = Cache(store / "feeds")
        self.bm_token, self.steam_key = bm_token, steam_key
        self.steam_limiter = RateLimiter(0.2, 120)
        self.mem: dict[str, tuple[float, object]] = {}
        self.squadcalc = Feed("squadcalc", SQUADCALC, cache, RateLimiter(1.0, 30), fetch=fetch)
        bm_headers = {"Authorization": f"Bearer {bm_token}"} if bm_token else {}
        # BattleMetrics allows 60/min unauthenticated; stay well under
        self.battlemetrics = Feed("battlemetrics", BATTLEMETRICS, cache, RateLimiter(0.5, 40), headers=bm_headers, fetch=fetch)
        self.layers = LayerIndex(data_dir)
        self.assets = Assets(store / "assets", self.squadcalc.limiter)
        self.scenery = Scenery(store / "scenery", RateLimiter(2.0, 20))
        self.changes = MapChangeTracker(store / "feeds" / "battlemetrics-layers.json")

    # SquadCalc
    def sc_layers(self, map_id: str):
        m = squadcalc_map_name(map_id)
        if not m:
            raise FeedError(f"SquadCalc has no map matching {map_id!r}", 404)
        data, meta = self.squadcalc.get("/api/get/layers", {"map": m}, self.TTL_SC_LAYERS)
        return {"map": m, "layers": data, **meta, "credit": SQUADCALC_CREDIT}

    def sc_layer(self, name: str):
        data, meta = self.squadcalc.get("/api/get/layer", {"name": name.lower()}, self.TTL_SC_LAYER)
        return {"layer": data, **meta, "credit": SQUADCALC_CREDIT}

    def sc_priors(self, layer_or_map: str, weapon: str | None = None, res: int = 64):
        rec = self.layers.match(layer_or_map)
        map_id = rec["map_id"] if rec else layer_or_map
        m = squadcalc_map_name(map_id) or squadcalc_map_name(layer_or_map.split("_")[0])
        if not m:
            raise FeedError(f"SquadCalc has no map matching {layer_or_map!r}", 404)
        w = squadcalc_weapon(weapon) if weapon else None
        if weapon and not w:
            raise FeedError(f"unknown weapon {weapon!r}", 400)
        res = max(16, min(128, int(res)))
        weapons, m1 = self.squadcalc.get("/api/get/weapons", {"map": m, "weapon": w}, self.TTL_SC_POSITIONS)
        targets, m2 = self.squadcalc.get("/api/get/targets", {"map": m, "weapon": w}, self.TTL_SC_POSITIONS)
        out = priors_from(weapons, targets, res)
        out.update({"map": m, "weapon": w, "layer": rec["raw_name"] if rec else None,
                    "variant": rec["variant"] if rec else None,
                    "fetched": min(m1["fetched"], m2["fetched"]), "stale": m1["stale"] or m2["stale"],
                    "credit": SQUADCALC_CREDIT})
        return out

    # Game servers: BattleMetrics when a token is configured (its API now needs a subscription),
    # otherwise Steam: server list (needs a Steam Web API key) and A2S queries.
    def servers_search(self, search: str, limit: int = 10):
        limit = max(1, min(25, int(limit)))
        search = re.sub(r"[\\*]", "", search or "")[:80]
        if self.bm_token:
            params = {"filter[game]": "squad", "page[size]": limit, "sort": "-players"}
            if search:
                params["filter[search]"] = search
            data, meta = self.battlemetrics.get("/servers", params, self.TTL_BM_SEARCH)
            servers = [bm_server_summary(d) for d in (data.get("data") or [])]
            credit = BATTLEMETRICS_CREDIT
        elif self.steam_key:
            servers, meta = self._steam_search(search, limit)
            credit = STEAM_CREDIT
        else:
            servers, meta = self._squadcalc_servers()
            q = slug(search)
            if q:
                servers = [x for x in servers if q in slug(x["name"]) or q in slug(x.get("layer") or "")]
            servers = sorted(servers, key=lambda x: -(x["players"] or 0))[:limit]
            credit = SQUADCALC_SERVERS_CREDIT
        for s in servers:
            s["layer_match"] = self.layers.match(s.get("layer"))
        return {"servers": servers, **meta, "credit": credit}

    def _steam_search(self, search: str, limit: int):
        key = f"search:{search.lower()}:{limit}"
        hit = self.mem.get(key)
        if hit and time.time() - hit[0] < self.TTL_BM_SEARCH:
            return hit[1], {"fetched": hit[0], "cached": True, "stale": False}
        try:
            self.steam_limiter.wait()
            if not self.steam_key:
                # Steam's keyless master server (hl2master.steampowered.com) no longer exists
                raise FeedError("server search needs a Steam Web API key (STEAM_API_KEY on the homeserver); "
                                "you can still link a server by its ip:query port", 400)
            servers = a2s.steam_web_list(search, self.steam_key, limit)
        except FeedError:
            raise
        except (OSError, ValueError, a2s.A2SError) as e:
            if hit:
                return hit[1], {"fetched": hit[0], "cached": True, "stale": True, "error": str(e)}
            raise FeedError(f"Steam server list: {e}")
        t = time.time()
        self.mem[key] = (t, servers)
        return servers, {"fetched": t, "cached": False, "stale": False}

    def _squadcalc_servers(self):
        """SquadCalc's own server browser feed (BattleMetrics-shaped, no key needed)."""
        data, meta = self.squadcalc.get("/api/get/servers", None, self.TTL_BM_SEARCH)
        # SquadCalc answers {"success": true, "servers": [BattleMetrics server resources]}
        rows = (data.get("servers") or data.get("data")) if isinstance(data, dict) else data
        return [bm_server_summary(d) for d in (rows or []) if isinstance(d, dict)], meta

    def server(self, server_id: str):
        """server_id: a BattleMetrics id (digits) or a query address 'ip:port'."""
        server_id = (server_id or "").strip()
        if re.fullmatch(r"\d{1,12}", server_id):
            if self.bm_token:
                data, meta = self.battlemetrics.get(f"/servers/{server_id}", None, self.TTL_BM_SERVER)
                s = bm_server_summary(data.get("data") or {})
                credit = BATTLEMETRICS_CREDIT
            else:
                servers, meta = self._squadcalc_servers()
                found = [x for x in servers if x["id"] == server_id]
                if not found:
                    raise FeedError("server not in SquadCalc's server list; use its ip:query port", 404)
                s = found[0]
                credit = SQUADCALC_SERVERS_CREDIT
        else:
            try:
                addr = a2s.parse_addr(server_id)
            except a2s.A2SError as e:
                raise FeedError(str(e), 400)
            key = f"a2s:{addr[0]}:{addr[1]}"
            hit = self.mem.get(key)
            if hit and time.time() - hit[0] < self.TTL_BM_SERVER:
                s, meta = dict(hit[1]), {"fetched": hit[0], "cached": True, "stale": False}
            else:
                try:
                    self.steam_limiter.wait()
                    s = a2s.squad_summary(addr, a2s.query(addr))
                except a2s.A2SError as e:
                    if hit:
                        s, meta = dict(hit[1]), {"fetched": hit[0], "cached": True, "stale": True, "error": str(e)}
                    else:
                        raise FeedError(str(e), 504)
                else:
                    t = time.time()
                    self.mem[key] = (t, dict(s))
                    meta = {"fetched": t, "cached": False, "stale": False}
            credit = STEAM_CREDIT
        s["layer_match"] = self.layers.match(s.get("layer"))
        s["next_layer_match"] = self.layers.match(s.get("next_layer"))
        s["enemy_headcount"] = enemy_headcount(int(s.get("players") or 0), s.get("max_players"))
        s["map_change"] = self.changes.observe(s["id"] or server_id, s.get("layer"))
        return {"server": s, **meta, "credit": credit}
