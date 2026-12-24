#!/usr/bin/env python3
"""Build normalized map data for squadprob.

Merges:
  * Squad Wiki map pipeline (layers, objectives, lanes, minimap images)
    github.com/Squad-Wiki-Editorial/squad-wiki-pipeline-map-data
  * SquadCalc heightmaps (optional, PNG per map, R/B encoded) + its maps.js corners
  * squadmc-maps heightmaps (fallback, 2020, JPG R/B encoded)

Output layout (under --out):
  index.json                         list of maps -> variants -> layers
  variants/<variantId>/meta.json     corners (m), image, heightmap info
  variants/<variantId>/minimap-<hash>.webp   (named after its content: the app caches it for good)
  variants/<variantId>/height.bin    float32 little-endian heights (m), HxW from meta
  layers/<rawName>.json              normalized layer

Coordinates: metres, local to the variant's minimap: x east from minX, y south from minY.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import math
import re
import shutil
import struct
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

from PIL import Image

Image.MAX_IMAGE_PIXELS = None
HEIGHT_RES = 512
IMG_MAX = 4096


def slug(s: str) -> str:
    return re.sub(r"[^a-z0-9]+", "", s.lower())


def corners_m(layer) -> tuple[float, float, float, float] | None:
    c = layer.get("mapTextureCorners") or []
    if len(c) < 2:
        return None
    xs = (c[0]["location_x"] / 100, c[1]["location_x"] / 100)
    ys = (c[0]["location_y"] / 100, c[1]["location_y"] / 100)
    return (round(min(xs), 1), round(min(ys), 1), round(max(xs), 1), round(max(ys), 1))


def approx_same(a, b, tol=3.0) -> bool:
    return all(abs(p - q) <= tol for p, q in zip(a, b))


def load_js_array(path: Path, export_name: str):
    """Evaluate a JS module exporting an array via node and return it as JSON."""
    src = path.read_text()
    m = re.search(rf"\b{export_name}\s*=\s*\[", src)
    if not m:
        raise SystemExit(f"{export_name} not found in {path}")
    i = m.end() - 1
    depth, j, quote = 0, i, None
    while j < len(src):
        ch = src[j]
        if quote:
            if ch == "\\":
                j += 1
            elif ch == quote:
                quote = None
        elif ch in "\"'`":
            quote = ch
        elif ch == "/" and src[j + 1] == "/":
            j = src.index("\n", j)
            continue
        elif ch == "[":
            depth += 1
        elif ch == "]":
            depth -= 1
            if depth == 0:
                break
        j += 1
    prelude = "const FOBEXCLUSIONS={small:300,medium:400,large:500};"
    js = prelude + "const __A=" + src[i : j + 1] + ";process.stdout.write(JSON.stringify(__A));"
    out = subprocess.check_output(["node", "-e", js])
    return json.loads(out)


def decode_rb_height(img: Image.Image, zscale: float):
    img = img.convert("RGB")
    w, h = img.size
    px = img.tobytes()
    out = [0.0] * (w * h)
    for i in range(w * h):
        r = px[3 * i]
        b = px[3 * i + 2]
        out[i] = (255 + r - b) * zscale
    return out, w, h


# the wiki pipeline names some maps' images differently from their layers' rawNames
WIKI_ALIASES = {"manicouagan_": "manic_", "lashkar_": "lashkarvalley_"}


def wiki_names(raw: str):
    """Image file names the wiki may use for a layer (rawName first, then known aliases)."""
    r = raw.lower()
    yield r + ".jpg"
    for a, b in WIKI_ALIASES.items():
        if r.startswith(a):
            yield b + r[len(a):] + ".jpg"


def covers(src, dst, need=0.9):
    """True when the source rectangle covers at least `need` of the destination's area (a variant that
    sticks a few metres past the source image, like Manicouagan Seed v1, still gets it)."""
    ix = min(src[2], dst[2]) - max(src[0], dst[0])
    iy = min(src[3], dst[3]) - max(src[1], dst[1])
    area = (dst[2] - dst[0]) * (dst[3] - dst[1])
    return ix > 0 and iy > 0 and area > 0 and ix * iy >= need * area


def squadmc_zscale(extra: dict) -> float:
    """Metres per decoded heightmap unit for a squadmc-maps entry. squadmc's own generator (mapdata.js
    `scale()`) multiplies the level range (levels[1] - levels[0]) / 10000 by the z factor; the z factor
    alone is 1 for Belaya, which made its relief about 14x too tall (#393)."""
    z = (extra.get("scale") or [1, 1, 0.1])[2]
    levels = extra.get("levels")
    if levels and len(levels) == 2:
        return (levels[1] - levels[0]) / 10000 * z
    return z


def square_frame(c0, c1):
    """World corners (x0, y0, x1, y1) of a SquadCalc map picture. The pictures are square, but Skorpo's
    corners are 6849 x 6869 m, which put everything on it up to 20 m off: the longer side is the true one."""
    x, y = min(c0[0], c1[0]), min(c0[1], c1[1])
    side = max(abs(c1[0] - c0[0]), abs(c1[1] - c0[1]))
    return x, y, x + side, y + side


def padded(im: Image.Image, box, size, resample):
    """im.resize(size, box=box) where the box may run past the image: the edge pixels are stretched out."""
    w, h = im.size
    p = int(max(0.0, -box[0], -box[1], box[2] - w, box[3] - h)) + 2
    if p > 2:
        big = Image.new(im.mode, (w + 2 * p, h + 2 * p))
        big.paste(im, (p, p))
        big.paste(im.crop((0, 0, w, 1)).resize((w, p)), (p, 0))
        big.paste(im.crop((0, h - 1, w, h)).resize((w, p)), (p, h + p))
        big.paste(big.crop((p, 0, p + 1, h + 2 * p)).resize((p, h + 2 * p)), (0, 0))
        big.paste(big.crop((w + p - 1, 0, w + p, h + 2 * p)).resize((p, h + 2 * p)), (w + p, 0))
        im, box = big, (box[0] + p, box[1] + p, box[2] + p, box[3] + p)
    else:
        box = (max(0.0, box[0]), max(0.0, box[1]), min(float(w), box[2]), min(float(h), box[3]))
    return im.resize(size, resample, box=box)


def webp(im: Image.Image) -> bytes:
    buf = io.BytesIO()
    im.save(buf, "WEBP", quality=82, method=4)
    return buf.getvalue()


def put_image(vdir: Path, data: bytes) -> str:
    """Write a variant's map picture under a name that changes with its content."""
    name = f"minimap-{hashlib.sha256(data).hexdigest()[:10]}.webp"
    (vdir / name).write_bytes(data)
    return name


def resample_height(src_img: Image.Image, zscale: float, src_corners, dst_corners, res=HEIGHT_RES):
    """Crop/resample a heightmap covering src_corners to a res x res grid over dst_corners."""
    sx0, sy0, sx1, sy1 = src_corners
    dx0, dy0, dx1, dy1 = dst_corners
    w, h = src_img.size
    # pixel box in source image matching destination corners
    box = (
        (dx0 - sx0) / (sx1 - sx0) * w,
        (dy0 - sy0) / (sy1 - sy0) * h,
        (dx1 - sx0) / (sx1 - sx0) * w,
        (dy1 - sy0) / (sy1 - sy0) * h,
    )
    # resample R and B channels separately to avoid mixing the encoding
    rgb = src_img.convert("RGB")
    r, _, b = rgb.split()
    r = padded(r, box, (res, res), Image.BILINEAR)
    b = padded(b, box, (res, res), Image.BILINEAR)
    rb, bb = r.tobytes(), b.tobytes()
    return [(255 + rb[i] - bb[i]) * zscale for i in range(res * res)]


def parse_objectives(layer, c0):
    """Return slots: [{id, order, team, name, x, y, points:[{name,x,y,r}]}]."""
    x0, y0 = c0
    slots = []
    for key, obj in (layer.get("objectives") or {}).items():
        m = re.match(r"^(\d+)", key)
        order = int(m.group(1)) if m else 999
        team = None
        if "main" in key.lower():
            team = 1 if "team1" in key.lower().replace(" ", "") else 2 if "team2" in key.lower().replace(" ", "") else None
        pts = []
        if "points" in obj and isinstance(obj["points"], list):
            for p in obj["points"]:
                pts.append(point_of(p, x0, y0))
            loc = obj.get("avgLocation") or {}
            ax = loc.get("location_x")
            ay = loc.get("location_y")
            cx = ax / 100 - x0 if ax is not None else sum(p["x"] for p in pts) / max(1, len(pts))
            cy = ay / 100 - y0 if ay is not None else sum(p["y"] for p in pts) / max(1, len(pts))
            name = " / ".join(p["name"] for p in pts) if pts else key
        else:
            p = point_of(obj, x0, y0)
            pts.append(p)
            cx, cy, name = p["x"], p["y"], ("Main" if team else p["name"])
        slots.append({"id": key, "order": order, "team": team, "name": name, "x": round(cx, 1), "y": round(cy, 1), "points": pts})
    slots.sort(key=lambda s: (s["order"], s["id"]))
    return slots


def _f(v, d=0.0):
    try:
        return float(v)
    except (TypeError, ValueError):
        return d


def shapes_of(objs, x0, y0):
    """Capture zone shapes from SDK objects, in local metres (x east, y south), following SquadCalc's
    squadCapZone.js (github.com/sh4rkman/SquadCalc, credited). Rotation is degrees clockwise on the map
    (y down): a local offset (dx, dy) maps to (dx cos - dy sin, dx sin + dy cos).
      circle:  {kind, x, y, r, z}                  a sphere in the game
      box:     {kind, x, y, hx, hy, rot, z, hz}     half extents along the unrotated x and y axes, hz upward
      capsule: {kind, x, y, r, half, rot}          a box of half extents (r, half) plus circles of radius r
                                                   at (0, +-half) before rotation (z too)
    z is the piece's centre height in absolute game metres (location_z / 100), for the 3D view (#119).
    sphereRadius is set on boxes and capsules too (as the bounding radius), so the flags decide the kind."""
    out = []
    for o in objs or []:
        x = round(_f(o.get("location_x")) / 100 - x0, 1)
        y = round(_f(o.get("location_y")) / 100 - y0, 1)
        zk = {"z": round(_f(o["location_z"]) / 100, 1)} if o.get("location_z") is not None else {}
        if o.get("isSphere") or not (o.get("isBox") or o.get("isCapsule")):
            out.append({"kind": "circle", "x": x, "y": y, "r": round(_f(o.get("sphereRadius"), 5000) / 100, 1), **zk})
            continue
        be = o.get("boxExtent") or {}
        rot = _f(be.get("rotation_z"))
        ry, rx = _f(be.get("rotation_y")), _f(be.get("rotation_x"))
        if 89 < abs(ry) < 91:  # lying on its side (often capsules)
            rot = rot - (rx + ry) if ry > 0 else rot + (rx + ry)
        rot = round(rot, 2)
        if o.get("isBox"):
            hx = abs(_f(be.get("extent_x")) / 100 * _f(be.get("scaling_x"), 1.0))
            hy = abs(_f(be.get("extent_y")) / 100 * _f(be.get("scaling_y"), 1.0))
            hz = abs(_f(be.get("extent_z")) / 100 * _f(be.get("scaling_z"), 1.0))
            out.append({"kind": "box", "x": x, "y": y, "hx": round(hx, 1), "hy": round(hy, 1), "rot": rot, **zk, "hz": round(hz, 1)})
        else:
            r = _f(o.get("capsuleRadius")) / 100
            half = (_f(o.get("capsuleLength")) - _f(o.get("capsuleRadius"))) / 100
            if _f(o.get("capsuleLength")) == _f(o.get("capsuleRadius")):
                rot = 0.0
            out.append({"kind": "capsule", "x": x, "y": y, "r": round(abs(r), 1), "half": round(abs(half), 1), "rot": rot, **zk})
    return out


def protection_zones(L, x0, y0):
    """Main protection zones: one entry per object, keeping the old circle (r = bounding radius) and adding
    the real shape and the zone's deployable lock distance (m, deployableLockDistance / 100)."""
    out = []
    for z in (L.get("mapAssets") or {}).get("protectionZones") or []:
        lock = z.get("deployableLockDistance")
        for o in z.get("objects") or []:
            e = {"team": int(_f(z.get("teamid"), 0)), "x": round(_f(o.get("location_x")) / 100 - x0, 1),
                 "y": round(_f(o.get("location_y")) / 100 - y0, 1), "r": round(_f(o.get("sphereRadius"), 15000) / 100, 1),
                 "shapes": shapes_of([o], x0, y0)}
            if lock is not None:
                e["lockDistance"] = round(_f(lock) / 100, 1)
            out.append(e)
    return out


def no_deploy_zones(L, x0, y0):
    """Explicit no-deploy zones (only Destruction layers carry them, under capturePoints.destructionObject).
    Their objects have no shape flags: boxExtent.location_x/y are half extents (cm), unrotated. Objects under
    5 m are markers (or unscaled, as in the old wiki data) and are skipped."""
    out = []
    dobj = (L.get("capturePoints") or {}).get("destructionObject") or {}
    for z in dobj.get("noDeployZones") or []:
        shapes = []
        for o in z.get("objects") or []:
            be = o.get("boxExtent") or {}
            hx, hy = abs(_f(be.get("location_x"))) / 100, abs(_f(be.get("location_y"))) / 100
            if hx < 5 or hy < 5:
                continue
            shapes.append({"kind": "box", "x": round(_f(o.get("location_x")) / 100 - x0, 1), "y": round(_f(o.get("location_y")) / 100 - y0, 1),
                           "hx": round(hx, 1), "hy": round(hy, 1), "rot": 0.0})
        if shapes:
            out.append({"name": z.get("name") or z.get("type") or "", "shapes": shapes})
    return out


def map_camera(L, x0, y0):
    """Where the respawn screen's camera sits (SquadCalc's mapCameraActor, #271): local metres, z in absolute
    game metres, yaw in degrees clockwise from east, pitch in degrees up. None when the source has none; the
    wiki data never does. Unreal's order (x roll, y pitch, z yaw) is an assumption, not compared with the game."""
    c = L.get("mapCameraActor")
    try:
        x, y, z, yaw, pitch = (float(c[k]) for k in ("location_x", "location_y", "location_z", "rotation_z", "rotation_y"))
    except (KeyError, TypeError, ValueError):
        return None
    if not all(map(math.isfinite, (x, y, z, yaw, pitch))):
        return None
    return {"x": round(x / 100 - x0, 1), "y": round(y / 100 - y0, 1), "z": round(z / 100, 1), "yaw": round(yaw, 2), "pitch": round(pitch, 2)}


def point_of(p, x0, y0):
    r = 50.0
    objs = p.get("objects") or []
    if objs:
        try:
            r = float(objs[0].get("sphereRadius", 5000)) / 100
        except (TypeError, ValueError):
            pass
    out = {
        "name": p.get("name") or p.get("objectName", "?"),
        "x": round(p["location_x"] / 100 - x0, 1),
        "y": round(p["location_y"] / 100 - y0, 1),
        "r": round(max(10.0, min(r, 400.0)), 1),
    }
    shapes = shapes_of(objs, x0, y0)
    if shapes:
        out["shapes"] = shapes
    return out


def norm_id(s: str) -> str:
    """Match '03-Lavender Farm' with '03-LavenderFarm'."""
    return re.sub(r"\s+", "", s).lower()


def parse_graph(layer, slots):
    cp = layer.get("capturePoints") or {}
    ids = {norm_id(s["id"]): s["id"] for s in slots}
    edges, lanes = set(), []

    def resolve(n):
        return ids.get(norm_id(n))

    def add_links(links):
        for l in links or []:
            a, b = resolve(l.get("nodeA", "")), resolve(l.get("nodeB", ""))
            if a and b:
                edges.add((a, b))

    lanes_obj = cp.get("lanes") or {}
    add_links(lanes_obj.get("links"))
    add_links((cp.get("clusters") or {}).get("links"))
    for name, lo in (lanes_obj.get("laneObjects") or {}).items():
        seq = [resolve(n) for n in lo.get("pointsOrder") or []]
        seq = [s for s in seq if s]
        if not seq:
            # derive from links
            seq = []
            for l in lo.get("laneLinks") or []:
                for n in (l.get("nodeA"), l.get("nodeB")):
                    r = resolve(n or "")
                    if r and r not in seq:
                        seq.append(r)
        add_links(lo.get("laneLinks"))
        lanes.append({"name": name, "slots": seq})
    order = (cp.get("points") or {}).get("pointsOrder")
    if order:
        seq = [resolve(n) for n in order]
        seq = [s for s in seq if s]
        for a, b in zip(seq, seq[1:]):
            edges.add((a, b))
        if not lanes and len(seq) > 2:
            lanes.append({"name": "Line", "slots": seq})
    return [list(e) for e in sorted(edges)], lanes


def team_info(t, tc=None):
    t = t or {}
    if not t and tc:
        return {"faction": tc.get("defaultFaction"), "short": tc.get("defaultFaction"), "tickets": tc.get("tickets"),
                "playerPercent": tc.get("playerPercent", 50)}
    return {
        "faction": t.get("faction"),
        "short": t.get("shortName"),
        "tickets": t.get("tickets"),
        "playerPercent": t.get("playerPercent", 50),
    }


def round_timer(L):
    """Layer timer fields. No source (wiki pipeline or SquadCalc) carries a base match time limit, so
    timeLimit stays null. Destruction layers add roundTimerIncrease seconds of round time per phase."""
    do = (L.get("capturePoints") or {}).get("destructionObject") or {}
    inc = do.get("roundTimerIncrease")
    return {"timeLimit": None,
            "roundTimerIncrease": int(inc) if isinstance(inc, (int, float)) and do.get("timerIncreasePerPhaseActive", True) else None}


def norm_vehicle(x):
    return {
        "type": x.get("type"), "rawType": x.get("rawType"), "icon": x.get("icon"),
        "count": x.get("count", 1), "delay": x.get("delay", 0), "respawn": x.get("respawnTime", 0),
        "vehType": x.get("vehType") or "?", "seats": (x.get("passengerSeats") or 0) + (x.get("driverSeats") or 0),
        "amphibious": bool(x.get("isAmphibious")), "atgm": bool(x.get("ATGM")), "tickets": x.get("ticketValue"),
        "singleUse": bool(x.get("singleUse")),
    }


def merge_vehicles(lst):
    out = {}
    for v in lst:
        k = (v["rawType"], v["delay"], v["respawn"])
        if k in out:
            out[k]["count"] += v["count"]
        else:
            out[k] = dict(v)
    return list(out.values())


def layer_units(L, all_units):
    """Return ({1:[unitIds], 2:[...]}, {1: default, 2: default}) and fill all_units."""
    allowed, defaults = {1: [], 2: []}, {}
    units = L.get("units")
    if isinstance(units, dict) and units:
        for key, lst in units.items():
            team = 1 if "1" in key else 2
            for u in lst or []:
                uid = u.get("unitObjectName")
                if not uid:
                    continue
                all_units.setdefault(uid, {
                    "id": uid, "faction": u.get("shortName") or u.get("factionID"), "factionName": u.get("factionName"),
                    "name": u.get("displayName"), "type": u.get("type"),
                    "vehicles": merge_vehicles([norm_vehicle(x) for x in u.get("vehicles") or []]),
                })
                allowed[team].append(uid)
        tc = L.get("teamConfigs") or {}
        for t in (1, 2):
            d = (tc.get(f"team{t}") or {}).get("defaultFactionUnit")
            if d:
                defaults[t] = d
    else:
        for t in (1, 2):
            team = L.get(f"team{t}") or {}
            if team.get("vehicles"):
                uid = f"{L['rawName']}_team{t}"
                all_units[uid] = {"id": uid, "faction": team.get("shortName"), "factionName": team.get("faction"),
                                  "name": team.get("teamSetupName") or "Layer default", "type": "Layer default",
                                  "vehicles": merge_vehicles([norm_vehicle(x) for x in team["vehicles"]])}
                allowed[t].append(uid)
                defaults[t] = uid
    return allowed, defaults


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--wiki", required=True, help="path to squad-wiki-pipeline-map-data/completed_output/_Current Version")
    ap.add_argument("--squadcalc-maps", help="SquadCalc src/data/maps.js")
    ap.add_argument("--squadcalc-dir", help="SquadCalc cache: heightmaps/<map>/heightmap.png, images/<map>_basemap.webp, layers/<raw>.json")
    ap.add_argument("--squadmc", help="squadmc-maps/public dir (mapdata.js, heightmaps/)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--only", help="comma-separated mapIds to build (dev)")
    args = ap.parse_args()

    wiki = Path(args.wiki)
    out = Path(args.out)
    (out / "layers").mkdir(parents=True, exist_ok=True)
    (out / "variants").mkdir(parents=True, exist_ok=True)

    by_raw = {L["rawName"]: L for L in json.loads((wiki / "finished.json").read_text())["Maps"]}
    n_wiki = len(by_raw)
    scdir = Path(args.squadcalc_dir) if args.squadcalc_dir else None
    n_sc = 0
    if scdir and (scdir / "layers").exists():
        for p in sorted((scdir / "layers").glob("*.json")):
            try:
                L = json.loads(p.read_text())
            except json.JSONDecodeError:
                continue
            if isinstance(L, dict) and L.get("rawName") and L.get("mapId"):
                by_raw[L["rawName"]] = L  # SquadCalc data is newer: it wins
                n_sc += 1
    layers = list(by_raw.values())
    print(f"layers: wiki={n_wiki} squadcalc={n_sc} merged={len(layers)}")
    images = {p.name.lower(): p for p in (wiki / "images").iterdir()}
    only = set(args.only.split(",")) if args.only else None

    # heightmap sources
    hsources = []  # (priority, name_slug, corners, zscale, path, label)
    isources = []  # (name_slug, corners, path)
    fob_excl = {}  # name_slug -> FOB-to-FOB exclusion radius (m), from SquadCalc maps.js
    sc3d = []  # (name_slug, corners, {corner0, size, heightScale, zOffset}): SquadCalc's 3D terrain frame
    if args.squadcalc_maps and scdir:
        for m in load_js_array(Path(args.squadcalc_maps), "MAPS"):
            if "MODS" in m["mapURL"]:
                continue
            base = m["mapURL"].strip("/").split("/")[-1]
            if m.get("radiusExclusion"):
                fob_excl[slug(m["name"])] = m["radiusExclusion"]
            c0, c1 = m["SDK_data"]["minimap"]["corner0"], m["SDK_data"]["minimap"]["corner1"]
            cc = square_frame(c0, c1)
            l3 = m["SDK_data"].get("landscape3D") or {}
            sc3d.append((slug(m["name"]), cc, {
                "dir": base, "corner0": c0, "size": cc[2] - cc[0],
                "heightScale": (l3.get("landscapeScale") or m["SDK_data"]["landscapeScale"])[2],
                "zOffset": l3.get("zOffset", m["SDK_data"].get("zOffset", 0.0))}))
            p = scdir / "heightmaps" / base / "heightmap.png"
            if p.exists() and p.stat().st_size > 1000:
                hsources.append((0, slug(m["name"]), cc, m["SDK_data"]["landscapeScale"][2], p, "squadcalc"))
            ip = scdir / "images" / f"{base}_basemap.webp"
            if ip.exists() and ip.stat().st_size > 1000:
                isources.append((slug(m["name"]), cc, ip))
    if args.squadmc:
        sm = Path(args.squadmc)
        for m in load_js_array(sm / "mapdata.js", "MAPDATA"):
            hm = m.get("heightmap")
            ex = m.get("extra") or {}
            mm = ex.get("minimap")
            if not hm or not mm:
                continue
            p = sm / hm["url"].lstrip("/")
            if p.exists():
                (ax, ay), (bx, by) = mm
                hsources.append((1, slug(m["name"]), (min(ax, bx), min(ay, by), max(ax, bx), max(ay, by)),
                                 squadmc_zscale(ex), p, "squadmc"))

    # group layers into variants by (mapId, minimap, corners)
    variants: dict[str, dict] = {}
    by_map = defaultdict(list)
    for L in sorted(layers, key=lambda L: 0 if L.get("minimapTexture") else 1):
        if L["mapId"].lower().startswith("tutorial"):
            continue
        if only and L["mapId"] not in only:
            continue
        c = corners_m(L)
        if c is None:
            continue
        vid = None
        for k, v in variants.items():
            tex = L.get("minimapTexture")
            if v["mapId"] == L["mapId"] and (not tex or v["minimapTexture"] == tex) and approx_same(v["corners"], c):
                vid = k
                break
        if vid is None:
            vid = slug(L["mapId"] + "_" + (L.get("minimapTexture") or "main"))
            n = 2
            while vid in variants:
                vid = slug(L["mapId"] + "_" + (L.get("minimapTexture") or "main")) + str(n)
                n += 1
            variants[vid] = {"id": vid, "mapId": L["mapId"], "mapName": L["mapName"], "minimapTexture": L.get("minimapTexture") or L["mapId"],
                             "corners": c, "layers": []}
        variants[vid]["layers"].append(L)

    index = defaultdict(lambda: {"variants": []})
    all_units: dict[str, dict] = {}
    for vid, v in variants.items():
        x0, y0, x1, y1 = v["corners"]
        vdir = out / "variants" / vid
        vdir.mkdir(parents=True, exist_ok=True)
        # minimap image: prefer RAAS, AAS, then anything
        pref = sorted(v["layers"], key=lambda L: {"RAAS": 0, "AAS": 1, "Invasion": 2}.get(L["gamemode"], 3))
        img_src = None
        for L in pref:
            p = next((images[n] for n in wiki_names(L["rawName"]) if n in images), None)
            if p:
                img_src = p
                break
        image = None
        ms = slug(v["mapName"]), slug(v["mapId"])
        for nslug, ic, ip in isources:
            if any(nslug[:5] == s[:5] for s in ms) and covers(ic, (x0, y0, x1, y1)):
                im = Image.open(ip).convert("RGB")
                w, h = im.size
                box = ((x0 - ic[0]) / (ic[2] - ic[0]) * w, (y0 - ic[1]) / (ic[3] - ic[1]) * h,
                       (x1 - ic[0]) / (ic[2] - ic[0]) * w, (y1 - ic[1]) / (ic[3] - ic[1]) * h)
                whole = box[0] > -0.5 and box[1] > -0.5 and abs(box[2] - w) < 0.5 and abs(box[3] - h) < 0.5
                if whole and max(w, h) <= IMG_MAX and ip.suffix == ".webp":
                    # already the picture we want: keep it as it is rather than compress it again
                    image = {"file": put_image(vdir, ip.read_bytes()), "source": "squadcalc", "from": ip.name}
                    img_src = None
                    break
                im = padded(im, box, (min(IMG_MAX, int(box[2] - box[0])), min(IMG_MAX, int(box[3] - box[1]))), Image.LANCZOS)
                image = {"file": put_image(vdir, webp(im)), "source": "squadcalc", "from": ip.name}
                img_src = None
                break
        if img_src and not image:
            im = Image.open(img_src).convert("RGB")
            if max(im.size) > IMG_MAX:
                im = im.resize((IMG_MAX, IMG_MAX), Image.LANCZOS)
            image = {"file": put_image(vdir, webp(im)), "source": "squad-wiki", "from": img_src.name}

        # heightmap: name match + area overlap; prefer squadcalc
        height = None
        cands = []
        for pri, nslug, hc, z, p, label in hsources:
            if not any(nslug[:5] == s[:5] for s in ms):
                continue
            # destination must lie within source
            if covers(hc, (x0, y0, x1, y1)):
                cands.append((pri, hc, z, p, label))
        if cands:
            pri, hc, z, p, label = sorted(cands, key=lambda c: c[0])[0]
            hs = resample_height(Image.open(p), z, hc, v["corners"])
            with open(vdir / "height.bin", "wb") as f:
                f.write(struct.pack(f"<{len(hs)}f", *hs))
            height = {"file": "height.bin", "w": HEIGHT_RES, "h": HEIGHT_RES, "source": label}

        # SquadCalc's 3D terrain frame, for the app's 3D ground (landscape.png + basemap, #116)
        frames = [f for n, fc, f in sc3d if any(n[:5] == q[:5] for q in ms) and covers(fc, (x0, y0, x1, y1))]
        frames.sort(key=lambda f: slug(f["dir"]) != ms[0])
        meta = {"id": vid, "mapId": v["mapId"], "mapName": v["mapName"], "minimapTexture": v["minimapTexture"],
                "width": round(x1 - x0, 1), "height": round(y1 - y0, 1), "worldCorners": v["corners"],
                "image": image, "heightmap": height, "squadcalc3d": frames[0] if frames else None,
                "fobExclusion": next((r for n, r in fob_excl.items() if any(n[:5] == q[:5] for q in ms)), 400)}
        (vdir / "meta.json").write_text(json.dumps(meta, indent=1))

        lay_index = []
        for L in v["layers"]:
            slots = parse_objectives(L, (x0, y0))
            edges, lanes = parse_graph(L, slots)
            pzs = protection_zones(L, x0, y0)
            allowed, defaults = layer_units(L, all_units)
            lay = {"units": allowed, "defaultUnits": defaults, "rawName": L["rawName"], "name": L["Name"], "gamemode": L["gamemode"], "version": L.get("layerVersion"),
                   "variant": vid, "team1": team_info(L.get("team1"), (L.get("teamConfigs") or {}).get("team1")),
                   "team2": team_info(L.get("team2"), (L.get("teamConfigs") or {}).get("team2")),
                   "slots": slots, "edges": edges, "lanes": lanes, "protectionZones": pzs, "noDeployZones": no_deploy_zones(L, x0, y0), **round_timer(L),
                   "border": [[round(b["location_x"] / 100 - x0, 1), round(b["location_y"] / 100 - y0, 1)]
                              for b in (L.get("border") or []) if "location_x" in b]}
            camera = map_camera(L, x0, y0)
            if camera:
                lay["camera"] = camera
            (out / "layers" / f"{L['rawName']}.json").write_text(json.dumps(lay))
            lay_index.append({"rawName": L["rawName"], "name": L["Name"], "gamemode": L["gamemode"]})
        lay_index.sort(key=lambda l: l["name"])
        index[v["mapName"]]["mapName"] = v["mapName"]
        index[v["mapName"]]["mapId"] = v["mapId"]
        index[v["mapName"]]["variants"].append({"id": vid, "minimap": v["minimapTexture"], "hasImage": bool(image),
                                              "hasHeightmap": bool(height), "layers": lay_index})
        print(f"{vid:45s} img={'Y' if image else '-'} hm={height['source'] if height else '-':9s} layers={len(lay_index)}")

    idx = [{"mapId": v["mapId"], "mapName": v["mapName"], "variants": sorted(v["variants"], key=lambda x: -len(x["layers"]))}
           for k, v in sorted(index.items(), key=lambda kv: kv[1]["mapName"])]
    (out / "index.json").write_text(json.dumps(idx, indent=1))
    # fill stats missing from wiki rosters (seats, tickets, amphibious) from SquadCalc rosters
    known = {}
    for u in all_units.values():
        for v in u["vehicles"]:
            if v["seats"]:
                known.setdefault(v["rawType"], v)
    for u in all_units.values():
        for v in u["vehicles"]:
            k = known.get(v["rawType"])
            if k and not v["seats"]:
                for f in ("seats", "tickets", "amphibious", "atgm"):
                    v[f] = k[f]
    (out / "units.json").write_text(json.dumps(all_units))
    print(f"units={len(all_units)}")
    print(f"maps={len(idx)} variants={len(variants)}")


if __name__ == "__main__":
    main()
