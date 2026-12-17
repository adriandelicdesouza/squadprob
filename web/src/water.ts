// Infer water from the minimap colours, so maps work without hand painting.
// Water on Squad minimaps is the blue-ish colour cluster (blue clearly above red; land is warm or grey).
// Within water, the common tone is swimmable; patches much darker than it are deep water and
// treated as no-go for infantry. Hand paint always wins over this.
import { PAINT, PAINT_RES, VariantMeta } from "./types";

/** Water deeper than this (metres) is treated as no-go for infantry. */
export const DEEP_M = 3;

export async function detectWater(url: string, meta?: VariantMeta, heights?: Float32Array | null): Promise<Uint8Array> {
  const out = new Uint8Array(PAINT_RES * PAINT_RES);
  const img = new Image();
  img.src = url;
  try {
    await img.decode();
  } catch {
    return out;
  }
  const cv = document.createElement("canvas");
  cv.width = cv.height = PAINT_RES;
  const c2 = cv.getContext("2d", { willReadFrequently: true })!;
  c2.drawImage(img, 0, 0, PAINT_RES, PAINT_RES);
  const px = c2.getImageData(0, 0, PAINT_RES, PAINT_RES).data;
  const N = PAINT_RES * PAINT_RES;
  const wet = new Uint8Array(N);
  const lum = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    const r = px[i * 4], g = px[i * 4 + 1], b = px[i * 4 + 2];
    lum[i] = (r + g + b) / 3;
    if (b - r >= 8 && b >= g - 8 && lum[i] < 170) wet[i] = 1;
  }
  const water = majority(wet, 5);
  let n = 0;
  const hist = new Uint32Array(64);
  for (let i = 0; i < N; i++)
    if (water[i]) {
      n++;
      hist[Math.min(63, lum[i] >> 2)]++;
    }
  if (n < N * 0.003) return out; // no meaningful water on this map
  // With a heightmap, depth below the water surface decides: the surface sits at the top of the
  // heights under water pixels. Without one, fall back to "much darker than the usual water tone".
  const hw = meta?.heightmap?.w ?? 0;
  const hh = meta?.heightmap?.h ?? 0;
  if (heights && hw && hh) {
    const hAt = (i: number) => {
      const u = Math.min(hw - 1, Math.floor(((i % PAINT_RES) + 0.5) * (hw / PAINT_RES)));
      const v = Math.min(hh - 1, Math.floor((Math.floor(i / PAINT_RES) + 0.5) * (hh / PAINT_RES)));
      return heights[v * hw + u];
    };
    const hs: number[] = [];
    for (let i = 0; i < N; i++) if (water[i]) hs.push(hAt(i));
    hs.sort((a, b) => a - b);
    const level = hs[Math.floor(0.97 * (hs.length - 1))];
    const deep = new Uint8Array(N);
    for (let i = 0; i < N; i++) {
      if (!water[i]) continue;
      const depth = level - hAt(i);
      if (depth < -1.5) water[i] = 0; // blue-ish but above the waterline: not water
      else if (depth > DEEP_M) deep[i] = 1;
    }
    const deepS = majority(deep, 5);
    for (let i = 0; i < N; i++) out[i] = water[i] ? (deepS[i] ? PAINT.nogo : PAINT.water) : PAINT.none;
    return out;
  }
  let mode = 0;
  for (let k = 1; k < 64; k++) if (hist[k] > hist[mode]) mode = k;
  const deepCut = (mode * 4 + 2) * 0.72;
  const deep = new Uint8Array(N);
  for (let i = 0; i < N; i++) if (water[i] && lum[i] < deepCut) deep[i] = 1;
  const deepS = majority(deep, 5);
  for (let i = 0; i < N; i++) out[i] = deepS[i] && water[i] ? PAINT.nogo : water[i] ? PAINT.water : PAINT.none;
  return out;
}

/** 3×3 majority filter: keeps a pixel set when at least k of its 9 neighbours are set. */
function majority(src: Uint8Array, k: number): Uint8Array {
  const R = PAINT_RES;
  const out = new Uint8Array(src.length);
  for (let y = 0; y < R; y++)
    for (let x = 0; x < R; x++) {
      let s = 0;
      for (let dy = -1; dy <= 1; dy++) {
        const yy = Math.min(R - 1, Math.max(0, y + dy));
        for (let dx = -1; dx <= 1; dx++) s += src[yy * R + Math.min(R - 1, Math.max(0, x + dx))];
      }
      out[y * R + x] = s >= k ? 1 : 0;
    }
  return out;
}

/** Hand paint over auto water: 0 keeps the auto value, "land" clears it. */
export function combinePaint(paint: Uint8Array, auto: Uint8Array | null): Uint8Array {
  if (!auto) return paint.map((v) => (v === PAINT.land ? 0 : v));
  const out = new Uint8Array(paint.length);
  for (let i = 0; i < paint.length; i++) {
    const p = paint[i];
    out[i] = p === PAINT.land ? 0 : p || auto[i];
  }
  return out;
}

/** Ground cover classes for sight lines. */
export const COVER = { field: 0, forest: 1, urban: 2, water: 3 } as const;

/**
 * Classify the minimap into open ground, forest and built-up areas. Forest is dark green; built-up is
 * grey/white and busy (roofs, streets); everything else is open. Rough, but good enough to say how far
 * a squad can see and clear around itself.
 */
export async function detectCover(url: string, water: Uint8Array | null): Promise<Uint8Array> {
  const R = PAINT_RES;
  const out = new Uint8Array(R * R);
  const img = new Image();
  img.src = url;
  try {
    await img.decode();
  } catch {
    return out;
  }
  const cv = document.createElement("canvas");
  cv.width = cv.height = R;
  const c2 = cv.getContext("2d", { willReadFrequently: true })!;
  c2.drawImage(img, 0, 0, R, R);
  const px = c2.getImageData(0, 0, R, R).data;
  const N = R * R;
  const lum = new Float32Array(N);
  for (let i = 0; i < N; i++) lum[i] = (px[i * 4] + px[i * 4 + 1] + px[i * 4 + 2]) / 3;
  const forest = new Uint8Array(N);
  const urban = new Uint8Array(N);
  for (let y = 0; y < R; y++)
    for (let x = 0; x < R; x++) {
      const i = y * R + x;
      const r = px[i * 4], g = px[i * 4 + 1], b = px[i * 4 + 2];
      const sat = Math.max(r, g, b) - Math.min(r, g, b);
      // local texture: spread of brightness in a 3×3 window
      let mn = 255;
      let mx = 0;
      for (let dy = -1; dy <= 1; dy++)
        for (let dx = -1; dx <= 1; dx++) {
          const v = lum[Math.min(R - 1, Math.max(0, y + dy)) * R + Math.min(R - 1, Math.max(0, x + dx))];
          if (v < mn) mn = v;
          if (v > mx) mx = v;
        }
      const tex = mx - mn;
      if (g >= r - 4 && g >= b + 4 && lum[i] < 110 && sat > 12) forest[i] = 1;
      else if (sat < 22 && (tex > 28 || lum[i] > 165)) urban[i] = 1;
    }
  const f2 = smooth(forest, 13);
  const u2 = smooth(urban, 16);
  for (let i = 0; i < N; i++) out[i] = water && water[i] ? COVER.water : u2[i] ? COVER.urban : f2[i] ? COVER.forest : COVER.field;
  return out;
}

function smooth(src: Uint8Array, k: number) {
  const R = PAINT_RES;
  const out = new Uint8Array(src.length);
  for (let y = 0; y < R; y++)
    for (let x = 0; x < R; x++) {
      let s = 0;
      for (let dy = -2; dy <= 2; dy++) {
        const yy = Math.min(R - 1, Math.max(0, y + dy));
        for (let dx = -2; dx <= 2; dx++) s += src[yy * R + Math.min(R - 1, Math.max(0, x + dx))];
      }
      out[y * R + x] = s >= k ? 1 : 0; // at least k of the 25 cells in the 5×5 window
    }
  return out;
}
