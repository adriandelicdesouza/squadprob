// Probability model: terrain-aware spreading kernels around manual marks.
import { DEFAULT_CONFIG, Layer, Mark, ModelConfig, PAINT, PAINT_RES, Session, SlotState, Unit, VariantMeta, VEH_AIR, VEH_SPEED } from "./types";

const MAX_CELLS_SIDE = 300;
const SQRT2 = Math.SQRT2;

export interface Grid {
  w: number;
  h: number;
  cell: number; // metres per cell
  speedF: Float32Array; // 0..1 movement factor per cell (infantry)
  speedV: Float32Array; // ground vehicles (no water)
  speedA: Float32Array; // amphibious vehicles
  speedAir: Float32Array; // aircraft: anywhere on the map
  water: Uint8Array; // 1 where the cell is water (FOBs can't go there)
  version: number;
}

export function makeGrid(meta: VariantMeta): Grid {
  const cell = Math.max(8, Math.max(meta.width, meta.height) / MAX_CELLS_SIDE);
  const w = Math.ceil(meta.width / cell);
  const h = Math.ceil(meta.height / cell);
  const n = w * h;
  return { w, h, cell, speedF: new Float32Array(n).fill(1), speedV: new Float32Array(n).fill(1), speedA: new Float32Array(n).fill(1), speedAir: new Float32Array(n).fill(1), water: new Uint8Array(n), version: 0 };
}

function pointInPoly(x: number, y: number, poly: [number, number][]) {
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const [xi, yi] = poly[i];
    const [xj, yj] = poly[j];
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

/** Recompute the movement factor from heights, paint and the playable border. */
export function updateTerrain(
  g: Grid,
  meta: VariantMeta,
  heights: Float32Array | null,
  paint: Uint8Array,
  border: [number, number][] | undefined,
  cfg: ModelConfig,
) {
  const { w, h, cell } = g;
  const hw = meta.heightmap?.w ?? 0;
  const hh = meta.heightmap?.h ?? 0;
  const sampleH = (x: number, y: number) => {
    const u = Math.min(hw - 1, Math.max(0, Math.round((x / meta.width) * hw)));
    const v = Math.min(hh - 1, Math.max(0, Math.round((y / meta.height) * hh)));
    return heights![v * hw + u];
  };
  const useBorder = border && border.length >= 3;
  for (let j = 0; j < h; j++) {
    for (let i = 0; i < w; i++) {
      const x = (i + 0.5) * cell;
      const y = (j + 0.5) * cell;
      let f = 1;
      let fv = 1;
      if (heights && hw) {
        const d = cell;
        const gx = (sampleH(x + d, y) - sampleH(x - d, y)) / (2 * d);
        const gy = (sampleH(x, y + d) - sampleH(x, y - d)) / (2 * d);
        const slope = Math.hypot(gx, gy) || 0;
        f *= Math.max(0.05, 1 - slope / cfg.slopeLimit);
        fv *= slope >= cfg.vehSlopeLimit ? 0 : Math.max(0.05, 1 - slope / cfg.vehSlopeLimit);
      }
      const pu = Math.min(PAINT_RES - 1, Math.floor((x / meta.width) * PAINT_RES));
      const pv = Math.min(PAINT_RES - 1, Math.floor((y / meta.height) * PAINT_RES));
      const p = paint[pv * PAINT_RES + pu];
      let fa = fv;
      g.water[j * w + i] = p === PAINT.water || p === PAINT.nogo ? 1 : 0;
      if (p === PAINT.water) {
        f *= cfg.waterFactor;
        fv = 0;
        fa = 0.6;
      } else if (p === PAINT.slow) {
        f *= cfg.slowFactor;
        fv *= cfg.vehSlowFactor;
        fa *= cfg.vehSlowFactor;
      } else if (p === PAINT.nogo) f = fv = fa = 0;
      const inside = !useBorder || pointInPoly(x, y, border!);
      if (!inside) f = fv = fa = 0;
      const c = j * w + i;
      g.speedF[c] = f;
      g.speedV[c] = fv;
      g.speedA[c] = fa;
      g.speedAir[c] = inside ? 1 : 0;
    }
  }
  g.version++;
}

// ---------- geodesic distance (Dijkstra on 8-neighbour grid) ----------

class Heap {
  idx: Int32Array;
  key: Float32Array;
  n = 0;
  constructor(cap: number) {
    this.idx = new Int32Array(cap);
    this.key = new Float32Array(cap);
  }
  push(i: number, k: number) {
    let c = this.n++;
    if (c >= this.idx.length) {
      const ni = new Int32Array(this.idx.length * 2);
      ni.set(this.idx);
      const nk = new Float32Array(this.key.length * 2);
      nk.set(this.key);
      this.idx = ni;
      this.key = nk;
    }
    while (c > 0) {
      const p = (c - 1) >> 1;
      if (this.key[p] <= k) break;
      this.idx[c] = this.idx[p];
      this.key[c] = this.key[p];
      c = p;
    }
    this.idx[c] = i;
    this.key[c] = k;
  }
  pop(): number {
    const top = this.idx[0];
    const li = this.idx[--this.n];
    const lk = this.key[this.n];
    let c = 0;
    for (;;) {
      let m = 2 * c + 1;
      if (m >= this.n) break;
      if (m + 1 < this.n && this.key[m + 1] < this.key[m]) m++;
      if (this.key[m] >= lk) break;
      this.idx[c] = this.idx[m];
      this.key[c] = this.key[m];
      c = m;
    }
    this.idx[c] = li;
    this.key[c] = lk;
    return top;
  }
  topKey() {
    return this.key[0];
  }
}

const distCache = new Map<string, Float32Array>();

/** Effective (flat-ground equivalent) travel distance in metres from (x,y), capped at maxD. */
export type Mobility = "inf" | "veh" | "amph" | "air";

export function geodesic(g: Grid, x: number, y: number, maxD: number, mode: Mobility = "inf"): Float32Array {
  const key = `${mode}:${g.version}:${Math.round(x)}:${Math.round(y)}:${Math.round(maxD)}`;
  const hit = distCache.get(key);
  if (hit) return hit;
  const { w, h, cell } = g;
  const speedF = mode === "veh" ? g.speedV : mode === "amph" ? g.speedA : mode === "air" ? g.speedAir : g.speedF;
  const D = new Float32Array(w * h).fill(Infinity);
  const i0 = Math.min(w - 1, Math.max(0, Math.floor(x / cell)));
  const j0 = Math.min(h - 1, Math.max(0, Math.floor(y / cell)));
  const s = j0 * w + i0;
  D[s] = 0;
  const heap = new Heap(4096);
  heap.push(s, 0);
  const dx = [1, -1, 0, 0, 1, 1, -1, -1];
  const dy = [0, 0, 1, -1, 1, -1, 1, -1];
  const dl = [1, 1, 1, 1, SQRT2, SQRT2, SQRT2, SQRT2];
  const done = new Uint8Array(w * h);
  while (heap.n) {
    const k = heap.topKey();
    const c = heap.pop();
    if (done[c]) continue;
    done[c] = 1;
    if (k > maxD) break;
    const ci = c % w;
    const cj = (c - ci) / w;
    const fc = Math.max(speedF[c], 0.02); // allow leaving a blocked start cell
    for (let n = 0; n < 8; n++) {
      const ni = ci + dx[n];
      const nj = cj + dy[n];
      if (ni < 0 || nj < 0 || ni >= w || nj >= h) continue;
      const nc = nj * w + ni;
      const fn = speedF[nc];
      if (fn <= 0) continue;
      if (done[nc]) continue;
      // fround keeps comparisons consistent with the Float32 storage (avoids re-push storms)
      const nd = Math.fround(k + (dl[n] * cell * (1 / fc + 1 / fn)) / 2);
      if (nd < D[nc]) {
        D[nc] = nd;
        heap.push(nc, nd);
      }
    }
  }
  if (distCache.size > 150) distCache.clear();
  distCache.set(key, D);
  return D;
}

// ---------- chains (dynamic heading) ----------

export interface ChainInfo {
  vx: number; // m/s
  vy: number;
  superseded: number | null; // match time when a later mark in the chain appears
  prevId?: string; // the earlier mark this one continues
  carry?: number; // share of this mark left once superseded (the rest is the later mark)
  manual?: boolean; // heading set by hand
}

export function computeChains(marks: Mark[], cfg: ModelConfig): Map<string, ChainInfo> {
  const movers = marks.filter((m) => m.type === "seen" || m.type === "sound" || m.type === "death" || m.type === "vehicle").sort((a, b) => a.t - b.t);
  const info = new Map<string, ChainInfo>();
  const next = new Map<string, Mark>(); // mark id -> successor
  const prev = new Map<string, Mark>();
  // manual groups first
  const groups = new Map<string, Mark[]>();
  for (const m of movers) if (m.group) (groups.get(m.group) ?? groups.set(m.group, []).get(m.group)!).push(m);
  for (const list of groups.values()) {
    for (let i = 1; i < list.length; i++) {
      next.set(list[i - 1].id, list[i]);
      prev.set(list[i].id, list[i - 1]);
    }
  }
  // auto-chain the rest: link to the best unclaimed predecessor
  for (const m of movers) {
    if (m.group || m.solo || prev.has(m.id)) continue;
    let best: Mark | null = null;
    let bestScore = Infinity;
    for (const p of movers) {
      if (p === m || p.group || p.solo || next.has(p.id)) continue;
      if ((p.type === "vehicle") !== (m.type === "vehicle")) continue;
      const dt = m.t - p.t;
      if (dt <= 0 || dt > cfg.chainTime) continue;
      const d = Math.hypot(m.x - p.x, m.y - p.y);
      if (d > 60 + cfg.chainSpeed * dt) continue;
      const score = d / (60 + cfg.chainSpeed * dt) + dt / cfg.chainTime;
      if (score < bestScore) {
        bestScore = score;
        best = p;
      }
    }
    if (best) {
      next.set(best.id, m);
      prev.set(m.id, best);
    }
  }
  for (const m of movers) {
    const p = prev.get(m.id);
    let vx = 0;
    let vy = 0;
    if (p && m.t > p.t) {
      vx = (m.x - p.x) / (m.t - p.t);
      vy = (m.y - p.y) / (m.t - p.t);
      const sp = Math.hypot(vx, vy);
      if (sp > cfg.maxSpeed) {
        vx *= cfg.maxSpeed / sp;
        vy *= cfg.maxSpeed / sp;
      }
    }
    const n = next.get(m.id);
    // marks you linked into one group are a known track: follow it as firmly as a set heading
    let manual = !!(m.group && p && m.t > p.t && Math.hypot(vx, vy) > 0.05);
    if (m.heading != null) {
      const sp = m.speed ?? cfg.movingSpeed;
      vx = Math.cos(m.heading) * sp;
      vy = Math.sin(m.heading) * sp;
      manual = true;
    }
    // when the later mark saw fewer than this one, the rest are still unaccounted for around here
    const carry = n ? (m.type === "vehicle" ? 0.25 : Math.max(0.35, Math.min(1, 1 - n.count / Math.max(1, m.count)) )) : undefined;
    info.set(m.id, { vx, vy, superseded: n ? n.t : null, manual, carry, prevId: p?.id });
  }
  return info;
}

// ---------- field evaluation ----------

/** Enemies of a mark still alive at time t, after the kills you flagged on it. */
export function aliveCount(m: Mark, t: number): number {
  let n = m.count;
  for (const k of m.kills ?? []) if (k.t <= t) n -= k.n;
  return Math.max(0, n);
}

/** 0..1: how engaged a contact is with our squads (near an active friendly squad = fighting us). */
function engagement(marks: Mark[], x: number, y: number, t: number): number {
  let e = 0;
  for (const f of marks) {
    if (f.type !== "friendly" || (f.kind && f.kind !== "squad") || f.t > t || (f.end != null && f.end <= t)) continue;
    e = Math.max(e, Math.exp(-Math.hypot(f.x - x, f.y - y) / 150));
  }
  return e;
}

/** Map-editor knowledge reduced to what the priors need: enemy bases and zones they favour or avoid. */
export interface PriorIntel {
  bases: { x: number; y: number; w: number }[]; // past HABs/FOBs/rallies of the enemy team
  zones: { x: number; y: number; r: number; s: number }[]; // s > 0 favoured, s < 0 avoided
}

/** 1 inside the zone, falling smoothly to 0 just past its edge. */
function zoneEdge(d: number, r: number) {
  const q = d / Math.max(1, r);
  return q >= 1.4 ? 0 : Math.exp(-(q ** 6));
}

export function zoneFactor(z: PriorIntel["zones"], x: number, y: number) {
  let f = 1;
  for (const k of z) {
    const e = zoneEdge(Math.hypot(k.x - x, k.y - y), k.r);
    if (e > 0) f *= k.s >= 0 ? 1 + k.s * e : Math.max(0, 1 + k.s * e);
  }
  return f;
}

export interface Field {
  w: number;
  h: number;
  cell: number;
  expected: Float32Array; // expected enemies per cell (intel + prior)
  vehicles: Float32Array; // expected enemy vehicles per cell
  intel: Float32Array; // part that comes from marks and spawns
  prior: Float32Array; // enemy main + unknown remainder
  markMass: number;
  total: number;
}

export interface Context {
  grid: Grid;
  layer: Layer;
  session: Session;
  cfg: ModelConfig;
  vehicles?: Map<string, import("./types").Vehicle>; // rawType -> roster entry of the enemy unit
  targets?: { x: number; y: number; w: number }[]; // enemy objectives from lane inference
  history?: import("./lanes").History;
  mapIntel?: PriorIntel; // map-editor entries for the enemy side, already weighted
  fob?: Float32Array; // FOB likelihood 0..1 per cell
  route?: { pts: [number, number][]; w: number }[]; // likely cap routes (polylines through the flags), weight = P(lane)
  corridor?: Float32Array; // filled by evaluate: 1 on the route, (1 - routeK) far from it
  vis?: (x: number, y: number) => number; // sight/clearing radius at a spot (m), from ground cover
}

let corridorCache: { key: string; f: Float32Array } | null = null;
/** Multiplier per cell: infantry mostly moves along the cap route between flags. */
export function routeCorridor(g: Grid, route: { pts: [number, number][]; w: number }[], k: number, sigma: number): Float32Array | undefined {
  if (!route.length || k <= 0) return undefined;
  const key = `${g.w}x${g.h}:${k}:${sigma}:${JSON.stringify(route)}`;
  if (corridorCache?.key === key) return corridorCache.f;
  const { w, h, cell } = g;
  const f = new Float32Array(w * h);
  const wmax = Math.max(...route.map((r) => r.w)) || 1;
  const segs: [number, number, number, number, number][] = [];
  for (const r of route) for (let i = 1; i < r.pts.length; i++) segs.push([r.pts[i - 1][0], r.pts[i - 1][1], r.pts[i][0], r.pts[i][1], r.w / wmax]);
  const inv = 1 / (2 * sigma * sigma);
  for (let j = 0; j < h; j++)
    for (let i = 0; i < w; i++) {
      const x = (i + 0.5) * cell;
      const y = (j + 0.5) * cell;
      let best = 0;
      for (const [ax, ay, bx, by, sw] of segs) {
        const dx = bx - ax;
        const dy = by - ay;
        const L2 = dx * dx + dy * dy || 1;
        const u = Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / L2));
        const ex = ax + u * dx - x;
        const ey = ay + u * dy - y;
        const v = sw * Math.exp(-(ex * ex + ey * ey) * inv);
        if (v > best) best = v;
      }
      f[j * w + i] = 1 - k + k * best;
    }
  corridorCache = { key, f };
  return f;
}

/** Where enemy FOBs/HABs probably are: 150–400 m behind the objectives they attack or defend, plus past HABs. */
export function fobField(
  grid: Grid,
  layer: Layer,
  session: Session,
  targets: { x: number; y: number; w: number }[],
  habs: [number, number][],
  hw: number,
  exclusion = 400,
  t = Infinity,
  cfg: { fobBuildRadius: number } = { fobBuildRadius: 150 },
  intel?: PriorIntel,
): Float32Array {
  const { w, h, cell, speedF } = grid;
  const out = new Float32Array(w * h);
  const main = layer.slots.find((s) => s.team === enemyTeam(session));
  for (const tg of targets) {
    let dx = 0;
    let dy = 0;
    if (main) {
      const d = Math.hypot(main.x - tg.x, main.y - tg.y) || 1;
      dx = (main.x - tg.x) / d;
      dy = (main.y - tg.y) / d;
    }
    const R = 450;
    const i0 = Math.max(0, Math.floor((tg.x - R) / cell));
    const i1 = Math.min(w - 1, Math.ceil((tg.x + R) / cell));
    const j0 = Math.max(0, Math.floor((tg.y - R) / cell));
    const j1 = Math.min(h - 1, Math.ceil((tg.y + R) / cell));
    for (let j = j0; j <= j1; j++)
      for (let i = i0; i <= i1; i++) {
        const px = (i + 0.5) * cell - tg.x;
        const py = (j + 0.5) * cell - tg.y;
        const d = Math.hypot(px, py);
        if (d > R) continue;
        const side = main && d > 1 ? 0.55 + 0.45 * ((px * dx + py * dy) / d) : 1;
        out[j * w + i] += tg.w * Math.exp(-((d - 260) ** 2) / (2 * 110 * 110)) * side;
      }
  }
  if (habs.length && hw > 0) {
    const k = (hw * Math.max(...targets.map((t) => t.w), 0.5)) / Math.sqrt(habs.length);
    for (const [x, y] of habs) {
      const R = 200;
      for (let j = Math.max(0, Math.floor((y - R) / cell)); j <= Math.min(h - 1, Math.ceil((y + R) / cell)); j++)
        for (let i = Math.max(0, Math.floor((x - R) / cell)); i <= Math.min(w - 1, Math.ceil((x + R) / cell)); i++) {
          const d = Math.hypot((i + 0.5) * cell - x, (j + 0.5) * cell - y);
          out[j * w + i] += k * Math.exp(-(d * d) / (2 * 70 * 70));
        }
    }
  }
  // map editor: past HABs/FOBs you entered for this layer count in full, not diluted like match history
  if (intel?.bases.length) {
    const k = Math.max(...targets.map((t) => t.w), 0.5);
    for (const b of intel.bases) {
      const R = 220;
      for (let j = Math.max(0, Math.floor((b.y - R) / cell)); j <= Math.min(h - 1, Math.ceil((b.y + R) / cell)); j++)
        for (let i = Math.max(0, Math.floor((b.x - R) / cell)); i <= Math.min(w - 1, Math.ceil((b.x + R) / cell)); i++) {
          const d = Math.hypot((i + 0.5) * cell - b.x, (j + 0.5) * cell - b.y);
          out[j * w + i] += k * b.w * Math.exp(-(d * d) / (2 * 70 * 70));
        }
    }
  }
  // zones they avoid get no FOBs; favoured zones don't add any by themselves
  if (intel?.zones.some((z) => z.s < 0)) {
    const avoid = intel.zones.filter((z) => z.s < 0);
    for (let j = 0; j < h; j++)
      for (let i = 0; i < w; i++) {
        const c = j * w + i;
        if (out[c] > 0) out[c] *= zoneFactor(avoid, (i + 0.5) * cell, (j + 0.5) * cell);
      }
  }
  // Emplacements and HABs must sit within the build radius of their FOB radio, so each cluster of
  // them (one FOB) narrows the radio to where those build circles overlap. A radio you've marked
  // near a cluster settles it.
  const br = Math.max(50, cfg.fobBuildRadius);
  const cur = session.marks.filter((m) => m.t <= t && (m.end == null || m.end > t));
  const radios = cur.filter((m) => m.type === "radio");
  const anchors = cur.filter((m) => (m.type === "emplacement" || m.type === "hab") && !radios.some((r) => Math.hypot(r.x - m.x, r.y - m.y) <= br * 1.1));
  const clusters: Mark[][] = [];
  for (const a of anchors) {
    const near = clusters.filter((cl) => cl.some((b) => Math.hypot(a.x - b.x, a.y - b.y) <= 2 * br));
    const merged = near.flat().concat(a);
    for (const cl of near) clusters.splice(clusters.indexOf(cl), 1);
    clusters.push(merged);
  }
  if (clusters.length) {
    let pm = 0;
    for (let c = 0; c < out.length; c++) pm = Math.max(pm, out[c]);
    const floor = 0.15 * (pm || 1);
    const narrowed = new Float32Array(w * h);
    for (const cl of clusters) {
      const cx = cl.reduce((a, m) => a + m.x, 0) / cl.length;
      const cy = cl.reduce((a, m) => a + m.y, 0) / cl.length;
      const R = br + 60;
      for (let j = Math.max(0, Math.floor((cy - R * 2) / cell)); j <= Math.min(h - 1, Math.ceil((cy + R * 2) / cell)); j++)
        for (let i = Math.max(0, Math.floor((cx - R * 2) / cell)); i <= Math.min(w - 1, Math.ceil((cx + R * 2) / cell)); i++) {
          const x = (i + 0.5) * cell;
          const y = (j + 0.5) * cell;
          let v = 1;
          for (const m of cl) {
            const d = Math.hypot(x - m.x, y - m.y);
            if (d > br) v *= Math.exp(-(((d - br) / 20) ** 2));
            if (v < 1e-3) break;
          }
          if (v < 1e-3) continue;
          const c = j * w + i;
          narrowed[c] = Math.max(narrowed[c], v * (out[c] + floor));
        }
    }
    // a known FOB outweighs the generic guess elsewhere
    let nm = 0;
    for (let c = 0; c < narrowed.length; c++) nm = Math.max(nm, narrowed[c]);
    if (nm > 0) for (let c = 0; c < out.length; c++) out[c] = 0.25 * out[c] + (narrowed[c] / nm) * (pm || 1);
  }

  // exclusions: no FOBs in water or no-go terrain, inside either main's protection zone, or too
  // close to a FOB already known this match. Around a marked radio: nothing else within the
  // FOB-to-FOB radius. Around a HAB (its radio is within the build radius of it): no other radio
  // between the build radius and the exclusion radius minus the build radius.
  const zones = layer.protectionZones ?? [];
  let mx = 0;
  for (let j = 0; j < h; j++)
    for (let i = 0; i < w; i++) {
      const c = j * w + i;
      if (!out[c]) continue;
      if (speedF[c] <= 0 || grid.water[c]) {
        out[c] = 0;
        continue;
      }
      const x = (i + 0.5) * cell;
      const y = (j + 0.5) * cell;
      if (zones.some((z) => Math.hypot(x - z.x, y - z.y) < z.r + 25)) {
        out[c] = 0;
        continue;
      }
      let ex = false;
      for (const m of radios) {
        const d = Math.hypot(x - m.x, y - m.y);
        if (d > 30 && d < exclusion) ex = true;
      }
      if (!ex)
        for (const m of cur) {
          if (m.type !== "hab") continue;
          const d = Math.hypot(x - m.x, y - m.y);
          if (d > br && d < exclusion - br) ex = true;
        }
      if (ex) {
        out[c] = 0;
        continue;
      }
      mx = Math.max(mx, out[c]);
    }
  if (mx > 0) for (let c = 0; c < out.length; c++) out[c] /= mx;
  return out;
}

export function vehicleMobility(vclass: string | undefined, amphibious: boolean): Mobility {
  if (vclass && VEH_AIR.has(vclass)) return "air";
  if (vclass === "BOAT") return "amph";
  return amphibious ? "amph" : "veh";
}

function enemyTeam(s: Session): 1 | 2 {
  return s.myTeam === 1 ? 2 : 1;
}

/** Points the enemy is likely heading for. */
export function attractors(layer: Layer, states: Record<string, SlotState>, myTeam: 1 | 2): { x: number; y: number; w: number }[] {
  const out: { x: number; y: number; w: number }[] = [];
  for (const s of layer.slots) {
    if (s.team) continue;
    const st = states[s.id] ?? "neutral";
    if (st === "active") out.push({ x: s.x, y: s.y, w: 1 });
  }
  if (out.length) return out;
  // fallback: frontier = non-main slots adjacent to enemy-held / enemy main, or every flag weakly
  const enemyMain = layer.slots.find((s) => s.team && s.team !== myTeam);
  const held = new Set(layer.slots.filter((s) => states[s.id] === "enemy").map((s) => s.id));
  if (enemyMain) held.add(enemyMain.id);
  const front = new Set<string>();
  for (const [a, b] of layer.edges) {
    if (held.has(a) && !held.has(b)) front.add(b);
    if (held.has(b) && !held.has(a)) front.add(a);
  }
  for (const s of layer.slots) {
    if (s.team) continue;
    if (front.has(s.id)) out.push({ x: s.x, y: s.y, w: 0.6 });
  }
  if (!out.length) for (const s of layer.slots) if (!s.team) out.push({ x: s.x, y: s.y, w: 0.3 });
  return out;
}

/**
 * Add a kernel for a source at (x,y) observed `age` seconds ago into `acc`, with total mass `mass`.
 * ring: [rMin, rMax] makes a ring-shaped initial uncertainty instead of a gaussian.
 */
interface KernelOpts {
  ring?: [number, number];
  manual?: boolean; // heading given by hand: move the blob forward along it
  mode?: Mobility;
  spreadSpeed?: number; // m/s, default cfg.speed
  maxSpeed?: number; // m/s, default cfg.maxSpeed
}

function addKernel(
  ctx: Context,
  acc: Float32Array,
  x: number,
  y: number,
  age: number,
  sigma0: number,
  mass: number,
  vx: number,
  vy: number,
  targets: { x: number; y: number; w: number }[],
  opts: KernelOpts = {},
) {
  if (mass <= 1e-4) return;
  const { grid, cfg } = ctx;
  const { w, h, cell } = grid;
  const mode = opts.mode ?? "inf";
  const speedF = mode === "veh" ? grid.speedV : mode === "amph" ? grid.speedA : mode === "air" ? grid.speedAir : grid.speedF;
  const sp = Math.hypot(vx, vy);
  const manual = !!opts.manual && sp > 0.05;
  const vmax = opts.maxSpeed ?? cfg.maxSpeed;
  // a group moving on a known heading spreads less around its expected track
  // spread grows with time but saturates: after ~10 min a squad has settled somewhere, it hasn't kept wandering outward
  const spread = ((opts.spreadSpeed ?? cfg.speed) * age * (manual ? 0.55 : 1)) / (1 + age / Math.max(60, cfg.spreadSat));
  const ring = opts.ring ?? (manual ? ([0, 0] as [number, number]) : undefined);
  let travel = manual ? Math.min(sp * age, vmax * age) : 0;
  if (travel > 0) {
    // walk the heading until the travel budget is spent or terrain blocks it: a group heading
    // into deep water stops at the shore instead of appearing on the far side
    const ux0 = vx / sp;
    const uy0 = vy / sp;
    let used = 0;
    let dist = 0;
    const step = cell * 0.5;
    while (used < travel) {
      const nx = x + ux0 * (dist + step);
      const ny = y + uy0 * (dist + step);
      const ci = Math.floor(nx / cell);
      const cj = Math.floor(ny / cell);
      if (ci < 0 || cj < 0 || ci >= w || cj >= h) break;
      const f = speedF[cj * w + ci];
      if (f <= 0) break;
      used += step / f;
      dist += step;
    }
    travel = Math.min(travel, used);
  }
  const ringC = opts.ring ? (opts.ring[0] + opts.ring[1]) / 2 : travel;
  const s0 = opts.ring ? (opts.ring[1] - opts.ring[0]) / 3 : sigma0;
  const R = Math.sqrt(s0 * s0 + spread * spread);
  const reach = ringC + 3 * s0 + Math.min(vmax * age, 3 * R + spread);
  const D = geodesic(grid, x, y, reach, mode);
  // heading term
  // a known heading fades over a few minutes: groups end up wherever the fight or objective is
  const fade = Math.max(0.35, Math.exp(-age / 240));
  const kH = sp > 0.05 ? fade * (manual ? 2.5 * cfg.headingK * Math.min(1, travel / Math.max(R, 1) + 0.3) : cfg.headingK * Math.min(1, sp / 1.5) * Math.min(3, (sp * age) / Math.max(R, 1))) : 0;
  const ux = sp > 0.05 ? vx / sp : 0;
  const uy = sp > 0.05 ? vy / sp : 0;
  // objective drift toward nearest target
  let ox = 0;
  let oy = 0;
  let kO = 0;
  if (targets.length && cfg.objectiveK > 0) {
    let bd = Infinity;
    let bt = targets[0];
    for (const t of targets) {
      let d = Math.hypot(t.x - x, t.y - y) / t.w;
      // a moving group heads for objectives or contacts ahead of it, not behind it
      if (sp > 0.05) {
        const dd = Math.hypot(t.x - x, t.y - y) || 1;
        d *= 1.6 - 0.6 * (((t.x - x) * vx + (t.y - y) * vy) / (dd * sp));
      }
      if (d < bd) {
        bd = d;
        bt = t;
      }
    }
    const d = Math.hypot(bt.x - x, bt.y - y);
    if (d > 30) {
      ox = (bt.x - x) / d;
      oy = (bt.y - y) / d;
      kO = cfg.objectiveK * bt.w * Math.min(1, spread / d);
    }
  }
  const i0 = Math.max(0, Math.floor((x - reach) / cell));
  const i1 = Math.min(w - 1, Math.ceil((x + reach) / cell));
  const j0 = Math.max(0, Math.floor((y - reach) / cell));
  const j1 = Math.min(h - 1, Math.ceil((y + reach) / cell));
  const inv2R2 = 1 / (2 * R * R);
  const corr = mode === "inf" ? ctx.corridor : undefined;
  const tmpIdx: number[] = [];
  const tmpVal: number[] = [];
  let sum = 0;
  for (let j = j0; j <= j1; j++) {
    for (let i = i0; i <= i1; i++) {
      const c = j * w + i;
      const d = D[c];
      if (!(d <= reach) || speedF[c] <= 0) continue;
      const e = ring ? d - ringC : d;
      let v = Math.exp(-e * e * inv2R2);
      if (kH || kO) {
        const px = (i + 0.5) * cell - x;
        const py = (j + 0.5) * cell - y;
        const pl = Math.hypot(px, py) || 1;
        // direction terms use the path length, so cells only reachable by a long detour
        // (around a lake or channel) don't count as "straight ahead"
        const dl = Math.max(pl, d);
        if (kH) v *= Math.exp(kH * ((px * ux + py * uy) / dl - 1));
        if (kO) v *= Math.exp(kO * ((px * ox + py * oy) / dl - 1));
      }
      // keep to the cap route unless you've told it where this group is going
      if (corr && !manual) v *= corr[c];
      if (v < 1e-5) continue;
      tmpIdx.push(c);
      tmpVal.push(v);
      sum += v;
    }
  }
  if (sum <= 0) return;
  // Normalise against the unblocked kernel area so a source hemmed in by no-go cells
  // (e.g. a main on the map edge) does not pile all its mass into a few cells.
  const area = Math.max((2 * Math.PI * R * R) / (cell * cell), ring ? (2 * Math.PI * ringC * Math.sqrt(2 * Math.PI) * R) / (cell * cell) : 0);
  const k = mass / Math.max(sum, 0.35 * area);
  for (let n = 0; n < tmpIdx.length; n++) acc[tmpIdx[n]] += tmpVal[n] * k;
}

export function evaluate(ctx: Context, t: number): Field {
  const { grid, layer, session, cfg } = ctx;
  const { w, h, cell, speedF } = grid;
  ctx.corridor = ctx.route ? routeCorridor(grid, ctx.route, Math.min(1, Math.max(0, cfg.routeK)), Math.max(30, cfg.routeSigma)) : undefined;
  const acc = new Float32Array(w * h);
  const vacc = new Float32Array(w * h);
  const marks = session.marks.filter((m) => m.t <= t);
  const chains = computeChains(marks, cfg);
  // friendly positions are contacts: nearby enemies get pulled toward the fight
  // (a position stays a contact while it's held, then fades once you've left it)
  const contacts = marks
    .filter((m) => m.type === "friendly")
    .map((m) => {
      const base = m.kind && m.kind !== "squad" ? 0.5 : 0.7 * Math.min(1, (m.count + 1) / 5);
      const fade = m.end != null && m.end <= t ? Math.exp(-(t - m.end) / 120) : 1;
      // a blown position pulls enemies in hard; a hidden one pulls more the longer it sits still
      const e = exposure(m, t, cfg.staleTau);
      return { x: m.x, y: m.y, w: base * fade * (0.3 + 0.9 * e) };
    })
    .filter((c) => c.w > 0.05);
  const targets = [...(ctx.targets ?? attractors(layer, session.slotStates, session.myTeam)), ...contacts];
  let markMass = 0;

  for (const m of marks) {
    const age = t - m.t;
    if (m.type === "cleared" || m.type === "emplacement" || m.type === "radio" || m.type === "friendly") continue;
    if (m.type === "rally" || m.type === "hab") {
      const weight = m.type === "hab" ? cfg.habWeight : cfg.rallyWeight;
      const tEnd = m.end != null && m.end <= t ? m.end : t;
      const step = 30;
      const n = Math.max(1, Math.ceil(cfg.spawnHorizon / step));
      for (let s = 0; s < n; s++) {
        const emitT = tEnd - s * step;
        if (emitT < m.t) break;
        const a = t - emitT;
        const decay = m.end != null && m.end <= t ? Math.exp(-(t - m.end) / cfg.infoSeen) : 1;
        const mass = (weight / n) * decay;
        addKernel(ctx, acc, m.x, m.y, a, 15, mass, 0, 0, targets);
        markMass += mass;
      }
      continue;
    }
    const ch = chains.get(m.id);
    if (m.type === "vehicle") {
      const ros = m.veh ? ctx.vehicles?.get(m.veh) : undefined;
      const vclass = m.vclass ?? ros?.vehType;
      const vsp = VEH_SPEED[vclass ?? ""] ?? 10;
      const mode = vehicleMobility(vclass, !!ros?.amphibious);
      const alive = m.end == null || m.end > t;
      if (alive) {
        let vm = m.count * Math.exp(-age / cfg.vehInfo);
        if (ch?.superseded != null && ch.superseded <= t) vm *= ch.carry ?? 0.25;
        addKernel(ctx, vacc, m.x, m.y, age, 30, vm, ch?.vx ?? 0, ch?.vy ?? 0, targets, {
          manual: ch?.manual, mode, spreadSpeed: vsp * 0.45, maxSpeed: vsp * 1.6,
        });
      } else if (ros && ros.respawn > 0) {
        // destroyed: it comes back from the enemy main after its respawn time
        const back = m.end! + ros.respawn * 60;
        const main = layer.slots.find((sl) => sl.team === enemyTeam(session));
        if (main && t >= back) addKernel(ctx, vacc, main.x, main.y, t - back, 60, m.count, 0, 0, targets, { mode, spreadSpeed: vsp * 0.45, maxSpeed: vsp * 1.6 });
      }
      if (m.dismounts) {
        // infantry that got out here (or is riding it): treat like a sighting of that many
        const im = m.dismounts * (cfg.infoFloor + (1 - cfg.infoFloor) * Math.exp(-age / cfg.infoSeen));
        markMass += im;
        addKernel(ctx, acc, m.x, m.y, age, cfg.sigmaSeen * 2, im, 0, 0, targets);
      }
      continue;
    }
    const info = m.type === "seen" ? cfg.infoSeen : m.type === "sound" ? cfg.infoSound : cfg.infoDeath;
    // Detail fades, but the enemies don't vanish: part of the contact stays as diffuse presence.
    // A contact our squads are on top of resolves faster (they die, fall back or get pinned), so
    // both its fade time and what stays behind shrink with how close our squads are.
    const eng = engagement(marks, m.x, m.y, t);
    const fl = Math.min(1, Math.max(0, cfg.infoFloor)) * (1 - eng);
    let mass = aliveCount(m, t) * (fl + (1 - fl) * Math.exp(-age / (info * (1 - 0.6 * eng))));
    // a later mark auto-linked as the same group takes over only the share it accounts for
    if (ch?.superseded != null && ch.superseded <= t) mass *= ch.carry ?? 0.5;
    markMass += mass;
    if (m.type === "death") {
      addKernel(ctx, acc, m.x, m.y, age, 0, mass, ch?.vx ?? 0, ch?.vy ?? 0, targets, { ring: [cfg.ringMin, cfg.ringMax], manual: ch?.manual });
    } else {
      const sigma = m.type === "seen" ? cfg.sigmaSeen : cfg.sigmaSound;
      addKernel(ctx, acc, m.x, m.y, age, sigma, mass, ch?.vx ?? 0, ch?.vy ?? 0, targets, {
        manual: ch?.manual,
        spreadSpeed: m.speed === 0 ? cfg.speed * 0.3 : undefined, // holding position
      });
    }
  }

  const intel = acc.slice();
  // enemy main keeps emitting
  const main = layer.slots.find((s) => s.team === enemyTeam(session));
  if (main && cfg.mainWeight > 0) {
    const step = 30;
    const n = Math.max(1, Math.ceil(cfg.spawnHorizon / step));
    // players spawning at main are only interesting once they leave it: start at 60 s of travel
    for (let s = 0; s < n; s++) {
      const a = 60 + s * step;
      if (a > t + 60) break;
      addKernel(ctx, acc, main.x, main.y, a, 40, cfg.mainWeight / n, 0, 0, targets);
    }
    markMass += cfg.mainWeight;
  }

  // background: remaining enemies, biased toward objectives
  const remaining = Math.max(0, cfg.enemyCount - markMass);
  if (remaining > 0) {
    const bg = new Float32Array(w * h);
    const mi = ctx.mapIntel;
    let sum = 0;
    for (let j = 0; j < h; j++) {
      for (let i = 0; i < w; i++) {
        const c = j * w + i;
        if (speedF[c] <= 0) continue;
        const x = (i + 0.5) * cell;
        const y = (j + 0.5) * cell;
        let v = 0.15;
        for (const tg of targets) {
          const d = Math.hypot(tg.x - x, tg.y - y);
          v += tg.w * Math.exp(-(d * d) / (2 * 250 * 250));
        }
        if (ctx.fob) v += 0.3 * ctx.fob[c];
        if (mi) {
          // troops gather around bases they've used on this layer before
          for (const b of mi.bases) {
            const d2 = (b.x - x) ** 2 + (b.y - y) ** 2;
            if (d2 < 600 * 600) v += 0.5 * b.w * Math.exp(-d2 / (2 * 180 * 180));
          }
          if (mi.zones.length) v *= zoneFactor(mi.zones, x, y);
        }
        if (ctx.corridor) v *= ctx.corridor[c];
        bg[c] = v;
        sum += v;
      }
    }
    // past matches: where enemies were seen around this point of the match
    const hist = ctx.history;
    const hw = Math.min(1, Math.max(0, cfg.historyWeight));
    let hsum = 0;
    let hg: Float32Array | null = null;
    if (hist && hist.sightings.length && hw > 0) {
      hg = new Float32Array(w * h);
      const R = 180;
      for (const [x, y, ht, n] of hist.sightings) {
        const tw = n * Math.exp(-Math.abs(ht - t) / 600);
        if (tw < 0.02) continue;
        for (let j = Math.max(0, Math.floor((y - R) / cell)); j <= Math.min(h - 1, Math.ceil((y + R) / cell)); j++)
          for (let i = Math.max(0, Math.floor((x - R) / cell)); i <= Math.min(w - 1, Math.ceil((x + R) / cell)); i++) {
            const c = j * w + i;
            if (speedF[c] <= 0) continue;
            const d = Math.hypot((i + 0.5) * cell - x, (j + 0.5) * cell - y);
            const v = tw * Math.exp(-(d * d) / (2 * 70 * 70));
            hg[c] += v;
            hsum += v;
          }
      }
    }
    // blend: history gets more say the more matches back it up
    const hb = hg && hsum > 0 ? hw * Math.min(1, (hist!.matches || 1) / 5) : 0;
    if (sum > 0) for (let c = 0; c < bg.length; c++) acc[c] += ((1 - hb) * (bg[c] / sum) + (hb && hg ? hb * (hg[c] / hsum) : 0)) * remaining;
  }

  // cleared areas drain what was there before they were checked, then refill
  for (const m of marks) {
    if (m.type !== "cleared" && m.type !== "friendly") continue;
    if (m.type === "friendly" && m.kind && m.kind !== "squad") continue; // an unmanned FOB/emplacement sees nothing
    const age = t - m.t;
    // a squad standing somewhere knows there's nobody within its sight radius: hard zero while it's
    // there, refilling after it leaves
    const friendly = m.type === "friendly";
    const strength = friendly ? (m.end != null && m.end <= t ? Math.exp(-(t - m.end) / 90) : 1) : 0.95 * Math.exp(-age / cfg.clearedRefill);
    if (strength < 0.02) continue;
    const r = friendly ? (ctx.vis?.(m.x, m.y) ?? 100) : m.r ?? 75;
    const i0 = Math.max(0, Math.floor((m.x - r * 1.5) / cell));
    const i1 = Math.min(w - 1, Math.ceil((m.x + r * 1.5) / cell));
    const j0 = Math.max(0, Math.floor((m.y - r * 1.5) / cell));
    const j1 = Math.min(h - 1, Math.ceil((m.y + r * 1.5) / cell));
    for (let j = j0; j <= j1; j++) {
      for (let i = i0; i <= i1; i++) {
        const d = Math.hypot((i + 0.5) * cell - m.x, (j + 0.5) * cell - m.y);
        const edge = d <= r ? 1 : Math.max(0, 1 - (d - r) / (0.5 * r));
        const f = 1 - strength * edge;
        acc[j * w + i] *= f;
        intel[j * w + i] *= f;
      }
    }
  }

  const prior = new Float32Array(w * h);
  let total = 0;
  for (let c = 0; c < acc.length; c++) {
    total += acc[c];
    prior[c] = Math.max(0, acc[c] - intel[c]);
  }
  return { w, h, cell, expected: acc, vehicles: vacc, intel, prior, markMass, total };
}

export function mergedConfig(s: Session): ModelConfig {
  return { ...DEFAULT_CONFIG, ...(s.config ?? {}) };
}

/** Expected enemies in the ring r0..r1 around a spot: how much is closing in on a position. */
/** 0..1, how likely the enemy knows where this friendly position is: 1 when blown, growing with staleness otherwise. */
export function exposure(m: Mark, t: number, staleTau: number): number {
  if (m.cover === "blown") return 1;
  const age = Math.max(0, t - (m.since ?? m.t));
  return 1 - Math.exp(-age / Math.max(1, staleTau));
}

const priorFloor = new WeakMap<Field, number>();

export function threatAround(f: Field, x: number, y: number, r0: number, r1: number): number {
  // Threat = intel plus the part of the prior above its median, so the
  // uniform background of unknown enemies doesn't count as an approaching force.
  const { w, h, cell, intel, prior } = f;
  let floor = priorFloor.get(f);
  if (floor === undefined) {
    const s = Array.from(prior).filter((v) => v > 0).sort((a, b) => a - b);
    floor = s.length ? s[Math.floor(s.length / 2)] : 0;
    priorFloor.set(f, floor);
  }
  let sum = 0;
  for (let j = Math.max(0, Math.floor((y - r1) / cell)); j <= Math.min(h - 1, Math.ceil((y + r1) / cell)); j++)
    for (let i = Math.max(0, Math.floor((x - r1) / cell)); i <= Math.min(w - 1, Math.ceil((x + r1) / cell)); i++) {
      const d = Math.hypot((i + 0.5) * cell - x, (j + 0.5) * cell - y);
      if (d >= r0 && d <= r1) sum += intel[j * w + i] + Math.max(0, prior[j * w + i] - floor);
    }
  return sum;
}
