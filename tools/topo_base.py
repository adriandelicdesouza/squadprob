#!/usr/bin/env python3
"""One redrawn topographic base map per map variant (#174).

Draws a clean, bright picture from the data the app already uses:
  * relief: hillshade and a height colour ramp from the 1 m heightmap (variants/<id>/height.bin)
  * contour lines every CONTOUR_STEP metres, every INDEX_EVERY-th one darker
  * water: blue-dominant pixels of the variant's minimap (the terrain classification's water)
  * woods: tree positions from SquadCalc's 3D trees.bin (trees.json species, primary entries)
  * buildings: triangle footprints from SquadCalc's 3D props.bin (props.json parts)
  * roads: polylines in map metres, when a road source is available (none in the pipeline yet)

Each variant gets a day and a night version. The app shows the same picture in 2D and 3D.
Rendering is deterministic: the same inputs always give the same bytes, and files are named after
their content (topo-<day|night>-<hash>.webp), like the minimap.

Coordinates: metres relative to the variant's top-left corner, x east, y south. Heights are row-major
(row = y, column = x), the same layout as height.bin.

Usage:
  python3 tools/topo_base.py --data-dir <build_data out> [--scenery-root <store>/scenery] [--map NAME]

The generator never writes game assets to git. Outputs live under the homeserver's data directory.
Requires numpy and Pillow (the same as the Windows CI).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

OUT_PX = 1024
CONTOUR_STEP = 10.0  # metres between contour lines
INDEX_EVERY = 5  # every fifth contour is an index contour (drawn darker)
WEBP_QUALITY = 90

PALETTES = {
    "day": {
        "low": (206, 224, 170), "high": (240, 232, 206), "shade_floor": 0.80,
        "water": (142, 198, 238), "tree": (120, 172, 98), "building": (168, 126, 100), "building_edge": (100, 72, 58),
        "road": (255, 250, 236), "road_edge": (168, 146, 104), "contour": (176, 126, 84), "index": (122, 82, 50),
    },
    "night": {
        "low": (84, 112, 92), "high": (134, 138, 120), "shade_floor": 0.86,
        "water": (60, 116, 164), "tree": (96, 146, 106), "building": (186, 180, 170), "building_edge": (220, 214, 204),
        "road": (214, 210, 198), "road_edge": (130, 126, 116), "contour": (160, 200, 178), "index": (214, 240, 224),
    },
}


def _px(xy: np.ndarray, width: float, height: float, size: int) -> np.ndarray:
    """Metres (x east, y south) to picture pixels."""
    out = np.empty((len(xy), 2), dtype=np.float64)
    out[:, 0] = xy[:, 0] / width * size
    out[:, 1] = xy[:, 1] / height * size
    return out


def resample_heights(heights: np.ndarray, size: int) -> np.ndarray:
    """Bilinear resample of a height grid to size x size."""
    im = Image.fromarray(np.ascontiguousarray(heights, dtype=np.float32), mode="F")
    return np.asarray(im.resize((size, size), Image.BILINEAR), dtype=np.float64)


def hillshade(h: np.ndarray, cell: float, azimuth: float = 315.0, altitude: float = 45.0) -> np.ndarray:
    """Standard hillshade, 0..1, lit from the north-west."""
    gy, gx = np.gradient(h, cell)
    slope = np.arctan(np.hypot(gx, gy))
    aspect = np.arctan2(-gx, gy)
    az = np.radians(360.0 - azimuth + 90.0)
    alt = np.radians(altitude)
    shade = np.sin(alt) * np.cos(slope) + np.cos(alt) * np.sin(slope) * np.cos(az - aspect)
    return np.clip(shade, 0.0, 1.0)


def contour_masks(h: np.ndarray, step: float = CONTOUR_STEP, index_every: int = INDEX_EVERY):
    """(contour, index) boolean masks. A pixel is on a contour where its level band differs from a neighbour's."""
    lvl = np.floor(h / step).astype(np.int64)
    edge = np.zeros(h.shape, dtype=bool)
    level = np.zeros(h.shape, dtype=np.int64)
    # right and down neighbours; the higher of the two levels decides index lines
    for a, b in ((lvl[:, :-1], lvl[:, 1:]), ):
        d = a != b
        edge[:, :-1] |= d
        level[:, :-1] = np.where(d, np.maximum(a, b), level[:, :-1])
    for a, b in ((lvl[:-1, :], lvl[1:, :]), ):
        d = a != b
        edge[:-1, :] |= d
        level[:-1, :] = np.where(d, np.maximum(a, b), level[:-1, :])
    index = edge & (level % index_every == 0)
    return edge, index


def _mask_polygons(tris_px: list, size: int) -> np.ndarray:
    canvas = Image.new("L", (size, size), 0)
    draw = ImageDraw.Draw(canvas)
    for t in tris_px:
        draw.polygon([tuple(p) for p in t], fill=255)
    return np.asarray(canvas) > 0


def water_from_minimap(minimap: Image.Image, size: int) -> np.ndarray:
    """Water: blue-dominant pixels of the minimap, at size x size."""
    rgb = np.asarray(minimap.convert("RGB").resize((size, size), Image.NEAREST)).astype(np.int32)
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    return (b > r + 30) & (b > g + 10)


class Features:
    """Map features in metres. Empty lists or None leave that layer out."""

    def __init__(self, width: float, height: float, trees=None, building_tris=None, roads=None, water=None):
        self.width, self.height = float(width), float(height)
        self.trees = np.zeros((0, 2)) if trees is None else np.asarray(trees, dtype=np.float64).reshape(-1, 2)
        self.building_tris = [np.asarray(t, dtype=np.float64).reshape(3, 2) for t in (building_tris or [])]
        self.roads = [np.asarray(r, dtype=np.float64).reshape(-1, 2) for r in (roads or [])]
        self.water = water  # bool mask at any resolution, or None


def render(heights: np.ndarray, feats: Features, night: bool, size: int = OUT_PX) -> Image.Image:
    """One topographic picture. Same inputs, same pixels."""
    pal = PALETTES["night" if night else "day"]
    h = resample_heights(heights, size)
    finite = np.isfinite(h)
    lo = float(h[finite].min()) if finite.any() else 0.0
    hi = float(h[finite].max()) if finite.any() else 1.0
    t = np.clip((h - lo) / max(hi - lo, 1.0), 0.0, 1.0)[..., None]
    low, high = np.array(pal["low"], dtype=np.float64), np.array(pal["high"], dtype=np.float64)
    rgb = low * (1.0 - t) + high * t
    cell = feats.width / size
    shade = pal["shade_floor"] + (1.0 - pal["shade_floor"]) * hillshade(h, cell)
    rgb = rgb * shade[..., None]

    if feats.water is not None:
        water = np.asarray(Image.fromarray((np.asarray(feats.water, dtype=bool) * 255).astype(np.uint8))
                           .resize((size, size), Image.NEAREST)) > 0
        rgb[water] = pal["water"]

    edge, index = contour_masks(h)
    rgb[edge] = np.array(pal["contour"], dtype=np.float64) * 0.6 + rgb[edge] * 0.4
    rgb[index] = pal["index"]

    if len(feats.trees):
        p = np.floor(_px(feats.trees, feats.width, feats.height, size)).astype(np.int64)
        ok = (p[:, 0] >= 0) & (p[:, 0] < size - 1) & (p[:, 1] >= 0) & (p[:, 1] < size - 1)
        p = p[ok]
        for dx, dy in ((0, 0), (1, 0), (0, 1), (1, 1)):
            rgb[p[:, 1] + dy, p[:, 0] + dx] = pal["tree"]

    if feats.building_tris:
        tris = [_px(t, feats.width, feats.height, size) for t in feats.building_tris]
        bmask = _mask_polygons(tris, size)
        rgb[bmask] = pal["building"]
        edges = np.zeros_like(bmask)
        edges[:-1, :] |= bmask[:-1, :] != bmask[1:, :]
        edges[:, :-1] |= bmask[:, :-1] != bmask[:, 1:]
        rgb[edges & bmask] = pal["building_edge"]

    img = Image.fromarray(np.clip(np.rint(rgb), 0, 255).astype(np.uint8), mode="RGB")
    draw = ImageDraw.Draw(img)
    for r in feats.roads:
        pts = [tuple(p) for p in _px(r, feats.width, feats.height, size)]
        if len(pts) >= 2:
            draw.line(pts, fill=pal["road_edge"], width=5, joint="curve")
            draw.line(pts, fill=pal["road"], width=3, joint="curve")
    return img


def webp_bytes(img: Image.Image) -> bytes:
    import io
    buf = io.BytesIO()
    img.save(buf, format="WEBP", quality=WEBP_QUALITY, method=4)
    return buf.getvalue()


def render_variant(heights: np.ndarray, feats: Features, size: int = OUT_PX) -> dict[str, bytes]:
    """Both colour versions, as webp bytes keyed 'day' and 'night'."""
    return {k: webp_bytes(render(heights, feats, night=(k == "night"), size=size)) for k in ("day", "night")}


# ---- SquadCalc 3D files (trees.bin, props.bin): glTF-like accessors into a binary buffer ----

def _num(v: dict, k: str) -> int:
    return int(v.get(k) or 0)


def _f32s(buf: bytes, ref: dict) -> np.ndarray:
    off, ln = _num(ref, "byteOffset"), _num(ref, "byteLength")
    raw = buf[off:off + ln]
    return np.frombuffer(raw[: len(raw) - len(raw) % 4], dtype="<f4").astype(np.float64)


def _indices(buf: bytes, ref: dict) -> np.ndarray:
    off, ln = _num(ref, "byteOffset"), _num(ref, "byteLength")
    raw = buf[off:off + ln]
    if int(ref.get("bytesPerIndex") or 4) == 2:
        return np.frombuffer(raw[: len(raw) - len(raw) % 2], dtype="<u2").astype(np.int64)
    return np.frombuffer(raw[: len(raw) - len(raw) % 4], dtype="<u4").astype(np.int64)


def squadcalc_trees(trees_json: dict, trees_bin: bytes, origin: tuple[float, float]) -> np.ndarray:
    """Tree positions (metres, from the map's top-left corner) from the primary entry of each species."""
    x0, z0 = origin
    out = []
    for s in trees_json.get("species") or []:
        if not str(s.get("label", "")).endswith("_0"):
            continue
        ref = ((s.get("layout") or {}).get("matrices"))
        if not ref:
            continue
        flat = _f32s(trees_bin, ref)
        m = flat[: len(flat) // 10 * 10].reshape(-1, 10)
        if len(m):
            out.append(np.stack([m[:, 0] - x0, m[:, 2] - z0], axis=1))
    return np.concatenate(out) if out else np.zeros((0, 2))


def squadcalc_building_tris(props_json: dict, props_bin: bytes, origin: tuple[float, float]) -> list[np.ndarray]:
    """Building footprints: each mesh triangle projected to the ground (x, z), in metres from the corner."""
    x0, z0 = origin
    tris = []
    for part in props_json.get("parts") or []:
        lay = part.get("layout") or {}
        if not lay.get("positions") or not lay.get("indices"):
            continue
        pos = _f32s(props_bin, lay["positions"]).reshape(-1, 3)
        idx = _indices(props_bin, lay["indices"])
        if len(idx) < 3 or len(pos) == 0 or idx.max() >= len(pos):
            continue
        xz = np.stack([pos[:, 0] - x0, pos[:, 2] - z0], axis=1)
        tri_idx = idx[: len(idx) // 3 * 3].reshape(-1, 3)
        tris.extend(xz[t] for t in tri_idx)
    return tris


def read_squadcalc(folder: Path, origin: tuple[float, float]) -> tuple[np.ndarray, list[np.ndarray]]:
    """(trees, building triangles) from a SquadCalc map folder's 3d/ files, or empty when absent."""
    trees = np.zeros((0, 2))
    tris: list[np.ndarray] = []
    tj, pj = folder / "trees.json", folder / "props.json"
    if tj.is_file() and (folder / "trees.bin").is_file():
        trees = squadcalc_trees(json.loads(tj.read_text()), (folder / "trees.bin").read_bytes(), origin)
    if pj.is_file() and (folder / "props.bin").is_file():
        tris = squadcalc_building_tris(json.loads(pj.read_text()), (folder / "props.bin").read_bytes(), origin)
    return trees, tris


# ---- per-variant output ----

def build_variant(vdir: Path, meta: dict, heights: np.ndarray, *, minimap: Image.Image | None = None,
                  features: Features | None = None, size: int = OUT_PX) -> dict[str, str]:
    """Write the day and night pictures into vdir, record them in meta.json, return their file names."""
    feats = features or Features(meta["width"], meta["height"])
    if minimap is not None and feats.water is None:
        feats.water = water_from_minimap(minimap, size)
    versions = render_variant(heights, feats, size=size)
    names = {}
    for k, data in versions.items():
        name = f"topo-{k}-{hashlib.sha256(data).hexdigest()[:10]}.webp"
        (vdir / name).write_bytes(data)
        names[k] = name
    for old in vdir.glob("topo-*.webp"):
        if old.name not in names.values():
            old.unlink()
    meta_path = vdir / "meta.json"
    if meta_path.is_file():
        m = json.loads(meta_path.read_text())
        m["topo"] = names
        meta_path.write_text(json.dumps(m, indent=1))
    return names


def _slug(s: str) -> str:
    return re.sub(r"[^a-z0-9]+", "", s.lower())


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--data-dir", required=True, help="build_data output (index.json, variants/)")
    ap.add_argument("--scenery-root", help="store scenery folder holding SquadCalc 3d files per map folder")
    ap.add_argument("--map", help="only this map name (default all)")
    ap.add_argument("--size", type=int, default=OUT_PX)
    args = ap.parse_args()
    root = Path(args.data_dir) / "variants"
    for vdir in sorted(p for p in root.iterdir() if p.is_dir()):
        meta = json.loads((vdir / "meta.json").read_text())
        hm = meta.get("heightmap")
        if not hm or (args.map and meta.get("mapName") != args.map):
            continue
        heights = np.frombuffer((vdir / hm["file"]).read_bytes(), dtype="<f4").reshape(hm["h"], hm["w"])
        minimap = None
        if meta.get("image"):
            minimap = Image.open(vdir / meta["image"]["file"])
        feats = Features(meta["width"], meta["height"])
        if args.scenery_root:
            folder = Path(args.scenery_root) / _slug(meta.get("mapName", ""))
            if folder.is_dir():
                origin = (meta["worldCorners"][0], meta["worldCorners"][1])
                feats.trees, feats.building_tris = read_squadcalc(folder, origin)
        names = build_variant(vdir, meta, heights, minimap=minimap, features=feats, size=args.size)
        print(f"{vdir.name}: {names['day']} {names['night']}")


if __name__ == "__main__":
    main()
