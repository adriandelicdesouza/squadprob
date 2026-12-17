// Probability model: terrain-aware spreading kernels around manual marks.
import { DEFAULT_CONFIG, Layer, Mark, ModelConfig, PAINT, PAINT_RES, Session, SlotState, VariantMeta } from "./types";

const MAX_CELLS_SIDE = 300;
const SQRT2 = Math.SQRT2;

export interface Grid {
  w: number;
  h: number;
  cell: number; // metres per cell
  speedF: Float32Array; // 0..1 movement factor per cell
  version: number;
}

export function makeGrid(meta: VariantMeta): Grid {
  const cell = Math.max(8, Math.max(meta.width, meta.height) / MAX_CELLS_SIDE);
  const w = Math.ceil(meta.width / cell);
  const h = Math.ceil(meta.height / cell);
  return { w, h, cell, speedF: new Float32Array(w * h).fill(1), version: 0 };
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
      if (heights && hw) {
        const d = cell;
        const gx = (sampleH(x + d, y) - sampleH(x - d, y)) / (2 * d);
        const gy = (sampleH(x, y + d) - sampleH(x, y - d)) / (2 * d);
        const slope = Math.hypot(gx, gy);
        f *= Math.max(0.05, 1 - slope / cfg.slopeLimit);
      }
      const pu = Math.min(PAINT_RES - 1, Math.floor((x / meta.width) * PAINT_RES));
      const pv = Math.min(PAINT_RES - 1, Math.floor((y / meta.height) * PAINT_RES));
      const p = paint[pv * PAINT_RES + pu];
      if (p === PAINT.water) f *= cfg.waterFactor;
      else if (p === PAINT.slow) f *= cfg.slowFactor;
      else if (p === PAINT.nogo) f = 0;
      if (useBorder && !pointInPoly(x, y, border!)) f = 0;
      g.speedF[j * w + i] = f;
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
export function geodesic(g: Grid, x: number, y: number, maxD: number): Float32Array {
  const key = `${g.version}:${Math.round(x)}:${Math.round(y)}:${Math.round(maxD)}`;
  const hit = distCache.get(key);
  if (hit) return hit;
  const { w, h, cell, speedF } = g;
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
}

export function computeChains(marks: Mark[], cfg: ModelConfig): Map<string, ChainInfo> {
  const movers = marks.filter((m) => m.type === "seen" || m.type === "sound" || m.type === "death").sort((a, b) => a.t - b.t);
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
    if (m.group || prev.has(m.id)) continue;
    let best: Mark | null = null;
    let bestScore = Infinity;
    for (const p of movers) {
      if (p === m || p.group || next.has(p.id)) continue;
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
    info.set(m.id, { vx, vy, superseded: n ? n.t : null });
  }
  return info;
}

// ---------- field evaluation ----------

export interface Field {
  w: number;
  h: number;
  cell: number;
  expected: Float32Array; // expected enemies per cell (intel + prior)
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
  ring?: [number, number],
) {
  if (mass <= 1e-4) return;
  const { grid, cfg } = ctx;
  const { w, h, cell, speedF } = grid;
  const spread = cfg.speed * age;
  const ringC = ring ? (ring[0] + ring[1]) / 2 : 0;
  const s0 = ring ? (ring[1] - ring[0]) / 3 : sigma0;
  const R = Math.sqrt(s0 * s0 + spread * spread);
  const reach = ringC + 3 * s0 + Math.min(cfg.maxSpeed * age, 3 * R + spread);
  const D = geodesic(grid, x, y, reach);
  // heading term
  const sp = Math.hypot(vx, vy);
  const kH = sp > 0.05 ? cfg.headingK * Math.min(1, sp / 1.5) * Math.min(3, (sp * age) / Math.max(R, 1)) : 0;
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
      const d = Math.hypot(t.x - x, t.y - y) / t.w;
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
        if (kH) v *= Math.exp(kH * ((px * ux + py * uy) / pl - 1));
        if (kO) v *= Math.exp(kO * ((px * ox + py * oy) / pl - 1));
      }
      if (v < 1e-5) continue;
      tmpIdx.push(c);
      tmpVal.push(v);
      sum += v;
    }
  }
  if (sum <= 0) return;
  // Normalise against the unblocked kernel area so a source hemmed in by no-go cells
  // (e.g. a main on the map edge) does not pile all its mass into a few cells.
  const area = ring ? (2 * Math.PI * ringC * Math.sqrt(2 * Math.PI) * R) / (cell * cell) : (2 * Math.PI * R * R) / (cell * cell);
  const k = mass / Math.max(sum, 0.35 * area);
  for (let n = 0; n < tmpIdx.length; n++) acc[tmpIdx[n]] += tmpVal[n] * k;
}

export function evaluate(ctx: Context, t: number): Field {
  const { grid, layer, session, cfg } = ctx;
  const { w, h, cell, speedF } = grid;
  const acc = new Float32Array(w * h);
  const marks = session.marks.filter((m) => m.t <= t);
  const chains = computeChains(marks, cfg);
  const targets = attractors(layer, session.slotStates, session.myTeam);
  let markMass = 0;

  for (const m of marks) {
    const age = t - m.t;
    if (m.type === "cleared") continue;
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
    const info = m.type === "seen" ? cfg.infoSeen : m.type === "sound" ? cfg.infoSound : cfg.infoDeath;
    let mass = m.count * Math.exp(-age / info);
    if (ch?.superseded != null && ch.superseded <= t) mass *= 0.25;
    markMass += mass;
    if (m.type === "death") {
      addKernel(ctx, acc, m.x, m.y, age, 0, mass, ch?.vx ?? 0, ch?.vy ?? 0, targets, [cfg.ringMin, cfg.ringMax]);
    } else {
      const sigma = m.type === "seen" ? cfg.sigmaSeen : cfg.sigmaSound;
      addKernel(ctx, acc, m.x, m.y, age, sigma, mass, ch?.vx ?? 0, ch?.vy ?? 0, targets);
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
        bg[c] = v;
        sum += v;
      }
    }
    if (sum > 0) for (let c = 0; c < bg.length; c++) acc[c] += (bg[c] / sum) * remaining;
  }

  // cleared areas drain what was there before they were checked, then refill
  for (const m of marks) {
    if (m.type !== "cleared") continue;
    const age = t - m.t;
    const strength = Math.exp(-age / cfg.clearedRefill);
    if (strength < 0.02) continue;
    const r = m.r ?? 75;
    const i0 = Math.max(0, Math.floor((m.x - r * 1.5) / cell));
    const i1 = Math.min(w - 1, Math.ceil((m.x + r * 1.5) / cell));
    const j0 = Math.max(0, Math.floor((m.y - r * 1.5) / cell));
    const j1 = Math.min(h - 1, Math.ceil((m.y + r * 1.5) / cell));
    for (let j = j0; j <= j1; j++) {
      for (let i = i0; i <= i1; i++) {
        const d = Math.hypot((i + 0.5) * cell - m.x, (j + 0.5) * cell - m.y);
        const edge = d <= r ? 1 : Math.max(0, 1 - (d - r) / (0.5 * r));
        const f = 1 - 0.95 * strength * edge;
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
  return { w, h, cell, expected: acc, intel, prior, markMass, total };
}

export function mergedConfig(s: Session): ModelConfig {
  return { ...DEFAULT_CONFIG, ...(s.config ?? {}) };
}
