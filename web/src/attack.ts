// Attack surfaces: which sides of a position are the likely (or best) way in.
//
// Around a target we look at 16 wedges. For each wedge we score how an attacker would fare coming
// in that way: can they get there (pressure from enemies on that side, or how close our own squads
// are), can they stay hidden (forest/urban along the approach), can they physically get through
// (water, cliffs), and how much of the wedge the defenders' positions cover.
//
// "defend": our FOB, scored against enemy pressure and our own emplacements/squads.
// "attack": an enemy FOB/HAB, scored for us: our access, cover, and their emplacements and presence.
import type { Field, Grid } from "./model";

export interface Wedge {
  angle: number; // radians, 0 = east, clockwise (screen y down)
  score: number; // 0..1 relative to the best wedge of this target
  raw: number;
  conceal: number; // 0..1 share of the approach in forest or urban cover
  pressure: number; // defend: expected enemies on that side; attack: our access 0..1
  coverage: number; // 0..1 how much of the wedge the defenders watch
}

export interface SurfaceInput {
  mode: "defend" | "attack";
  x: number;
  y: number;
  field: Field;
  grid: Grid;
  cover: (x: number, y: number) => number; // 0 field, 1 forest, 2 urban, 3 water
  defenders: { x: number; y: number; r: number }[]; // positions that watch the approaches
  friends?: { x: number; y: number }[]; // attack mode: where our squads (or main) are
}

const N = 16;

export function attackSurfaces(inp: SurfaceInput): Wedge[] {
  const { x, y, field, grid } = inp;
  const { w, h, cell, speedF } = grid;
  const cellAt = (px: number, py: number) => {
    const i = Math.floor(px / cell);
    const j = Math.floor(py / cell);
    return i < 0 || j < 0 || i >= w || j >= h ? -1 : j * w + i;
  };
  // threat counts intel plus the prior above its median (the uniform background isn't pressure)
  const pr = Array.from(field.prior).filter((v) => v > 0).sort((a, b) => a - b);
  const floor = pr.length ? pr[Math.floor(pr.length / 2)] : 0;
  const threat = (c: number) => field.intel[c] + Math.max(0, field.prior[c] - floor);

  const out: Wedge[] = [];
  for (let k = 0; k < N; k++) {
    const a = (2 * Math.PI * k) / N;
    let pass = 0;
    let n = 0;
    let conceal = 0;
    // the approach itself: 80..400 m out, three rays across the wedge
    for (const da of [-0.12, 0, 0.12]) {
      const ux = Math.cos(a + da);
      const uy = Math.sin(a + da);
      for (let d = 80; d <= 400; d += 40) {
        const c = cellAt(x + ux * d, y + uy * d);
        n++;
        if (c < 0 || speedF[c] <= 0) continue;
        pass += Math.min(1, speedF[c]);
        const cv = inp.cover(x + ux * d, y + uy * d);
        if (cv === 1 || cv === 2) conceal++;
      }
    }
    const passable = n ? pass / n : 0;
    const concealF = n ? conceal / n : 0;
    // defender watch over the middle of the approach
    const mx = x + Math.cos(a) * 220;
    const my = y + Math.sin(a) * 220;
    let cov = 0;
    for (const d of inp.defenders) cov += Math.exp(-Math.max(0, Math.hypot(d.x - mx, d.y - my) - d.r) / 120);
    let pressure = 0;
    if (inp.mode === "defend") {
      // enemies that could come from this side: a 300..900 m sector beyond the approach
      for (let j = 0; j < h; j++)
        for (let i = 0; i < w; i++) {
          const px = (i + 0.5) * cell - x;
          const py = (j + 0.5) * cell - y;
          const d = Math.hypot(px, py);
          if (d < 250 || d > 900) continue;
          let da = Math.atan2(py, px) - a;
          da = Math.atan2(Math.sin(da), Math.cos(da));
          if (Math.abs(da) > Math.PI / N) continue;
          pressure += threat(j * w + i);
        }
    } else {
      // our access: how near our nearest squad (or main) is to the start of this approach
      const sx = x + Math.cos(a) * 450;
      const sy = y + Math.sin(a) * 450;
      let best = Infinity;
      for (const f of inp.friends ?? []) best = Math.min(best, Math.hypot(f.x - sx, f.y - sy));
      pressure = best === Infinity ? 0.5 : Math.exp(-best / 900);
      // their own people near the approach count as watching it
      let near = 0;
      for (let d = 120; d <= 360; d += 40) {
        const c = cellAt(x + Math.cos(a) * d, y + Math.sin(a) * d);
        if (c >= 0) near += threat(c);
      }
      cov += near * 2;
    }
    const coverage = Math.min(1, cov);
    const raw = passable * (0.35 + 0.65 * concealF) * (1 - 0.75 * coverage) * (inp.mode === "defend" ? 0.2 + pressure : pressure);
    out.push({ angle: a, score: 0, raw, conceal: concealF, pressure, coverage });
  }
  const mx = Math.max(...out.map((o) => o.raw), 1e-9);
  for (const o of out) o.score = o.raw / mx;
  return out;
}

const COMPASS = ["E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW", "N", "NNE", "NE", "ENE"];
export function wedgeName(a: number) {
  const k = Math.round((((a % (2 * Math.PI)) + 2 * Math.PI) % (2 * Math.PI)) / ((2 * Math.PI) / 16)) % 16;
  return COMPASS[k];
}
