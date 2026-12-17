import L from "leaflet";
import "leaflet/dist/leaflet.css";
import "./style.css";
import { Context, evaluate, Field, geodesic, Grid, makeGrid, mergedConfig, updateTerrain, computeChains, threatAround, exposure } from "./model";
import type { Unit, Vehicle } from "./types";
import { combinePaint, COVER, detectCover, detectWater } from "./water";
import { closeRadial, openRadial, radialJustClosed, radialOpen, RItem, RLevel } from "./radial";
import { EMPTY_HISTORY, History, inferLanes, LaneInfo, laneSignature, midFrom, pointKey } from "./lanes";
import { aliveCount, fobField, PriorIntel } from "./model";
import { attackSurfaces, Wedge, wedgeName } from "./attack";
import type { IntelItem, IntelType, MapIntel } from "./types";
import { VEH_SPEED } from "./types";
import {
  DEFAULT_CONFIG, IndexEntry, Layer, Mark, MarkType, ModelConfig, PAINT, PAINT_RES, Session, Slot, SlotState, VariantMeta,
} from "./types";
import * as store from "./storage";

// ---------------- state ----------------
type Tool = "select" | MarkType | "paint";
let index: IndexEntry[] = [];
let session: Session | null = null;
let layer: Layer | null = null;
let meta: VariantMeta | null = null;
let heights: Float32Array | null = null;
let paint: Uint8Array = new Uint8Array(PAINT_RES * PAINT_RES);
let grid: Grid | null = null;
let field: Field | null = null;
let tool: Tool = "select";
let live = true;
let playing = false;
let displayMode: "relative" | "count" = "relative";
let showGrid = true;
let showTerrain = false;
let selected: string | null = null;
let paintBrush: number = PAINT.water;
let autoWater: Uint8Array | null = null;
let cover: Uint8Array | null = null; // ground cover per paint cell (field / forest / urban / water)
let showCover = false;
let safety = new Map<string, number | null>(); // friendly mark id -> seconds it stays safe (null = beyond horizon)
/** How far a squad sees and clears around a spot, from the ground cover there. */
function coverAt(x: number, y: number): number {
  if (!cover || !meta) return COVER.field;
  const u = Math.min(PAINT_RES - 1, Math.max(0, Math.floor((x / meta.width) * PAINT_RES)));
  const v = Math.min(PAINT_RES - 1, Math.max(0, Math.floor((y / meta.height) * PAINT_RES)));
  return cover[v * PAINT_RES + u];
}
function visAt(x: number, y: number): number {
  const c = cfg();
  if (!cover || !meta) return c.visField;
  const k = coverAt(x, y);
  return k === COVER.forest ? c.visForest : k === COVER.urban ? c.visUrban : c.visField;
}
let paintRadius = 40;
let units: Record<string, Unit> = {};
let showVehicles = true;
let showHeat = true;
let suppressClick = 0;
let linkFrom: string | null = null; // mark waiting to be linked to the next mark you click // time of the last mark drag, so its trailing click doesn't open the menu
/** Mark types that sit still: no heading, no stacking. */
const STATIC_TYPES = new Set<string>(["cleared", "rally", "hab", "emplacement", "radio"]);
const NO_HEADING = new Set<string>([...STATIC_TYPES, "friendly"]);
let pendingVeh: string | null = null; // rawType preselected from the roster
let laneInfo: LaneInfo | null = null;
let history: History = EMPTY_HISTORY;
let fob: Float32Array | null = null;
let showFob = false;
let showSurf = localStorage.getItem("squadprob:showSurf") !== "0";
const surfaces = new Map<string, Wedge[]>(); // FOB/radio/HAB mark id -> approach wedges
let intel: MapIntel = { items: [] }; // map-editor entries for the open layer
let editor = false;
let showIntel = localStorage.getItem("squadprob:showIntel") !== "0";
let applyIntel = localStorage.getItem("squadprob:applyIntel") !== "0";
let intelSel: string | null = null;
let flagsDirty = true;

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const slider = $<HTMLInputElement>("slider");

// ---------------- map ----------------
const map = L.map("map", { crs: L.CRS.Simple, minZoom: -4, maxZoom: 4, zoomSnap: 0.25, zoomDelta: 0.5, attributionControl: false, zoomControl: false, doubleClickZoom: false });
L.control.zoom({ position: "topleft" }).addTo(map);
const ll = (x: number, y: number) => L.latLng(-y, x);
const xy = (p: L.LatLng) => ({ x: p.lng, y: -p.lat });
let baseLayer: L.ImageOverlay | null = null;
const heatCanvas = document.createElement("canvas");
let heatLayer: L.ImageOverlay | null = null;
const paintCanvas = document.createElement("canvas");
paintCanvas.width = paintCanvas.height = PAINT_RES;
let paintLayer: L.ImageOverlay | null = null;
const vehCanvas = document.createElement("canvas");
let vehLayer: L.ImageOverlay | null = null;
const arrowLayer = L.layerGroup();
const gridLayer = L.layerGroup();
const flagLayer = L.layerGroup().addTo(map);
const markLayer = L.layerGroup().addTo(map);
const chainLayer = L.layerGroup().addTo(map);

// ---------------- helpers ----------------
const fmt = (s: number) => {
  const neg = s < 0;
  s = Math.abs(Math.round(s));
  return `${neg ? "-" : ""}${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
};
const parseClock = (v: string): number | null => {
  const m = v.trim().match(/^(\d{1,3})(?::(\d{1,2}))?$/);
  if (!m) return null;
  return m[2] != null ? +m[1] * 60 + +m[2] : +m[1] * 60;
};
const uid = () => Math.random().toString(36).slice(2, 10) + Date.now().toString(36).slice(-4);
function toast(msg: string) {
  const d = document.createElement("div");
  d.className = "toast";
  d.textContent = msg;
  document.body.appendChild(d);
  setTimeout(() => d.remove(), 2200);
}
function matchNow(): number {
  if (!session) return 0;
  return session.startWall != null ? (Date.now() - session.startWall) / 1000 + session.offset : session.offset;
}
function enemyTeamNo(): 1 | 2 {
  return session?.myTeam === 1 ? 2 : 1;
}
function enemyUnit(): Unit | null {
  if (!session || !layer) return null;
  const et = String(enemyTeamNo());
  const id = session.enemyUnit ?? layer.defaultUnits?.[et];
  return (id && units[id]) || null;
}
function enemyVehicles(): Map<string, Vehicle> {
  const m = new Map<string, Vehicle>();
  for (const v of enemyUnit()?.vehicles ?? []) if (!m.has(v.rawType)) m.set(v.rawType, v);
  // fall back to any known vehicle so marks of other types still get stats
  return m;
}
function vehLookup(raw?: string): Vehicle | undefined {
  if (!raw) return undefined;
  const e = enemyVehicles().get(raw);
  if (e) return e;
  for (const u of Object.values(units)) for (const v of u.vehicles) if (v.rawType === raw) return v;
  return undefined;
}
function cfg(): ModelConfig {
  return session ? mergedConfig(session) : DEFAULT_CONFIG;
}
function gridRef(x: number, y: number): string {
  if (x < 0 || y < 0) return "";
  const col = Math.floor(x / 300);
  const row = Math.floor(y / 300) + 1;
  const letters = col < 26 ? String.fromCharCode(65 + col) : "A" + String.fromCharCode(65 + col - 26);
  const kx = Math.floor((x % 300) / 100);
  const ky = Math.floor((y % 300) / 100);
  const kp = 7 - 3 * ky + kx;
  const sx = Math.floor((x % 100) / 33.34);
  const sy = Math.floor((y % 100) / 33.34);
  return `${letters}${row}-${kp}-${7 - 3 * sy + sx}`;
}
function save() {
  if (!session) return;
  updateSummary();
  $("saveState").textContent = "saving…";
  store.saveSessionSoon(session, (ok) => ($("saveState").textContent = ok ? "saved" : "offline (kept locally)"));
}

// ---------------- loading ----------------
async function getJSON<T>(url: string): Promise<T> {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`${url}: ${r.status}`);
  return r.json();
}

async function openSession(s: Session) {
  session = s;
  layer = await getJSON<Layer>(`data/layers/${encodeURIComponent(s.layer)}.json`);
  meta = await getJSON<VariantMeta>(`data/variants/${layer.variant}/meta.json`);
  heights = null;
  if (meta.heightmap) {
    const buf = await (await fetch(`data/variants/${layer.variant}/${meta.heightmap.file}`)).arrayBuffer();
    heights = new Float32Array(buf);
  }
  paint = await store.loadPaint(layer.variant);
  autoWater = meta.image ? await detectWater(`data/variants/${meta.id}/${meta.image.file}`, meta, heights) : null;
  cover = meta.image ? await detectCover(`data/variants/${meta.id}/${meta.image.file}`, autoWater) : null;
  safety = new Map();
  intel = await store.loadIntel(s.layer);
  intelSel = null;
  grid = makeGrid(meta);
  updateTerrain(grid, meta, heights, combinePaint(paint, autoWater), layer.border, cfg());
  setupMapLayers();
  $("sessionName").textContent = s.name;
  const unitLabel = (id?: string) => (id && units[id] ? `${units[id].faction} ${units[id].type ?? ""}`.trim() : undefined);
  const myF = s.myTeam === 1 ? layer.team1 : layer.team2;
  const enF = s.myTeam === 1 ? layer.team2 : layer.team1;
  $("layerName").textContent = `${layer.name} · you: ${unitLabel(s.myUnit) ?? myF.short ?? "T" + s.myTeam} vs ${unitLabel(s.enemyUnit) ?? enF.short ?? "enemy"}${meta.heightmap ? "" : " · no heightmap"}`;
  live = true;
  selected = null;
  updateStartBtn();
  history = EMPTY_HISTORY;
  laneInfo = null;
  flagsDirty = true;
  loadHistory();
  refreshAll();
  localStorage.setItem("squadprob:lastId", s.id);
}

async function loadHistory() {
  if (!session) return;
  const enemy = session.myTeam === 1 ? 2 : 1;
  try {
    history = await getJSON<History>(`api/history?layer=${encodeURIComponent(session.layer)}&enemy=${enemy}&exclude=${encodeURIComponent(session.id)}`);
  } catch {
    history = EMPTY_HISTORY;
  }
  flagsDirty = true;
  refresh();
}

function setupMapLayers() {
  if (!meta || !grid) return;
  const b = L.latLngBounds(ll(0, meta.height), ll(meta.width, 0));
  baseLayer?.remove();
  heatLayer?.remove();
  paintLayer?.remove();
  if (meta.image) {
    baseLayer = L.imageOverlay(`data/variants/${meta.id}/${meta.image.file}`, b).addTo(map);
  } else {
    baseLayer = null;
    toast("No minimap image for this map: showing grid only");
  }
  heatCanvas.width = grid.w;
  heatCanvas.height = grid.h;
  heatLayer = L.imageOverlay(heatCanvas.toDataURL(), b, { opacity: 0.85, interactive: false }).addTo(map);
  paintLayer = L.imageOverlay(paintCanvas.toDataURL(), b, { opacity: 0.55, interactive: false }).addTo(map);
  vehLayer?.remove();
  vehCanvas.width = grid.w;
  vehCanvas.height = grid.h;
  vehLayer = L.imageOverlay(vehCanvas.toDataURL(), b, { opacity: 0.9, interactive: false }).addTo(map);
  arrowLayer.addTo(map);
  drawPaint();
  drawGrid();
  map.setMaxBounds(b.pad(0.25));
  map.fitBounds(b);
}

// ---------------- rendering ----------------
let renderQueued = false;
let lastCtx: Context | null = null;
function refresh() {
  if (renderQueued) return;
  renderQueued = true;
  requestAnimationFrame(() => {
    renderQueued = false;
    computeAndDraw();
  });
}
function refreshAll() {
  updateSliderRange();
  drawMarks();
  drawIntel();
  drawTicks();
  refresh();
}

function currentT(): number {
  return live ? Math.max(0, matchNow()) : +slider.value;
}

function computeAndDraw() {
  if (!session || !layer || !grid || !meta) return;
  const vm = enemyVehicles();
  for (const m of session.marks) if (m.veh && !vm.has(m.veh)) { const v = vehLookup(m.veh); if (v) vm.set(m.veh, v); }
  laneInfo = inferLanes(layer, session, history);
  if (flagsDirty && $("panel").querySelector("#laneList")) queueMicrotask(lanePanel);
  const targets = laneInfo.attractors.map((a) => ({ x: a.x, y: a.y, w: a.role === "attack" ? a.w : 0.6 * a.w }));
  const mapIntel = priorIntel();
  fob = fobField(grid, layer, session, targets, history.habs, cfg().historyWeight, meta?.fobExclusion ?? 400, currentT(), cfg(), mapIntel);
  if (flagsDirty) drawFlags();
  const ctx: Context = { grid, layer, session, cfg: cfg(), vehicles: vm, targets, history, fob, route: likelyRoutes(), vis: visAt, mapIntel };
  lastCtx = ctx;
  const t0 = performance.now();
  field = evaluate(ctx, currentT());
  const dt = performance.now() - t0;
  computeSurfaces();
  drawHeat();
  drawMarks();
  $("tLabel").textContent = fmt(currentT());
  $("tLabel").title = `model ${dt.toFixed(0)} ms`;
  scheduleSafety();
}

function colormap(v: number): [number, number, number, number] {
  // v in 0..1
  const stops: [number, number, number, number][] = [
    [255, 230, 0, 0],
    [255, 212, 0, 110],
    [255, 122, 0, 170],
    [255, 30, 30, 210],
    [255, 0, 160, 235],
  ];
  const f = Math.min(0.9999, Math.max(0, v)) * (stops.length - 1);
  const i = Math.floor(f);
  const r = f - i;
  const a = stops[i];
  const b = stops[i + 1];
  return [a[0] + (b[0] - a[0]) * r, a[1] + (b[1] - a[1]) * r, a[2] + (b[2] - a[2]) * r, a[3] + (b[3] - a[3]) * r];
}

function drawHeat() {
  if (!field || !grid || !heatLayer) return;
  const { w, h, expected, cell } = field;
  const c2 = heatCanvas.getContext("2d")!;
  const img = c2.createImageData(w, h);
  if (showCover && cover && meta) {
    const cols: Record<number, [number, number, number, number]> = { 1: [30, 140, 60, 150], 2: [170, 120, 230, 150], 3: [40, 110, 230, 120] };
    for (let j = 0; j < h; j++)
      for (let i = 0; i < w; i++) {
        const u = Math.min(PAINT_RES - 1, Math.floor((((i + 0.5) * cell) / meta.width) * PAINT_RES));
        const v = Math.min(PAINT_RES - 1, Math.floor((((j + 0.5) * cell) / meta.height) * PAINT_RES));
        const col = cols[cover[v * PAINT_RES + u]];
        if (col) img.data.set(col, (j * w + i) * 4);
      }
  } else if (showTerrain) {
    for (let c = 0; c < w * h; c++) {
      const f = grid.speedF[c];
      img.data[c * 4] = f <= 0 ? 0 : 255;
      img.data[c * 4 + 1] = Math.round(255 * f);
      img.data[c * 4 + 2] = f <= 0 ? 255 : 0;
      img.data[c * 4 + 3] = f >= 0.99 ? 0 : Math.round(200 * (1 - f) + 40);
    }
  } else if (showHeat) {
    const smooth = (src: Float32Array) => {
      const sm = new Float32Array(w * h);
      for (let j = 0; j < h; j++)
        for (let i = 0; i < w; i++) {
          let s = 0;
          let n = 0;
          for (let dj = -1; dj <= 1; dj++)
            for (let di = -1; di <= 1; di++) {
              const ii = i + di;
              const jj = j + dj;
              if (ii < 0 || jj < 0 || ii >= w || jj >= h) continue;
              const wgt = di === 0 && dj === 0 ? 4 : di === 0 || dj === 0 ? 2 : 1;
              s += src[jj * w + ii] * wgt;
              n += wgt;
            }
          sm[j * w + i] = s / n;
        }
      return sm;
    };
    const pct = (a: Float32Array, q: number) => {
      const vals = Array.from(a).filter((v) => v > 1e-7).sort((x, y) => x - y);
      return vals.length ? vals[Math.min(vals.length - 1, Math.floor(vals.length * q))] : 0;
    };
    let vals: Float32Array;
    if (displayMode === "relative") {
      // intel (marks, spawns) drives the colour scale; the prior (main + unknown enemies) is shown faintly
      const si = smooth(field.intel);
      const sp = smooth(field.prior);
      const mi = pct(si, 0.997);
      const mp = pct(sp, 0.997);
      // the prior has a floor everywhere (unknown enemies could be anywhere): only show what rises
      // above the typical (median) level, so an empty match doesn't paint the whole map
      const base = pct(sp, 0.5);
      const span = mp - base;
      vals = new Float32Array(w * h);
      for (let c = 0; c < w * h; c++)
        vals[c] = Math.max(mi > 0 ? Math.min(1, si[c] / mi) : 0, span > 0 ? 0.32 * Math.min(1, Math.max(0, sp[c] - base) / span) : 0);
    } else {
      // enemies per hectare: 0..3 maps to full colour scale
      const sm = smooth(expected);
      const scale = 10000 / (cell * cell) / 3;
      vals = sm.map((v) => v * scale);
    }
    for (let c = 0; c < w * h; c++) {
      // relative view: a strong compression so a fresh, tight contact doesn't wash out older, spread-out ones
      const v = Math.pow(Math.min(1, vals[c]), displayMode === "relative" ? 0.65 : 0.5);
      if (v < 0.12) continue;
      const [r, g, b, a] = colormap(v);
      img.data[c * 4] = r;
      img.data[c * 4 + 1] = g;
      img.data[c * 4 + 2] = b;
      img.data[c * 4 + 3] = a;
    }
  }
  c2.putImageData(img, 0, 0);
  heatLayer.setUrl(heatCanvas.toDataURL());
  drawVehHeat();
  $("legend").innerHTML = showCover
    ? `<span class="muted">cover: <b style="color:#3cbf6a">forest</b> ${cfg().visForest} m · <b style="color:#b98af0">urban</b> ${cfg().visUrban} m · open ${cfg().visField} m sight</span>`
    : showTerrain
    ? `<span class="muted">terrain: red = slow, blue = no-go</span>`
    : displayMode === "relative"
      ? `<span class="muted">cold</span><span class="bar"></span><span class="muted">hot (relative)</span>`
      : `<span class="muted">0</span><span class="bar"></span><span class="muted">3+/ha · ${field.total.toFixed(0)} total</span>`;
}

function drawVehHeat() {
  if (!field || !vehLayer) return;
  const { w, h, vehicles } = field;
  const c2 = vehCanvas.getContext("2d")!;
  const img = c2.createImageData(w, h);
  if (showFob && fob && !showTerrain) {
    for (let c = 0; c < w * h; c++) {
      const v = fob[c];
      if (v < 0.15) continue;
      img.data[c * 4] = 60;
      img.data[c * 4 + 1] = 230;
      img.data[c * 4 + 2] = 110;
      img.data[c * 4 + 3] = Math.round(50 + 150 * v);
    }
  }
  if (showVehicles && !showTerrain) {
    let mx = 0;
    for (let c = 0; c < vehicles.length; c++) mx = Math.max(mx, vehicles[c]);
    if (mx > 0) {
      for (let c = 0; c < w * h; c++) {
        const v = Math.pow(vehicles[c] / mx, 0.6);
        if (v < 0.12 || (showFob && img.data[c * 4 + 3] > 0 && v < 0.4)) continue;
        // cyan → blue → white for vehicles, drawn as an outline-ish wash over the infantry heat
        img.data[c * 4] = Math.round(40 + 200 * v * v);
        img.data[c * 4 + 1] = Math.round(180 + 60 * v);
        img.data[c * 4 + 2] = 255;
        img.data[c * 4 + 3] = Math.round(60 + 140 * v);
      }
    }
  }
  c2.putImageData(img, 0, 0);
  vehLayer.setUrl(vehCanvas.toDataURL());
}

function drawPaint() {
  const c2 = paintCanvas.getContext("2d")!;
  const img = c2.createImageData(PAINT_RES, PAINT_RES);
  const col: Record<number, [number, number, number, number]> = {
    1: [40, 120, 255, 170],
    2: [0, 0, 0, 220],
    3: [60, 160, 60, 150],
  };
  const autoCol: Record<number, [number, number, number, number]> = { 1: [40, 120, 255, 110], 2: [0, 0, 0, 170] };
  const showAuto = tool === "paint";
  for (let i = 0; i < paint.length; i++) {
    let c: [number, number, number, number] | undefined = col[paint[i]];
    if (paint[i] === PAINT.land) c = showAuto ? [190, 150, 90, 90] : undefined;
    if (!c && showAuto && autoWater) c = autoCol[autoWater[i]];
    if (!c) continue;
    img.data.set(c, i * 4);
  }
  c2.putImageData(img, 0, 0);
  paintLayer?.setUrl(paintCanvas.toDataURL());
}

function drawGrid() {
  gridLayer.clearLayers();
  if (!meta || !showGrid) {
    gridLayer.remove();
    return;
  }
  const style = { color: "#ffffff", weight: 1, opacity: 0.22, interactive: false };
  for (let x = 0; x <= meta.width; x += 300) gridLayer.addLayer(L.polyline([ll(x, 0), ll(x, meta.height)], style));
  for (let y = 0; y <= meta.height; y += 300) gridLayer.addLayer(L.polyline([ll(0, y), ll(meta.width, y)], style));
  for (let x = 0; x < meta.width; x += 300)
    for (let y = 0; y < meta.height; y += 300)
      gridLayer.addLayer(
        L.marker(ll(x + 4, y + 4), {
          interactive: false,
          icon: L.divIcon({ className: "gridlabel", html: gridRef(x + 1, y + 1).split("-")[0], iconSize: [30, 12], iconAnchor: [0, 0] }),
        }),
      );
  gridLayer.addTo(map);
}

function drawFlags() {
  flagsDirty = false;
  flagLayer.clearLayers();
  if (!layer || !session) return;
  const states = session.slotStates;
  const pos = new Map(layer.slots.map((s) => [s.id, s]));
  const li = laneInfo;
  // lanes: thicker and brighter the more likely they are
  if (li) {
    for (const l of li.lanes) {
      if (l.p < 0.01) continue;
      const pts: L.LatLng[] = [];
      for (const id of l.slots) {
        const s = pos.get(id)!;
        // use the most likely point of each cluster
        let best = s.points[0] ?? { x: s.x, y: s.y, name: "" };
        let bp = -1;
        for (const p of s.points) {
          const v = li.pointP.get(`${id}|${pointKey(p)}`) ?? 0;
          if (v > bp) {
            bp = v;
            best = p;
          }
        }
        pts.push(ll(best.x, best.y));
      }
      flagLayer.addLayer(L.polyline(pts, { color: "#ffd84d", weight: 1 + 5 * l.p, opacity: 0.15 + 0.6 * l.p, interactive: false }));
    }
  } else {
    for (const [a, b] of layer.edges) {
      const A = pos.get(a);
      const B = pos.get(b);
      if (A && B) flagLayer.addLayer(L.polyline([ll(A.x, A.y), ll(B.x, B.y)], { color: "#ffffff", weight: 1.5, opacity: 0.35, dashArray: "4 6", interactive: false }));
    }
  }
  const attackP = new Map<string, number>();
  for (const a of li?.attractors ?? []) attackP.set(`${a.slot}|${a.key}`, (attackP.get(`${a.slot}|${a.key}`) ?? 0) + (a.role === "attack" ? a.w : 0));
  for (const s of layer.slots) {
    if (!s.team) continue;
    const mine = s.team === session.myTeam;
    flagLayer.addLayer(
      L.marker(ll(s.x, s.y), {
        icon: L.divIcon({ className: "", html: `<div class="flag main ${mine ? "ours" : "enemy"}">${mine ? "OUR" : "ENMY"}</div>`, iconSize: [34, 26], iconAnchor: [17, 13] }),
        interactive: false,
      }),
    );
  }
  // one marker per map location, even when it belongs to several clusters
  const locs = new Map<string, { p: { name: string; x: number; y: number }; slots: Slot[] }>();
  for (const s of layer.slots) {
    if (s.team) continue;
    for (const p of s.points) {
      const k = pointKey(p);
      if (!locs.has(k)) locs.set(k, { p, slots: [] });
      locs.get(k)!.slots.push(s);
    }
  }
  const chain = session.chain ?? [];
  const nextStep = chain.length + 1;
  for (const [key, { p, slots }] of locs) {
    const stepIdx = chain.indexOf(key);
    const picked = stepIdx >= 0;
    // slots this location stands for: the picked step's slots, else every cluster it is in
    const mySlots = picked ? slots.filter((s) => li?.stepSlots.get(stepIdx + 1)?.has(s.id)) : slots;
    const useSlots = mySlots.length ? mySlots : slots;
    const sp0 = session.slotPoint ?? {};
    const stList = useSlots.map((s) => (sp0[s.id] && sp0[s.id] !== p.name && sp0[s.id] !== key ? "neutral" : states[s.id] ?? "neutral"));
    const explicitSt = stList.find((v) => v !== "neutral") ?? "neutral";
    // snap: flags behind one you hold count as yours (and the mirror for the enemy)
    let impliedSt: SlotState = "neutral";
    if (explicitSt === "neutral" && li) {
      let o = 0;
      let en = 0;
      for (const sl of useSlots) {
        const im = li.implied.get(sl.id);
        if (!im) continue;
        o = Math.max(o, im.ours / (li.slotP.get(sl.id) || 1));
        en = Math.max(en, im.enemy / (li.slotP.get(sl.id) || 1));
      }
      if (o >= 0.5 && o >= en) impliedSt = "ours";
      else if (en >= 0.5) impliedSt = "enemy";
    }
    const st = explicitSt !== "neutral" ? explicitSt : impliedSt;
    let pp = 0;
    let att = 0;
    let excluded = true;
    for (const s of slots) {
      pp += li?.pointP.get(`${s.id}|${key}`) ?? 0;
      att += attackP.get(`${s.id}|${key}`) ?? 0;
      if (!(session.pointExcluded?.[s.id] ?? []).includes(p.name)) excluded = false;
    }
    pp = Math.min(1, li ? pp : 1);
    const stepSet = picked ? new Set([stepIdx + 1]) : li?.steps.get(key) ?? new Set<number>();
    const stepsArr = [...stepSet].sort((a, b) => a - b);
    const isNext = !picked && !!li?.next.has(key);
    const dead = !picked && li && stepsArr.length === 0;
    const bg = stepBackground(stepsArr.length ? stepsArr : slots.map((s) => relOrder(s)));
    const label = stepsArr.length ? stepsArr.join(" ") : excluded ? "✕" : String(relOrder(slots[0]));
    // ruled out by what you confirmed: shrink it right down instead of leaving a full-size 0% flag
    const gone = !picked && explicitSt === "neutral" && !excluded && !!li && li.lanes.some((l) => l.consistent) && (stepsArr.length === 0 || pp < 0.005);
    const cls = ["flag", "step", `st-${st}`, gone ? "gone" : "", impliedSt !== "neutral" && explicitSt === "neutral" ? "implied" : "", picked ? "picked" : "", isNext ? "next" : "", dead || excluded || (chain.length && !picked && !isNext && stepsArr.every((k) => k < nextStep)) ? "dim" : "", att > 0.25 ? "target" : ""].join(" ");
    const pct = li && (li.lanes.length > 1 || slots.some((s) => s.points.length > 1)) && !picked ? `<span class="pct">${Math.round(pp * 100)}%</span>` : "";
    const m = L.marker(ll(p.x, p.y), {
      icon: L.divIcon({
        className: "",
        html: `<div class="${cls}" style="background:${bg}">${gone ? "" : label}${gone ? "" : pct}</div>${gone ? "" : `<div class="flag-label">${p.name}</div>`}`,
        iconSize: [26, 26],
        iconAnchor: [13, 13],
      }),
      title: `${p.name}: ${picked ? `picked as flag ${stepIdx + 1} · ` : ""}${st}${stepsArr.length ? ` · could be flag ${stepsArr.join(" or ")}` : ""} · ${Math.round(pp * 100)}% live${att > 0 ? ` · enemy objective ${Math.round(att * 100)}%` : ""}\nClick: menu to pick or set its state. Alt+click: not this point.`,
      riseOnHover: true,
      zIndexOffset: isNext ? 500 : picked ? 300 : gone ? -200 : 0,
    });
    const after = () => {
      flagsDirty = true;
      save();
      refresh();
      if ($("panel").querySelector("#laneList")) lanePanel();
    };
    const toggleExcluded = () => {
      for (const s of slots) {
        const list = new Set(session!.pointExcluded?.[s.id] ?? []);
        if (list.has(p.name)) list.delete(p.name);
        else list.add(p.name);
        session!.pointExcluded = { ...(session!.pointExcluded ?? {}), [s.id]: [...list] };
      }
      after();
    };
    const setState = (next: SlotState) => {
      session!.slotPoint = { ...(session!.slotPoint ?? {}) };
      for (const s of useSlots) {
        session!.slotStates[s.id] = next;
        // a picked step already pins the point; otherwise setting a state confirms this point for its cluster
        if (picked) continue;
        if (next === "neutral") delete session!.slotPoint[s.id];
        else session!.slotPoint[s.id] = key; // pins each cluster holding this point to it; the lane picks which cluster
      }
      after();
    };
    m.on("click", (e: L.LeafletMouseEvent) => {
      L.DomEvent.stopPropagation(e);
      if (tool !== "select" || !session || editor) return;
      if (e.originalEvent.altKey) return toggleExcluded();
      if (radialOpen()) closeRadial();
      const cp = map.latLngToContainerPoint(e.latlng);
      const items: RItem[] = [];
      if (isNext) items.push({ label: `Flag ${nextStep}`, title: `Pick as flag ${nextStep} of the lane`, color: stepColor(nextStep), action: () => ((session!.chain = [...chain, key]), after()) });
      if (picked) items.push({ label: "Unpick", title: "Remove this pick and the ones after it", color: "#8b98a8", action: () => ((session!.chain = chain.slice(0, stepIdx)), after()) });
      items.push(
        { label: "Ours", color: "#2f81f7", action: () => setState("ours") },
        { label: "Enemy", color: "#e5484d", action: () => setState("enemy") },
        { label: "Active", title: "Contested / being capped now", color: "#ffb02e", action: () => setState("active") },
        { label: "Neutral", title: "Confirmed in this layer, not capped by anyone", color: "#d0d7de", action: () => setState("present") },
        { label: "Unknown", title: "Clear what you set here", color: "#8b98a8", action: () => setState("neutral") },
        { label: excluded ? "Allow point" : "Not here", title: "This point is (not) in the layer this match (Alt+click)", color: "#555", action: toggleExcluded },
      );
      openRadial(map.getContainer(), cp.x, cp.y, { title: p.name, items }, () => undefined);
    });
    flagLayer.addLayer(m);
  }
}

const STEP_COLORS = ["#43a047", "#26a69a", "#3b6fd6", "#e53935", "#ef8b2c", "#8e3fb0", "#d63aa8", "#8d6e63", "#607d8b", "#c0ca33"];
function stepColor(k: number) {
  return STEP_COLORS[(Math.max(1, k) - 1) % STEP_COLORS.length];
}
/** Solid colour for one step, split pie for a location that can be several steps. */
function stepBackground(ks: number[]) {
  const u = [...new Set(ks)].sort((a, b) => a - b);
  if (u.length <= 1) return stepColor(u[0] ?? 1);
  const seg = 360 / u.length;
  return `conic-gradient(${u.map((k, i) => `${stepColor(k)} ${i * seg}deg ${(i + 1) * seg}deg`).join(", ")})`;
}
/** Cluster order counted from our main. */
function relOrder(s: Slot) {
  if (!layer || !session) return s.order;
  if (session.myTeam === 1) return s.order;
  const max = Math.max(...layer.slots.filter((x) => !x.team).map((x) => x.order));
  return max + 1 - s.order;
}

function lanePanel() {
  if (!session || !layer || !laneInfo) return;
  const li = laneInfo;
  const byId = new Map(layer.slots.map((s) => [s.id, s]));
  const tops = li.attractors.filter((a) => a.role === "attack").sort((a, b) => b.w - a.w).slice(0, 5);
  const chain = session.chain ?? [];
  const nameOf = (key: string) => key.split("@")[0];
  const maxStep = Math.max(1, ...li.lanes.filter((l) => l.p > 0.001).map((l) => midFrom(layer!, l.slots, session!.myTeam).length));
  const done = li.next.size === 0;
  openPanel(`
    <h3>Pick flags in order</h3>
    <div class="stepkey">${Array.from({ length: maxStep }, (_, i) => `<span style="background:${stepColor(i + 1)}">${i + 1}</span>`).join("")}</div>
    <p class="muted">Colours count out from your main: green is your first flag, then on toward the enemy.</p>
    ${chain.length ? `<div>${chain.map((k, i) => `<span style="color:${stepColor(i + 1)};font-weight:700">${i + 1}</span> ${nameOf(k)}`).join(" → ")}</div>` : ""}
    <p>${done ? (chain.length ? "Every flag on the lane is picked." : "No lane fits what you've marked.") : `Next: click flag <b style="color:${stepColor(chain.length + 1)}">${chain.length + 1}</b> (the pulsing flags are the only ones that fit).`}</p>
    <div class="row"><button id="lUndo" ${chain.length ? "" : "disabled"}>Undo last pick</button><button id="lReset" ${chain.length ? "" : "disabled"}>Reset picks</button></div>
    <h3 style="margin-top:12px">Lanes and objectives</h3>
    <p class="muted">${history.matches ? `Using ${history.matches} past match${history.matches > 1 ? "es" : ""} on this map as the prior.` : "No past matches on this layer yet: uniform prior."}</p>
    <div id="laneList">${li.lanes.filter((l) => l.p > 0.001).slice(0, 12).map((l) => `<div class="lane"><span>${l.name}</span><span class="bar"><i style="width:${(l.p * 100).toFixed(0)}%"></i></span><b>${(l.p * 100).toFixed(0)}%</b></div>`).join("") || "<p class='muted'>No consistent lane.</p>"}</div>
    <h3 style="margin-top:12px">Enemy is probably attacking</h3>
    ${tops.map((a) => `<div>${a.point} <span class="muted">(${byId.get(a.slot) ? relOrder(byId.get(a.slot)!) : ""})</span> · ${(a.w * 100).toFixed(0)}%</div>`).join("") || "<p class='muted'>—</p>"}
    <p class="muted">Click a pulsing flag to pick it as the next step. Click any other flag to set its state (active, enemy, ours, neutral); the border shows it. Alt+click a flag to rule it out. Lanes and flags not consistent with what you confirmed drop to 0%.</p>
    <div class="row"><button id="lClose">Close</button></div>`);
  $("lClose").onclick = closePanel;
  const setChain = (c: string[]) => {
    session!.chain = c;
    flagsDirty = true;
    save();
    refresh();
    lanePanel();
  };
  $("lUndo").onclick = () => setChain(chain.slice(0, -1));
  $("lReset").onclick = () => setChain([]);
}

/** The likeliest lanes as polylines through each cluster's likeliest point, main to main. */
function likelyRoutes(): { pts: [number, number][]; w: number }[] {
  if (!layer || !laneInfo) return [];
  const li = laneInfo;
  const pos = new Map(layer.slots.map((s) => [s.id, s]));
  return li.lanes
    .filter((l) => l.p >= 0.03)
    .slice(0, 8)
    .map((l) => ({
      w: l.p,
      pts: l.slots.map((id) => {
        const s = pos.get(id)!;
        let best = s.points[0] ?? { x: s.x, y: s.y, name: "" };
        let bp = -1;
        for (const p of s.points) {
          const v = li.pointP.get(`${id}|${pointKey(p)}`) ?? 0;
          if (v > bp) {
            bp = v;
            best = p;
          }
        }
        return [Math.round(best.x), Math.round(best.y)] as [number, number];
      }),
    }));
}

// ---- how long friendly positions stay safe: run the model forward and watch the ring around each ----
const SAFETY_STEPS = [0, 30, 60, 120, 180, 300, 480, 600];
let safetyTimer = 0;
let safetyRun = 0;
let safetySig = "";
let safetyAt = 0;
function scheduleSafety() {
  if (!session) return;
  const t0 = Math.floor(currentT());
  const fr = session.marks.filter((m) => m.type === "friendly" && m.t <= t0 && (m.end == null || m.end > t0));
  if (!fr.length) {
    if (safety.size) {
      safety = new Map();
      drawMarks();
    }
    return;
  }
  // marks changed, or time moved on by 10 s
  const sig = JSON.stringify(session.marks) + JSON.stringify(session.slotStates) + (session.chain ?? []).join() + Math.floor(t0 / 10);
  if (sig === safetySig && performance.now() - safetyAt < 10000) return;
  safetySig = sig;
  window.clearTimeout(safetyTimer);
  safetyTimer = window.setTimeout(() => runSafety(t0, fr), 600);
}
async function runSafety(t0: number, fr: Mark[]) {
  const run = ++safetyRun;
  const base = lastCtx;
  if (!base || !session) return;
  const ctx: Context = { ...base, session: { ...session, marks: session.marks.filter((m) => m.t <= t0) } };
  const res = new Map<string, number | null>(fr.map((m) => [m.id, null]));
  const pending = new Set(fr.map((m) => m.id));
  for (const dt of SAFETY_STEPS) {
    await new Promise((r) => setTimeout(r, 0));
    if (run !== safetyRun) return;
    const f = evaluate(ctx, t0 + dt);
    for (const m of fr) {
      if (!pending.has(m.id)) continue;
      const r = visAt(m.x, m.y);
      const inner = (m.kind ?? "squad") === "squad" ? r : 0;
      // an enemy that knows where you are comes with purpose: fewer of them make it unsafe
      const limit = cfg().threatLimit * (1 - 0.25 * exposure(m, t0 + dt, cfg().staleTau));
      if (threatAround(f, m.x, m.y, inner, inner + 150) >= limit) {
        res.set(m.id, dt);
        pending.delete(m.id);
      }
    }
    if (!pending.size) break;
  }
  safetyAt = performance.now();
  safety = res;
  drawMarks();
  if (selected && fr.some((m) => m.id === selected)) select(selected);
}
function safetyBadge(s: number | null) {
  const cls = s == null ? "ok" : s <= 30 ? "bad" : s <= 180 ? "warn" : "ok";
  const txt = s == null ? "10m+" : s === 0 ? "!" : s < 60 ? `${s}s` : `${Math.round(s / 60)}m`;
  return `<span class="safe ${cls}">${txt}</span>`;
}
function staleText(m: Mark) {
  if (m.cover === "blown") return "Position blown: enemies are drawn to it.";
  const age = Math.max(0, Math.floor(currentT()) - (m.since ?? m.t));
  const e = exposure(m, Math.floor(currentT()), cfg().staleTau);
  return `Undiscovered, held ${age < 60 ? age + " s" : Math.round(age / 60) + " min"} (≈${Math.round(e * 100)}% chance it's been found). Moving it resets this.`;
}
function safetyText(s: number | null) {
  if (s == null) return "Safe for 10+ minutes on current intel.";
  if (s === 0) return `Unsafe now: about ${cfg().threatLimit}+ enemies expected just outside your sight radius.`;
  return `Safe for about ${s < 60 ? s + " s" : Math.round(s / 60) + " min"} on current intel, then enemies are likely close.`;
}

function updateSummary() {
  if (!session || !layer) return;
  // Judge the lane from this match's own flags only, so history can't confirm itself.
  const own = inferLanes(layer, session, EMPTY_HISTORY);
  const top = own.lanes[0];
  const knownCount = Object.values(session.slotStates).filter((v) => v !== "neutral").length + (session.chain?.length ?? 0);
  // points implied by stepped picks count too, but only where the step maps to a single cluster
  const points: Record<string, string> = {};
  (session.chain ?? []).forEach((key, k) => {
    const ids = [...(own.stepSlots.get(k + 1) ?? [])];
    if (ids.length !== 1) return;
    const pt = layer!.slots.find((s) => s.id === ids[0])?.points.find((q) => pointKey(q) === key);
    if (pt) points[ids[0]] = pt.name;
  });
  session.summary = {
    lane: top && top.consistent && top.p > 0.98 && knownCount > 0 ? laneSignature(top.slots) : undefined,
    points: { ...points, ...Object.fromEntries(Object.entries(session.slotPoint ?? {}).map(([k, v]) => [k, v.split("@")[0]])) },
  };
}

/** Put two marks in one group: the model then treats them as one squad's known track. */
function linkMarks(aId: string, bId: string) {
  linkFrom = null;
  document.body.classList.remove("linking");
  if (!session) return;
  const a = session.marks.find((x) => x.id === aId);
  const b = session.marks.find((x) => x.id === bId);
  if (!a || !b) return;
  const movers = new Set(["seen", "sound", "death", "vehicle"]);
  if (!movers.has(a.type) || !movers.has(b.type) || (a.type === "vehicle") !== (b.type === "vehicle")) {
    toast("Only enemy infantry marks (or vehicle with vehicle) can be linked");
    return;
  }
  if (a.t === b.t) {
    toast("Linked marks need different times: the later one shows where they moved to");
    return;
  }
  const g = a.group ?? b.group ?? "g" + uid().slice(0, 5);
  const old = b.group && b.group !== g ? b.group : a.group && a.group !== g ? a.group : null;
  for (const m of session.marks) if (old && m.group === old) m.group = g;
  a.group = g;
  b.group = g;
  commit();
  select(b.id);
  // keep linking from the mark just added, so a whole track can be clicked in one go
  linkFrom = b.id;
  document.body.classList.add("linking");
  toast("Linked. Click the next mark to extend the track, Esc to finish");
}
/** Radial quick edits for an existing mark. */
function markEditMenu(m: Mark): RLevel {
  const items: RItem[] = [];
  const done = () => (commit(), select(null));
  const now = () => Math.floor(currentT());
  const infantry = m.type === "seen" || m.type === "sound" || m.type === "death";
  const alive = infantry ? aliveCount(m, currentT()) : m.count;
  if (infantry || m.type === "vehicle") {
    if (alive > 0)
      items.push({
        label: m.type === "vehicle" ? "Destroyed" : "Killed",
        color: "#e5484d",
        title: m.type === "vehicle" ? "Vehicle destroyed now" : "We killed some of them now",
        ...(m.type === "vehicle"
          ? { action: () => ((m.end = now()), done()) }
          : {
              children: () => ({
                title: `Killed of ${alive}`,
                items: [...Array.from({ length: Math.min(8, alive) }, (_, i) => i + 1).map((n) => ({ label: n === alive ? `All ${n}` : String(n), color: "#e5484d", action: () => ((m.kills = [...(m.kills ?? []), { t: now(), n }]), done()) }))],
              }),
            }),
      });
    if (m.kills?.length) items.push({ label: "Undo kill", color: "#8b98a8", action: () => ((m.kills = m.kills!.slice(0, -1)), m.kills!.length || (m.kills = undefined), done()) });
    items.push({
      label: "Count",
      color: "#8b98a8",
      children: () => ({ title: "How many", items: [1, 2, 3, 4, 5, 6, 8, 10].map((n) => ({ label: String(n), color: n === m.count ? "#ffb02e" : "#8b98a8", action: () => ((m.count = n), done()) })) }),
    });
    items.push({ label: "Heading", color: "#8b98a8", children: () => headingLevel((h) => ((m.heading = h), (m.speed = undefined), done())) });
    items.push({ label: "Link", title: "Then click the next marks of this group (K)", color: "#5aa2ff", action: () => startLink(m.id) });
    if (!m.group) items.push({ label: m.solo ? "Auto-link" : "Separate", title: m.solo ? "Allow auto-linking with nearby marks" : "Never auto-link: a separate group", color: "#8b98a8", action: () => ((m.solo = m.solo ? undefined : true), done()) });
    else items.push({ label: "Unlink", color: "#8b98a8", action: () => ((m.group = undefined), done()) });
  } else if (m.type === "friendly") {
    if (m.end == null || m.end > currentT()) items.push({ label: "Left now", color: "#2f81f7", action: () => ((m.end = now()), done()) });
    items.push({ label: m.cover === "blown" ? "Undiscovered" : "Blown", color: m.cover === "blown" ? "#2f81f7" : "#e5484d", action: () => (m.cover === "blown" ? ((m.cover = undefined), (m.since = now())) : (m.cover = "blown"), done()) });
  } else if (m.type !== "cleared" && (m.end == null || m.end > currentT())) {
    items.push({ label: "Destroyed", color: "#e5484d", action: () => ((m.end = now()), done()) });
  }
  items.push({ label: "Details", color: "#8b98a8", action: () => select(m.id) });
  items.push({ label: "Delete", color: "#555", action: () => deleteMark(m.id) });
  return { title: `${m.type}${m.count > 1 ? " ×" + m.count : ""} @ ${fmt(m.t)}`, items };
}

function startLink(id: string) {
  linkFrom = id;
  document.body.classList.add("linking");
  toast("Click the other mark of this group (Esc cancels)");
}

const markMarkers = new Map<string, L.Marker | L.Circle>();
function drawMarks() {
  drawSurfaces();
  if (!session) return;
  markLayer.clearLayers();
  chainLayer.clearLayers();
  markMarkers.clear();
  const t = currentT();
  const vis = session.marks.filter((m) => m.t <= t + 0.5);
  for (const m of vis) {
    if (m.type === "cleared") {
      const age = t - m.t;
      const c = L.circle(ll(m.x, m.y), {
        radius: m.r ?? 75,
        color: "#4aa3ff",
        dashArray: "6 6",
        weight: 2,
        fillOpacity: 0.08 * Math.exp(-age / cfg().clearedRefill),
        opacity: 0.4 + 0.6 * Math.exp(-age / cfg().clearedRefill),
      });
      c.on("click", (e) => {
        L.DomEvent.stopPropagation(e);
        select(m.id);
      });
      // drag the circle to move the cleared area
      c.on("mousedown", (e: L.LeafletMouseEvent) => {
        if (e.originalEvent.button !== 0) return;
        L.DomEvent.stopPropagation(e);
        L.DomEvent.preventDefault(e.originalEvent);
        const start = xy(e.latlng);
        const ox = m.x;
        const oy = m.y;
        let moved = false;
        const wasDrag = map.dragging.enabled();
        map.dragging.disable();
        const onMove = (ev: L.LeafletMouseEvent) => {
          const q = xy(ev.latlng);
          moved = true;
          m.x = ox + q.x - start.x;
          m.y = oy + q.y - start.y;
          c.setLatLng(ll(m.x, m.y));
        };
        const onUp = () => {
          map.off("mousemove", onMove);
          window.removeEventListener("mouseup", onUp);
          if (wasDrag) map.dragging.enable();
          if (moved) {
            suppressClick = performance.now();
            save();
            refresh();
          }
        };
        map.on("mousemove", onMove);
        window.addEventListener("mouseup", onUp);
      });
      markLayer.addLayer(c);
      markMarkers.set(m.id, c);
      continue;
    }
    const dead = ((STATIC_TYPES.has(m.type) || m.type === "vehicle" || m.type === "friendly") && m.end != null && m.end <= t) || (!!m.kills && aliveCount(m, t) <= 0);
    const vcls = m.type === "vehicle" ? (m.vclass ?? vehLookup(m.veh)?.vehType ?? "V") : "";
    const label = m.type === "friendly" && m.kind === "fob" ? "F" : m.type === "friendly" && m.kind === "emplacement" ? "E" : m.type === "rally" ? "R" : m.type === "hab" ? "H" : m.type === "emplacement" ? "E" : m.type === "radio" ? "FOB" : m.type === "vehicle" ? vcls.slice(0, 4) : m.kills ? String(aliveCount(m, t)) : m.count > 1 ? String(m.count) : "";
    const killed = m.kills ? m.count - aliveCount(m, t) : 0;
    const badge = (m.type === "vehicle" && m.count > 1) || (m.dismounts ?? 0) > 0 || killed > 0
      ? `<span class="badge">${m.type === "vehicle" && m.count > 1 ? "×" + m.count : ""}${m.dismounts ? " +" + m.dismounts : ""}${killed > 0 ? " ✕" + killed : ""}</span>` : "";
    const safeBadge = m.type === "friendly" && !dead && safety.has(m.id) ? safetyBadge(safety.get(m.id)!) : "";
    const mk = L.marker(ll(m.x, m.y), {
      draggable: true,
      icon: L.divIcon({ className: "", html: `<div class="mk ${m.type}${m.type === "friendly" && m.cover === "blown" ? " blown" : ""}${dead ? " dead" : ""}${selected === m.id ? " sel" : ""}">${label}${badge}${safeBadge}</div>`, iconSize: m.type === "vehicle" ? [34, 22] : [22, 22], iconAnchor: m.type === "vehicle" ? [17, 11] : [11, 11] }),
      title: `${m.type}${m.veh ? " " + (vehLookup(m.veh)?.type ?? m.veh) : ""} @ ${fmt(m.t)}${m.count > 1 ? " ×" + m.count : ""}${m.note ? " · " + m.note : ""}`,
    });
    mk.on("click", (e) => {
      L.DomEvent.stopPropagation(e);
      if (linkFrom && linkFrom !== m.id) {
        linkMarks(linkFrom, m.id);
        return;
      }
      if (tool === m.type && !(e as L.LeafletMouseEvent).originalEvent.altKey && (m.end == null || m.end > currentT())) {
        // clicking an existing mark with the same tool stacks onto it
        m.count = Math.min(20, m.count + 1);
        m.t = Math.max(m.t, Math.floor(currentT()));
        commit();
        toast(`Stacked: ${m.count}`);
        select(m.id);
        return;
      }
      if (tool === "select" && !(e as L.LeafletMouseEvent).originalEvent.altKey) {
        // quick edits at the cursor; Alt+click (or Details) opens the full panel
        if (radialOpen()) closeRadial();
        const cp = map.latLngToContainerPoint(ll(m.x, m.y));
        selected = m.id;
        drawMarks();
        openRadial(map.getContainer(), cp.x, cp.y, markEditMenu(m), () => undefined);
        return;
      }
      select(m.id);
    });
    mk.on("mousedown", (e: L.LeafletMouseEvent) => {
      // never start placing a new mark when pressing on an existing one: drag moves it
      L.DomEvent.stopPropagation(e);
      if (!e.originalEvent.shiftKey || NO_HEADING.has(m.type)) return;
      mk.dragging?.disable();
      startHeadingDrag(m, e);
    });
    mk.on("dragstart", () => closeRadial());
    mk.on("dragend", () => {
      suppressClick = performance.now();
      const p = xy(mk.getLatLng());
      m.x = p.x;
      m.y = p.y;
      if (m.type === "friendly") {
        // a friendly that moved is a fresh, unknown position again
        m.since = Math.floor(currentT());
        m.cover = undefined;
      }
      save();
      refresh();
    });
    markLayer.addLayer(mk);
    markMarkers.set(m.id, mk);
    if (m.type === "friendly" && !dead && (m.kind ?? "squad") === "squad") {
      // what this squad can see: no unknown enemies inside
      markLayer.addLayer(L.circle(ll(m.x, m.y), { radius: visAt(m.x, m.y), color: "#5aa2ff", weight: 1.5, dashArray: "4 4", fillColor: "#5aa2ff", fillOpacity: 0.07, interactive: false }));
    }
    if (m.type === "radio" && !dead) {
      // build radius (deployables and HABs go inside it) and FOB-to-FOB exclusion (no other FOB inside it)
      markLayer.addLayer(L.circle(ll(m.x, m.y), { radius: cfg().fobBuildRadius, color: "#3ce66e", weight: 2, fillOpacity: 0.06, interactive: false }));
      markLayer.addLayer(L.circle(ll(m.x, m.y), { radius: meta?.fobExclusion ?? 400, color: "#ffb02e", weight: 2, dashArray: "8 6", fill: false, interactive: false }));
    }
    if (m.type === "emplacement" && !dead && showFob) {
      // where its radio can be
      markLayer.addLayer(L.circle(ll(m.x, m.y), { radius: cfg().fobBuildRadius, color: "#3ce66e", weight: 1, opacity: 0.5, dashArray: "3 5", fill: false, interactive: false }));
    }
  }
  // manual headings: solid arrow, length = 60 s of travel
  arrowLayer.clearLayers();
  for (const m of vis) {
    if (m.heading == null || m.type === "cleared") continue;
    const sp = m.speed ?? (m.type === "vehicle" ? VEH_SPEED[m.vclass ?? vehLookup(m.veh)?.vehType ?? ""] ?? 10 : cfg().movingSpeed);
    if (sp <= 0) continue;
    const len = Math.max(40, Math.min(600, sp * 60));
    const ex = m.x + Math.cos(m.heading) * len;
    const ey = m.y + Math.sin(m.heading) * len;
    const col = m.type === "vehicle" ? "#5cd0ff" : "#ffffff";
    arrowLayer.addLayer(L.polyline([ll(m.x, m.y), ll(ex, ey)], { color: col, weight: 3, opacity: 0.9, interactive: false }));
    const hl = Math.min(40, len * 0.3);
    for (const da of [2.6, -2.6]) {
      const hx = ex + Math.cos(m.heading + da) * hl;
      const hy = ey + Math.sin(m.heading + da) * hl;
      arrowLayer.addLayer(L.polyline([ll(ex, ey), ll(hx, hy)], { color: col, weight: 3, opacity: 0.9, interactive: false }));
    }
  }
  // chains
  const chains = computeChains(vis, cfg());
  for (const m of vis) {
    const ch = chains.get(m.id);
    if (!ch || (ch.manual && !m.group)) continue;
    const sp = Math.hypot(ch.vx, ch.vy);
    if (sp > 0.05 && (ch.superseded == null || ch.superseded > t)) {
      const len = Math.min(400, sp * 60);
      const ex = m.x + (ch.vx / sp) * len;
      const ey = m.y + (ch.vy / sp) * len;
      chainLayer.addLayer(L.polyline([ll(m.x, m.y), ll(ex, ey)], { color: "#ffffff", weight: 2, opacity: 0.7, dashArray: "2 6", interactive: false }));
    }
  }
  // linked groups: solid gold track
  const byGroup = new Map<string, Mark[]>();
  for (const m of vis) if (m.group) (byGroup.get(m.group) ?? byGroup.set(m.group, []).get(m.group)!).push(m);
  for (const list of byGroup.values()) {
    if (list.length < 2) continue;
    list.sort((a, b) => a.t - b.t);
    chainLayer.addLayer(L.polyline(list.map((m) => ll(m.x, m.y)), { color: "#ffd84d", weight: 3, opacity: 0.85, interactive: false }));
  }
  for (const a of vis)
    for (const b of vis) {
      if (a.group && a.group === b.group) continue;
      const ch = chains.get(a.id);
      if (ch && ch.superseded === b.t && b.t > a.t && Math.hypot(b.x - a.x, b.y - a.y) <= 60 + cfg().chainSpeed * (b.t - a.t))
        chainLayer.addLayer(L.polyline([ll(a.x, a.y), ll(b.x, b.y)], { color: "#ffffff", weight: 1.5, opacity: 0.5, interactive: false }));
    }
}

function drawTicks() {
  if (!session) return;
  const max = +slider.max;
  const colors: Record<string, string> = { seen: "var(--seen)", sound: "var(--sound)", death: "var(--death)", rally: "var(--rally)", hab: "var(--hab)", cleared: "var(--cleared)", vehicle: "var(--vehicle)" };
  $("ticks").innerHTML =
    session.marks.map((m) => `<i style="left:${(m.t / max) * 100}%;background:${colors[m.type]}"></i>`).join("") +
    `<i class="now" style="left:${(Math.min(matchNow(), max) / max) * 100}%"></i>`;
}

function updateSliderRange() {
  if (!session) return;
  const last = session.marks.reduce((a, m) => Math.max(a, m.t), 0);
  const max = Math.max(1800, Math.ceil((Math.max(matchNow(), last) + 600) / 60) * 60);
  slider.max = String(max);
  if (live) slider.value = String(Math.max(0, Math.round(matchNow())));
}

// ---------------- side panel ----------------
function closePanel() {
  $("panel").classList.add("hidden");
  $("panel").innerHTML = "";
  setTimeout(() => map.invalidateSize(), 0);
}
function openPanel(html: string) {
  $("panel").innerHTML = html;
  $("panel").classList.remove("hidden");
  setTimeout(() => map.invalidateSize(), 0);
}

const DIRS: [string, number][] = [["N", -Math.PI / 2], ["NE", -Math.PI / 4], ["E", 0], ["SE", Math.PI / 4], ["S", Math.PI / 2], ["SW", (3 * Math.PI) / 4], ["W", Math.PI], ["NW", (-3 * Math.PI) / 4]];
function compassName(h?: number) {
  if (h == null) return "unknown";
  let best = DIRS[0];
  for (const d of DIRS) if (Math.abs(Math.atan2(Math.sin(h - d[1]), Math.cos(h - d[1]))) < Math.abs(Math.atan2(Math.sin(h - best[1]), Math.cos(h - best[1])))) best = d;
  return best[0];
}

function select(id: string | null) {
  selected = id;
  drawMarks();
  if (!id || !session) return closePanel();
  const m = session.marks.find((x) => x.id === id);
  if (!m) return closePanel();
  const isSpawn = m.type === "rally" || m.type === "hab";
  // auto-link: is this mark treated as the same group as an earlier or later one?
  let autoTxt = "";
  if (!m.group && (m.type === "seen" || m.type === "sound" || m.type === "death" || m.type === "vehicle")) {
    const ch = computeChains(session.marks, cfg());
    const before = ch.get(m.id)?.prevId ? session.marks.find((x) => x.id === ch.get(m.id)!.prevId) : undefined;
    const after = session.marks.find((x) => ch.get(x.id)?.prevId === m.id);
    if (m.solo) autoTxt = `<p class="muted">Kept separate: never auto-linked with nearby marks.</p><div class="row"><button id="mSolo">Allow auto-link</button></div>`;
    else if (before || after)
      autoTxt = `<p class="muted">Auto-linked as the same group as the ${before ? `earlier mark at ${fmt(before.t)}` : `later mark at ${fmt(after!.t)}`}${after ? `: that later mark takes over ${Math.round((1 - (ch.get(m.id)?.carry ?? 0.5)) * 100)}% of this one` : ", so it carries on their movement"}.</p><div class="row"><button id="mSolo">Separate group</button></div>`;
  }
  const isFobBit = m.type === "emplacement" || m.type === "radio";
  const isVeh = m.type === "vehicle";
  const mover = !isSpawn && !isFobBit && m.type !== "cleared" && m.type !== "friendly";
  const roster = enemyUnit()?.vehicles ?? [];
  const vinfo = vehLookup(m.veh);
  const defSpeed = isVeh ? VEH_SPEED[m.vclass ?? vinfo?.vehType ?? ""] ?? 10 : cfg().movingSpeed;
  const grid3 = ["NW", "N", "NE", "W", "", "E", "SW", "S", "SE"];
  openPanel(`
    <h3>${isVeh ? "VEHICLE" : m.type.toUpperCase()} mark</h3>
    <div class="muted">${gridRef(m.x, m.y)} · ${fmt(m.t)}</div>
    <label>Type <select id="mType">${(["seen", "sound", "death", "vehicle", "rally", "hab", "emplacement", "radio", "cleared", "friendly"] as MarkType[]).map((t) => `<option ${t === m.type ? "selected" : ""}>${t}</option>`).join("")}</select></label>
    ${isVeh ? `<label>Vehicle <select id="mVeh"><option value="">unknown</option>${roster.map((v) => `<option value="${v.rawType}" ${v.rawType === m.veh ? "selected" : ""}>${v.type} (${v.vehType})</option>`).join("")}
      ${m.veh && !roster.some((v) => v.rawType === m.veh) ? `<option value="${m.veh}" selected>${vinfo?.type ?? m.veh}</option>` : ""}</select></label>
      ${!m.veh ? `<label>Class <select id="mVcls"><option value="">?</option>${Object.keys(VEH_SPEED).map((c) => `<option ${c === m.vclass ? "selected" : ""}>${c}</option>`).join("")}</select></label>` : ""}
      ${vinfo ? `<div class="muted">${vinfo.seats} seats · respawn ${vinfo.respawn} min · ${vinfo.tickets ?? "?"} tickets${vinfo.amphibious ? " · amphibious" : ""}${vinfo.atgm ? " · ATGM" : ""}</div>` : ""}` : ""}
    <label>Time <input id="mT" value="${fmt(m.t)}" size="6"></label>
    ${m.type === "cleared" ? `<label>Radius m <input id="mR" type="number" min="10" max="500" value="${m.r ?? 75}"></label>` : isSpawn || isFobBit ? "" : `
      <label>${isVeh ? "Vehicles" : "Headcount"} <span class="stack"><button id="mMinus">−</button><input id="mCount" type="number" min="1" max="20" value="${m.count}"><button id="mPlus">+</button></span></label>`}
    ${isVeh ? `<label title="Infantry seen getting out, or riding it">Dismounts <input id="mDis" type="number" min="0" max="20" value="${m.dismounts ?? 0}"></label>` : ""}
    ${mover ? `
      <div class="muted" style="margin-top:8px">Direction · ${compassName(m.heading)}${m.speed === 0 ? " (holding)" : ""}</div>
      <div class="compass">${grid3.map((d) => d ? `<button data-dir="${d}" class="${compassName(m.heading) === d && m.heading != null && m.speed !== 0 ? "primary" : ""}">${d}</button>` : `<button data-dir="hold" title="Holding position" class="${m.speed === 0 ? "primary" : ""}">■</button>`).join("")}</div>
      <div class="row"><button data-dir="none" class="${m.heading == null && m.speed !== 0 ? "primary" : ""}">Unknown</button></div>
      ${m.heading != null && m.speed !== 0 ? `<label>Speed m/s <input id="mSpd" type="range" min="0.5" max="${isVeh ? 25 : 6}" step="0.5" value="${m.speed ?? defSpeed}"><span>${(m.speed ?? defSpeed).toFixed(1)}</span></label>` : ""}
      <p class="muted">Tip: drag while placing a mark to set its direction. Shift+drag an existing mark sets it too.</p>` : ""}
    ${isSpawn || isVeh || isFobBit || m.type === "friendly" ? `<label>${m.type === "friendly" ? "Left at" : "Destroyed at"} <input id="mEnd" value="${m.end != null ? fmt(m.end) : ""}" placeholder="${m.type === "friendly" ? "still here" : "still up"}" size="6"></label><div class="row"><button id="mKill">${m.type === "friendly" ? "Left now" : "Destroyed now"}</button></div>` : ""}
    ${surfaces.has(m.id) ? surfaceText(m.id, m.type === "friendly") : ""}
    ${m.type === "friendly" ? `<div class="muted" style="margin-top:8px">Cover</div><div class="row"><button id="mHidden" class="${m.cover !== "blown" ? "primary" : ""}">Undiscovered</button><button id="mBlown" class="${m.cover === "blown" ? "primary" : ""}">Blown</button></div><p class="muted">${staleText(m)}</p>` : ""}
    ${m.type === "friendly" ? `<p class="muted">${safety.has(m.id) ? safetyText(safety.get(m.id)!) : "Working out how long this stays safe…"}</p>` : ""}
    ${isVeh && m.end != null && vinfo ? `<div class="muted">Back at enemy main ≈ ${fmt(m.end + vinfo.respawn * 60)}</div>` : ""}
    ${mover ? `<div class="row"><button id="mLink" title="Then click another mark of the same squad (K)">🔗 Link to…</button>${m.group ? `<button id="mUnlink">Unlink</button>` : ""}</div>
      <p class="muted">${m.group ? `Linked: ${session.marks.filter((x) => x.group === m.group).length} marks move as one known track.` : "Link marks of one squad and the heat follows the direction they actually moved, then bends toward the fight or objective."}</p>` : ""}
    ${autoTxt}
    <label>Note <input id="mNote" value="${(m.note ?? "").replace(/"/g, "&quot;")}"></label>
    <div class="row"><button id="mDel">Delete (Del)</button><button id="mClose">Close</button></div>
    <p class="muted">Drag the mark to move it. 1–9 set the count; +/− stack.</p>`);
  const on = (id: string, ev: string, fn: (e: Event) => void) => $(id)?.addEventListener(ev, fn);
  const val = (e: Event) => (e.target as HTMLInputElement).value;
  on("mType", "change", (e) => {
    m.type = val(e) as MarkType;
    commit();
    select(m.id);
  });
  on("mVeh", "change", (e) => {
    m.veh = val(e) || undefined;
    m.vclass = m.veh ? vehLookup(m.veh)?.vehType : m.vclass;
    commit();
    select(m.id);
  });
  on("mVcls", "change", (e) => {
    m.vclass = val(e) || undefined;
    commit();
  });
  on("mT", "change", (e) => {
    const v = parseClock(val(e));
    if (v != null) m.t = v;
    commit();
  });
  on("mCount", "change", (e) => {
    m.count = Math.max(1, Math.min(20, +val(e) || 1));
    commit();
  });
  on("mPlus", "click", () => {
    m.count = Math.min(20, m.count + 1);
    commit();
    select(m.id);
  });
  on("mMinus", "click", () => {
    m.count = Math.max(1, m.count - 1);
    commit();
    select(m.id);
  });
  on("mDis", "change", (e) => {
    m.dismounts = Math.max(0, Math.min(20, +val(e) || 0)) || undefined;
    commit();
  });
  on("mR", "change", (e) => {
    m.r = Math.max(10, Math.min(500, +val(e) || 75));
    commit();
  });
  on("mSpd", "input", (e) => {
    m.speed = +val(e);
    ((e.target as HTMLElement).nextElementSibling as HTMLElement).textContent = m.speed.toFixed(1);
    commit();
  });
  $("panel").querySelectorAll<HTMLButtonElement>("[data-dir]").forEach((b) =>
    b.addEventListener("click", () => {
      const d = b.dataset.dir!;
      if (d === "none") {
        m.heading = undefined;
        m.speed = undefined;
      } else if (d === "hold") {
        m.heading = undefined;
        m.speed = 0;
      } else {
        m.heading = DIRS.find((x) => x[0] === d)![1];
        if (!m.speed) m.speed = undefined;
      }
      commit();
      select(m.id);
    }),
  );
  on("mEnd", "change", (e) => {
    const v = val(e).trim();
    m.end = v ? (parseClock(v) ?? undefined) : undefined;
    commit();
    select(m.id);
  });
  on("mHidden", "click", () => {
    m.cover = undefined;
    m.since = Math.floor(currentT()); // marking it undiscovered again restarts the clock
    commit();
    select(m.id);
  });
  on("mBlown", "click", () => {
    m.cover = "blown";
    commit();
    select(m.id);
  });
  on("mKill", "click", () => {
    m.end = Math.floor(currentT());
    commit();
    select(m.id);
  });
  $("mLink")?.addEventListener("click", () => startLink(m.id));
  on("mSolo", "click", () => {
    m.solo = m.solo ? undefined : true;
    commit();
    select(m.id);
  });
  $("mUnlink")?.addEventListener("click", () => {
    const g = m.group;
    m.group = undefined;
    // a group of one is no group
    const rest = session!.marks.filter((x) => x.group === g);
    if (rest.length === 1) rest[0].group = undefined;
    commit();
    select(m.id);
  });
  on("mNote", "change", (e) => {
    m.note = val(e);
    commit();
  });
  on("mDel", "click", () => deleteMark(m.id));
  on("mClose", "click", () => select(null));
}

function rosterPanel() {
  if (!session || !layer) return;
  const et = String(enemyTeamNo());
  const allowed = (layer.units?.[et] ?? []).filter((id) => units[id]);
  const cur = enemyUnit();
  const t = currentT();
  const rows = (cur?.vehicles ?? []).map((v) => {
    const ms = session!.marks.filter((m) => m.type === "vehicle" && m.veh === v.rawType && m.t <= t);
    const dead = ms.filter((m) => m.end != null && m.end <= t);
    const back = dead.map((m) => m.end! + v.respawn * 60).filter((x) => x > t).sort((a, b) => a - b);
    const status = [
      ms.length ? `${ms.length - dead.length} seen` : "",
      dead.length ? `${dead.length} killed` : "",
      back.length ? `next back ${fmt(back[0])}` : "",
      v.delay > 0 && t < v.delay * 60 ? `spawns ${fmt(v.delay * 60)}` : "",
    ].filter(Boolean).join(" · ");
    return `<tr><td><b>${v.type}</b><div class="muted">${v.vehType} · ${v.seats} seats · ${v.respawn}m respawn${v.amphibious ? " · amph" : ""}${v.atgm ? " · ATGM" : ""}</div><div>${status}</div></td>
      <td>×${v.count}</td><td><button data-mark="${v.rawType}" title="Place a sighting of this vehicle">+ mark</button></td></tr>`;
  }).join("");
  const groups = new Map<string, string[]>();
  for (const id of allowed) {
    const u = units[id];
    const k = u.factionName || u.faction || "?";
    (groups.get(k) ?? groups.set(k, []).get(k)!).push(id);
  }
  openPanel(`
    <h3>Enemy vehicles</h3>
    <label>Enemy unit <select id="rUnit">${allowed.length ? "" : `<option>no roster data</option>`}${[...groups.entries()].map(([g, ids]) => `<optgroup label="${g}">${ids.map((id) => `<option value="${id}" ${cur?.id === id ? "selected" : ""} ${session?.myUnit && units[session.myUnit] && !canFace(units[id].faction, units[session.myUnit].faction) ? "disabled" : ""}>${units[id].faction} · ${units[id].name ?? units[id].type}${id === layer!.defaultUnits?.[et] ? " (default)" : ""}</option>`).join("")}</optgroup>`).join("")}</select></label>
    <table class="roster">${rows || `<tr><td class="muted">No vehicles listed for this unit.</td></tr>`}</table>
    <div class="row"><button id="rClose">Close</button></div>
    <p class="muted">Mark a kill with "Destroyed now" on its mark: it respawns at the enemy main after its timer and shows up in the vehicle heat (cyan).</p>`);
  $("rUnit").addEventListener("change", (e) => {
    session!.enemyUnit = (e.target as HTMLSelectElement).value;
    commit();
    rosterPanel();
  });
  $("panel").querySelectorAll<HTMLButtonElement>("[data-mark]").forEach((b) =>
    b.addEventListener("click", () => {
      pendingVeh = b.dataset.mark!;
      setTool("vehicle");
      toast("Click (or drag for direction) where you saw it");
    }),
  );
  $("rClose").onclick = closePanel;
}

function commit() {
  save();
  refreshAll();
}

function deleteMark(id: string) {
  if (!session) return;
  session.marks = session.marks.filter((m) => m.id !== id);
  select(null);
  commit();
}

function paintPanel() {
  openPanel(`
    <h3>Paint terrain</h3>
    <p class="muted">Saved for this map and reused in every match. Left-drag to paint. Water is detected from the minimap automatically (faint blue = swimmable, faint black = deeper than 3 m on the heightmap, no-go). Paint over it to correct it: "land" removes detected water, "erase" goes back to the detected value.</p>
    <div class="row">
      ${[["water", PAINT.water], ["no-go", PAINT.nogo], ["slow", PAINT.slow], ["land", PAINT.land], ["erase", PAINT.none]].map(([n, v]) => `<button class="pb ${paintBrush === v ? "primary" : ""}" data-v="${v}">${n}</button>`).join("")}
    </div>
    <label>Brush radius <input id="pR" type="range" min="10" max="200" value="${paintRadius}"><span id="pRv">${paintRadius} m</span></label>
    <div class="row"><button id="pClear">Clear all paint</button></div>
    <p class="muted">Water and slow slow movement down; no-go blocks it (walls, cliffs, deep water). Press T to see the combined movement cost.</p>`);
  $("panel").querySelectorAll<HTMLButtonElement>(".pb").forEach((b) =>
    b.addEventListener("click", () => {
      paintBrush = +b.dataset.v! as number;
      paintPanel();
    }),
  );
  $("pR").addEventListener("input", (e) => {
    paintRadius = +(e.target as HTMLInputElement).value;
    $("pRv").textContent = `${paintRadius} m`;
  });
  $("pClear").addEventListener("click", () => {
    if (!confirm("Clear all paint on this map?")) return;
    paint.fill(0);
    paintChanged();
  });
}

function settingsPanel() {
  if (!session) return;
  const c = cfg();
  const fields: [keyof ModelConfig, string, number, number, number][] = [
    ["enemyCount", "Enemy team size", 1, 60, 1],
    ["speed", "Mean spread speed m/s", 0.3, 5, 0.1],
    ["maxSpeed", "Sprint cap m/s", 2, 8, 0.5],
    ["sigmaSeen", "Seen accuracy m", 5, 100, 5],
    ["sigmaSound", "Sound accuracy m", 20, 300, 10],
    ["ringMin", "Death ring min m", 0, 300, 10],
    ["ringMax", "Death ring max m", 50, 600, 10],
    ["infoSeen", "Seen fades after s", 30, 900, 15],
    ["infoSound", "Sound fades after s", 30, 900, 15],
    ["infoDeath", "Death fades after s", 30, 900, 15],
    ["headingK", "Heading strength", 0, 4, 0.1],
    ["objectiveK", "Objective pull", 0, 4, 0.1],
    ["habWeight", "HAB weight (players)", 0, 15, 0.5],
    ["rallyWeight", "Rally weight", 0, 10, 0.5],
    ["mainWeight", "Main weight", 0, 15, 0.5],
    ["clearedRefill", "Cleared refills after s", 15, 600, 15],
    ["slopeLimit", "Slope limit (rise/run)", 0.3, 3, 0.1],
    ["waterFactor", "Water speed factor", 0.05, 1, 0.05],
    ["slowFactor", "Slow-paint speed factor", 0.05, 1, 0.05],
    ["chainTime", "Auto-chain max gap s", 0, 600, 15],
    ["infoFloor", "Old contact presence kept", 0, 1, 0.05],
    ["spreadSat", "Spread slows after (s)", 60, 1800, 30],
    ["chainSpeed", "Auto-chain max speed m/s", 1, 8, 0.5],
    ["historyWeight", "Past matches weight", 0, 1, 0.05],
    ["routeK", "Keep to cap route", 0, 1, 0.05],
    ["routeSigma", "Route corridor width m", 40, 400, 10],
    ["visField", "Sight radius, open ground m", 50, 400, 10],
    ["visForest", "Sight radius, forest m", 15, 200, 5],
    ["visUrban", "Sight radius, urban m", 15, 200, 5],
    ["threatLimit", "Unsafe at enemies nearby", 0.3, 5, 0.1],
    ["staleTau", "Hidden position found after (s)", 60, 900, 30],
    ["intelWeight", "Map editor entries weight", 0, 2, 0.1],
    ["movingSpeed", "Infantry speed on a heading m/s", 0.5, 6, 0.5],
    ["vehInfo", "Vehicle sighting fades after s", 30, 900, 15],
    ["stackRadius", "Stack radius px", 0, 60, 2],
    ["stackTime", "Stack window s", 0, 600, 15],
  ];
  openPanel(
    `<h3>Model settings</h3><p class="muted">Saved with this session.</p>` +
      fields.map(([k, n, mn, mx, st]) => `<label title="${k}">${n}<input type="range" data-k="${k}" min="${mn}" max="${mx}" step="${st}" value="${c[k]}"><span>${c[k]}</span></label>`).join("") +
      `<div class="row"><button id="sReset">Reset to defaults</button><button id="sClose">Close</button></div>`,
  );
  $("panel").querySelectorAll<HTMLInputElement>("input[data-k]").forEach((inp) =>
    inp.addEventListener("input", () => {
      const k = inp.dataset.k as keyof ModelConfig;
      session!.config = { ...(session!.config ?? {}), [k]: +inp.value };
      (inp.nextElementSibling as HTMLElement).textContent = inp.value;
      if (k === "slopeLimit" || k === "waterFactor" || k === "slowFactor") terrainChanged();
      save();
      refresh();
    }),
  );
  $("sReset").addEventListener("click", () => {
    session!.config = {};
    terrainChanged();
    save();
    settingsPanel();
    refresh();
  });
  $("sClose").addEventListener("click", closePanel);
}

// ---------------- dialogs ----------------
function dialog(html: string) {
  $("dialog").innerHTML = `<div class="box">${html}</div>`;
  $("dialog").classList.remove("hidden");
}
function closeDialog() {
  $("dialog").classList.add("hidden");
  $("dialog").innerHTML = "";
}

async function sessionsDialog() {
  const list = await store.listSessions();
  dialog(`
    <h2>Matches</h2>
    <div class="row" style="display:flex;gap:8px;margin-bottom:10px">
      <button id="dNew" class="primary">New match</button>
      <button id="dImport">Import JSON</button>
      ${session ? `<button id="dExport">Export current</button><button id="dRename">Rename current</button>` : ""}
      <span class="spacer"></span>${session ? `<button id="dClose">Close</button>` : ""}
    </div>
    <table><tr><th>Name</th><th>Layer</th><th>Marks</th><th>Updated</th><th></th></tr>
    ${list.map((s) => `<tr><td>${s.name}</td><td class="muted">${s.layer}</td><td>${s.marks}</td><td class="muted">${new Date(s.updated).toLocaleString()}</td>
      <td><button data-open="${s.id}">Open</button> <button data-del="${s.id}">✕</button></td></tr>`).join("") || `<tr><td colspan="5" class="muted">No saved matches yet.</td></tr>`}
    </table>`);
  $("dNew").onclick = newMatchDialog;
  $("dImport").onclick = () => {
    const inp = document.createElement("input");
    inp.type = "file";
    inp.accept = "application/json";
    inp.onchange = async () => {
      const f = inp.files?.[0];
      if (!f) return;
      try {
        const s = JSON.parse(await f.text()) as Session;
        if (!s.layer || !Array.isArray(s.marks)) throw new Error("not a squadprob match");
        s.id = uid();
        s.name = (s.name || "Imported") + " (import)";
        closeDialog();
        await openSession(s);
        save();
      } catch (e) {
        toast(`Import failed: ${(e as Error).message}`);
      }
    };
    inp.click();
  };
  if (session) {
    $("dExport").onclick = () => {
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([JSON.stringify(session, null, 1)], { type: "application/json" }));
      a.download = `${session!.name.replace(/[^\w.-]+/g, "_")}.squadprob.json`;
      a.click();
    };
    $("dRename").onclick = () => {
      const n = prompt("Match name", session!.name);
      if (n) {
        session!.name = n;
        $("sessionName").textContent = n;
        save();
        sessionsDialog();
      }
    };
    $("dClose").onclick = closeDialog;
  }
  $("dialog").querySelectorAll<HTMLButtonElement>("[data-open]").forEach((b) =>
    b.addEventListener("click", async () => {
      closeDialog();
      await openSession(await store.loadSession(b.dataset.open!));
    }),
  );
  $("dialog").querySelectorAll<HTMLButtonElement>("[data-del]").forEach((b) =>
    b.addEventListener("click", async () => {
      if (!confirm("Delete this match? (moved to trash on the server)")) return;
      await store.deleteSession(b.dataset.del!);
      sessionsDialog();
    }),
  );
}

// Squad's alliances: factions of one alliance never fight each other, independents can face anyone
const ALLIANCE: Record<string, string> = {
  USA: "BLUFOR", USMC: "BLUFOR", BAF: "BLUFOR", CAF: "BLUFOR", ADF: "BLUFOR",
  RGF: "REDFOR", VDV: "REDFOR",
  PLA: "PAC", PLANMC: "PAC", PLAAGF: "PAC",
};
function canFace(a: string, b: string) {
  if (a === b) return false;
  const x = ALLIANCE[a];
  return !x || x !== ALLIANCE[b];
}

function newMatchDialog() {
  dialog(`
    <h2>New match</h2>
    <div class="grid2">
      <div><div class="muted">Map</div><select id="nMap" size="12">${index.map((m) => `<option value="${m.mapId}">${m.mapName}</option>`).join("")}</select></div>
      <div><div class="muted">Layer</div><select id="nLayer" size="12"></select></div>
    </div>
    <div style="margin-top:10px" class="muted">Teams</div>
    <div id="nTeams"><button disabled>Pick a layer</button></div>
    <div class="row" style="display:flex;gap:8px;margin-top:12px"><button id="nCancel">Cancel</button></div>`);
  const mapSel = $<HTMLSelectElement>("nMap");
  const laySel = $<HTMLSelectElement>("nLayer");
  mapSel.onchange = () => {
    const m = index.find((x) => x.mapId === mapSel.value)!;
    const all = m.variants.flatMap((v) => v.layers.map((l) => ({ ...l, img: v.hasImage, hm: v.hasHeightmap })));
    all.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
    laySel.innerHTML = all.map((l) => `<option value="${l.rawName}">${l.name}${l.img ? "" : " (no image)"}${l.hm ? "" : " (no height)"}</option>`).join("");
  };
  laySel.onchange = async () => {
    const lay = await getJSON<Layer>(`data/layers/${encodeURIComponent(laySel.value)}.json`);
    // which faction + unit each team can field on this layer; same-alliance factions can't meet
    const allowed = (t: 1 | 2) => (lay.units?.[t] ?? []).filter((id) => units[id]);
    const pick: Record<1 | 2, string | undefined> = {
      1: lay.defaultUnits?.[1] && units[lay.defaultUnits[1]] ? lay.defaultUnits[1] : allowed(1)[0],
      2: lay.defaultUnits?.[2] && units[lay.defaultUnits[2]] ? lay.defaultUnits[2] : allowed(2)[0],
    };
    let mine: 1 | 2 = 1;
    const render = () => {
      const side = (t: 1 | 2) => {
        const other = pick[t === 1 ? 2 : 1];
        const otherF = other ? units[other].faction : undefined;
        const ids = allowed(t);
        const facs = [...new Set(ids.map((id) => units[id].faction))].sort();
        const ok = (f: string) => !otherF || canFace(f, otherF);
        // keep the pick eligible
        if (!pick[t] || !ok(units[pick[t]!].faction)) pick[t] = ids.find((id) => ok(units[id].faction));
        const curF = pick[t] ? units[pick[t]!].faction : "";
        const fallback = t === 1 ? lay.team1 : lay.team2;
        if (!ids.length) return `<div class="tcol ${mine === t ? "mine" : ""}"><b>Team ${t}</b><div class="muted">${fallback.short ?? ""} ${fallback.faction ?? ""} (no roster data)</div><button data-mine="${t}">${mine === t ? "✓ I'm on this team" : "I'm on this team"}</button></div>`;
        return `<div class="tcol ${mine === t ? "mine" : ""}"><b>Team ${t}</b>
          <label>Faction <select data-fac="${t}">${facs.map((f) => `<option value="${f}" ${f === curF ? "selected" : ""} ${ok(f) ? "" : "disabled"}>${f} · ${units[ids.find((id) => units[id].faction === f)!].factionName ?? ""}${ok(f) ? "" : " (same alliance)"}</option>`).join("")}</select></label>
          <label>Unit <select data-unit="${t}">${ids.filter((id) => units[id].faction === curF).map((id) => `<option value="${id}" ${id === pick[t] ? "selected" : ""}>${[units[id].type, units[id].name].filter(Boolean).join(" · ")}${id === lay.defaultUnits?.[t] ? " (default)" : ""}</option>`).join("")}</select></label>
          <button data-mine="${t}" class="${mine === t ? "primary" : ""}">${mine === t ? "✓ I'm on this team" : "I'm on this team"}</button></div>`;
      };
      $("nTeams").innerHTML = `<div class="tpick">${side(1)}${side(2)}</div><div class="row" style="margin-top:8px"><button id="nGo" class="primary">Start: ${pick[mine] ? units[pick[mine]!].faction : "team " + mine} vs ${pick[mine === 1 ? 2 : 1] ? units[pick[mine === 1 ? 2 : 1]!].faction : "enemy"}</button></div>`;
      $("nTeams").querySelectorAll<HTMLSelectElement>("[data-fac]").forEach((sel) =>
        sel.addEventListener("change", () => {
          const t = +sel.dataset.fac! as 1 | 2;
          const ids = allowed(t).filter((id) => units[id].faction === sel.value);
          pick[t] = ids.find((id) => id === lay.defaultUnits?.[t]) ?? ids.find((id) => /CombinedArms/i.test(id)) ?? ids[0];
          render();
        }),
      );
      $("nTeams").querySelectorAll<HTMLSelectElement>("[data-unit]").forEach((sel) =>
        sel.addEventListener("change", () => ((pick[+sel.dataset.unit! as 1 | 2] = sel.value), render())),
      );
      $("nTeams").querySelectorAll<HTMLButtonElement>("[data-mine]").forEach((b) => b.addEventListener("click", () => ((mine = +b.dataset.mine! as 1 | 2), render())));
      $("nGo").addEventListener("click", async () => {
        const now = new Date();
        const s: Session = {
          id: uid(),
          name: `${lay.name} · ${now.toLocaleDateString()} ${now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`,
          layer: lay.rawName,
          myTeam: mine,
          myUnit: pick[mine],
          enemyUnit: pick[mine === 1 ? 2 : 1],
          marks: [],
          slotStates: {},
          startWall: null,
          offset: 0,
          created: Date.now(),
          updated: Date.now(),
        };
        closeDialog();
        await openSession(s);
        save();
        toast("Press Start when the match clock starts");
      });
    };
    render();
  };
  $("nCancel").onclick = () => (session ? closeDialog() : sessionsDialog());
}

// ---------------- interaction ----------------
function setTool(t: Tool) {
  tool = t;
  document.querySelectorAll<HTMLButtonElement>("#tools [data-tool]").forEach((b) => b.classList.toggle("active", b.dataset.tool === t));
  $("map").classList.toggle("painting", t === "paint");
  if (t !== "vehicle") pendingVeh = null;
  if (t === "select") map.dragging.enable();
  else map.dragging.disable(); // left button places marks / paints; right-drag pans
  drawPaint();
  if (t === "paint") paintPanel();
  else if ($("panel").querySelector("#pR")) closePanel();
}

function placeMark(x: number, y: number, heading?: number, forceNew = false) {
  if (!session || tool === "select" || tool === "paint") return;
  const t = Math.floor(currentT());
  // stacking: a click close to a recent mark of the same type adds to it instead of piling up icons
  if (!forceNew && !STATIC_TYPES.has(tool)) {
    const here = map.latLngToContainerPoint(ll(x, y));
    let best: Mark | null = null;
    let bd = Infinity;
    for (const m of session.marks) {
      if (m.type !== tool || m.t > t || t - m.t > cfg().stackTime || (m.end != null && m.end <= t)) continue;
      if (tool === "vehicle" && pendingVeh && m.veh && m.veh !== pendingVeh) continue;
      const d = here.distanceTo(map.latLngToContainerPoint(ll(m.x, m.y)));
      if (d < cfg().stackRadius && d < bd) {
        bd = d;
        best = m;
      }
    }
    if (best) {
      best.count = Math.min(20, best.count + 1);
      best.t = t;
      if (heading != null) {
        best.heading = heading;
        if (best.speed === 0) best.speed = undefined;
      }
      commit();
      select(best.id);
      toast(`Stacked: ${best.type === "vehicle" ? "×" : ""}${best.count} (Alt+click for a separate mark)`);
      return;
    }
  }
  const m: Mark = { id: uid(), type: tool, x, y, t, count: 1 };
  if (tool === "cleared") m.r = Math.round(visAt(x, y));
  if (heading != null && !NO_HEADING.has(tool)) m.heading = heading;
  if ((tool === "emplacement" || tool === "radio") && !showFob) $("btnFob").click();
  if (tool === "vehicle" && pendingVeh) {
    m.veh = pendingVeh;
    m.vclass = vehLookup(pendingVeh)?.vehType;
  }
  session.marks.push(m);
  commit();
  select(m.id);
}

// ---- radial mark menu: in select mode a click on the map opens it at the cursor ----
const MENU_COLORS: Record<string, string> = { seen: "#e5484d", sound: "#f5a524", death: "#a855f7", vehicle: "#5cd0ff", fob: "#1f9d55", cleared: "#3b82f6" };
let menuPin: L.CircleMarker | null = null;

function createMark(type: MarkType, x: number, y: number, o: { count?: number; heading?: number; veh?: string; kind?: Mark["kind"] } = {}) {
  if (!session) return;
  const m: Mark = { id: uid(), type, x, y, t: Math.floor(currentT()), count: o.count ?? 1 };
  if (type === "cleared") m.r = 75;
  if (o.heading != null) m.heading = o.heading;
  if (o.kind) m.kind = o.kind;
  if (type === "cleared") m.r = Math.round(visAt(x, y));
  if (o.veh) {
    m.veh = o.veh;
    m.vclass = vehLookup(o.veh)?.vehType;
  }
  if ((type === "emplacement" || type === "radio") && !showFob) $("btnFob").click();
  session.marks.push(m);
  commit();
  select(m.id);
}

function headingLevel(done: (heading?: number) => void): RLevel {
  return {
    title: "Heading",
    items: DIRS.map(([n, a]) => ({ label: n, angle: (a * 180) / Math.PI + 90, action: () => done(a) })),
    center: { label: "?", title: "Direction unknown", action: () => done(undefined) },
  };
}

function countLevel(type: MarkType, x: number, y: number): RLevel {
  return {
    title: type === "seen" ? "How many seen" : "How many heard",
    items: [1, 2, 3, 4, 5, 6, 8, 10].map((n) => ({
      label: String(n),
      color: MENU_COLORS[type],
      children: () => headingLevel((h) => createMark(type, x, y, { count: n, heading: h })),
    })),
  };
}

function markMenu(x: number, y: number): RLevel {
  const vehs = [...enemyVehicles().values()].slice(0, 10);
  return {
    items: [
      { label: "Seen", color: MENU_COLORS.seen, children: () => countLevel("seen", x, y) },
      { label: "Heard", color: MENU_COLORS.sound, children: () => countLevel("sound", x, y) },
      { label: "Death", color: MENU_COLORS.death, title: "Teammate killed here", action: () => createMark("death", x, y) },
      {
        label: "Vehicle",
        color: MENU_COLORS.vehicle,
        children: () => ({
          title: enemyUnit()?.name ?? "Enemy vehicle",
          items: [
            ...vehs.map((v) => ({
              label: v.type.length > 16 ? v.type.slice(0, 15) + "…" : v.type,
              title: v.type,
              color: MENU_COLORS.vehicle,
              children: () => headingLevel((h) => createMark("vehicle", x, y, { veh: v.rawType, heading: h })),
            })),
            { label: "Other", color: "#7d8796", children: () => headingLevel((h) => createMark("vehicle", x, y, { heading: h })) },
          ],
        }),
      },
      {
        label: "FOB",
        color: MENU_COLORS.fob,
        children: () => ({
          title: "Enemy FOB",
          items: [
            { label: "Rally", color: "#d9a400", action: () => createMark("rally", x, y) },
            { label: "HAB", color: MENU_COLORS.fob, action: () => createMark("hab", x, y) },
            { label: "Emplacement", color: "#9c7a3c", action: () => createMark("emplacement", x, y) },
            { label: "Radio", color: "#3ce66e", action: () => createMark("radio", x, y) },
          ],
        }),
      },
      { label: "Cleared", color: MENU_COLORS.cleared, title: "We checked here: nobody", action: () => createMark("cleared", x, y) },
      {
        label: "Friendly",
        color: "#2f81f7",
        title: "Ours: a squad (clears what it can see), or a FOB / emplacement to watch",
        children: () => ({
          title: "Ours",
          items: [
            {
              label: "Squad",
              color: "#2f81f7",
              children: () => ({ title: "How many of us", items: [1, 2, 3, 4, 5, 6, 8, 9].map((n) => ({ label: String(n), color: "#2f81f7", action: () => createMark("friendly", x, y, { count: n, kind: "squad" }) })) }),
            },
            { label: "Our FOB", color: "#2f81f7", action: () => createMark("friendly", x, y, { kind: "fob" }) },
            { label: "Our emplacement", color: "#2f81f7", action: () => createMark("friendly", x, y, { kind: "emplacement" }) },
          ],
        }),
      },
    ],
  };
}

// ---------------- attack surfaces: weak sides of our FOB, openings on theirs ----------------
const surfLayer = L.layerGroup().addTo(map);
function computeSurfaces() {
  surfaces.clear();
  if (!session || !field || !grid || !layer) return;
  const t = currentT();
  const live = session.marks.filter((m) => m.t <= t && (m.end == null || m.end > t));
  const squads = live.filter((m) => m.type === "friendly" && (m.kind ?? "squad") === "squad");
  const ourMain = layer.slots.find((s) => s.team === session!.myTeam);
  for (const m of live) {
    if (m.type === "friendly" && m.kind === "fob") {
      const defenders = [
        { x: m.x, y: m.y, r: 30 },
        ...live.filter((d) => d.type === "friendly" && d.kind === "emplacement").map((d) => ({ x: d.x, y: d.y, r: 60 })),
        ...squads.map((d) => ({ x: d.x, y: d.y, r: visAt(d.x, d.y) })),
      ];
      surfaces.set(m.id, attackSurfaces({ mode: "defend", x: m.x, y: m.y, field, grid, cover: coverAt, defenders }));
    } else if (m.type === "radio" || m.type === "hab") {
      const defenders = live.filter((d) => d.type === "emplacement" && Math.hypot(d.x - m.x, d.y - m.y) < 500).map((d) => ({ x: d.x, y: d.y, r: 60 }));
      const friends = [...squads.map((d) => ({ x: d.x, y: d.y })), ...(ourMain ? [{ x: ourMain.x, y: ourMain.y }] : [])];
      surfaces.set(m.id, attackSurfaces({ mode: "attack", x: m.x, y: m.y, field, grid, cover: coverAt, defenders, friends }));
    }
  }
}
function drawSurfaces() {
  surfLayer.clearLayers();
  if (!showSurf || !session) return;
  for (const [id, ws] of surfaces) {
    const m = session.marks.find((x) => x.id === id);
    if (!m) continue;
    const defend = m.type === "friendly";
    const col = defend ? "#ff4d6d" : "#3ce66e";
    const half = Math.PI / 16;
    for (const wd of ws) {
      if (wd.score < 0.45) continue;
      const pts: L.LatLng[] = [];
      for (let k = 0; k <= 6; k++) {
        const a = wd.angle - half + (2 * half * k) / 6;
        pts.push(ll(m.x + Math.cos(a) * 130, m.y + Math.sin(a) * 130));
      }
      for (let k = 6; k >= 0; k--) {
        const a = wd.angle - half + (2 * half * k) / 6;
        pts.push(ll(m.x + Math.cos(a) * 380, m.y + Math.sin(a) * 380));
      }
      surfLayer.addLayer(L.polygon(pts, { color: col, weight: 1, opacity: 0.4 + 0.5 * wd.score, fillColor: col, fillOpacity: 0.12 + 0.4 * (wd.score - 0.45), interactive: false }));
    }
    // arrows for the top two approaches
    const top = [...ws].sort((a, b) => b.score - a.score).slice(0, 2);
    for (const wd of top) {
      const ax = m.x + Math.cos(wd.angle) * 520;
      const ay = m.y + Math.sin(wd.angle) * 520;
      const bx = m.x + Math.cos(wd.angle) * 170;
      const by = m.y + Math.sin(wd.angle) * 170;
      surfLayer.addLayer(L.polyline([ll(ax, ay), ll(bx, by)], { color: col, weight: 3, dashArray: "10 6", interactive: false }));
      const hx = Math.cos(wd.angle + Math.PI);
      const hy = Math.sin(wd.angle + Math.PI);
      const side = (s: number) => ll(bx - hx * 40 + -hy * s * 22, by - hy * 40 + hx * s * 22);
      surfLayer.addLayer(L.polyline([side(1), ll(bx, by), side(-1)], { color: col, weight: 3, interactive: false }));
    }
  }
}
function surfaceText(id: string, defend: boolean): string {
  const ws = surfaces.get(id);
  if (!ws) return "";
  const top = [...ws].sort((a, b) => b.score - a.score).slice(0, 3).filter((w) => w.score > 0.45);
  const why = (w: Wedge) =>
    [w.conceal > 0.5 ? "covered approach" : w.conceal < 0.2 ? "open ground" : "some cover", defend ? `${w.pressure.toFixed(1)} enemies that side` : w.pressure > 0.6 ? "close to our squads" : "long walk for us", w.coverage < 0.25 ? (defend ? "nothing of ours watching" : "nothing of theirs watching") : w.coverage > 0.7 ? "well watched" : "partly watched"].join(", ");
  return `<div class="muted" style="margin-top:8px">${defend ? "Likely attack surfaces" : "Attack openings for us"}</div><ul class="surf">${top.map((w) => `<li><b>${wedgeName(w.angle)}</b>: ${why(w)}</li>`).join("")}</ul>`;
}

// ---------------- map editor: past HABs/FOBs/rallies and favoured/avoided zones, per layer ----------------
const intelLayer = L.layerGroup().addTo(map);
const INTEL_LABEL: Record<IntelType, string> = { hab: "HAB", fob: "FOB", rally: "Rally", hot: "Hot zone", cold: "Avoided zone" };
const enemyOf = () => (session?.myTeam === 1 ? 2 : 1) as 1 | 2;
const teamName = (t: 1 | 2) => {
  const id = session ? (t === session.myTeam ? session.myUnit : session.enemyUnit) : undefined;
  return (id && units[id]?.faction) || (t === 1 ? layer?.team1.short : layer?.team2.short) || `Team ${t}`;
};

/** What the model gets from the editor: only the current enemy's entries, scaled by the weight setting. */
function priorIntel(): PriorIntel | undefined {
  if (!applyIntel || !session || !intel.items.length) return undefined;
  const k = Math.max(0, cfg().intelWeight);
  if (k <= 0) return undefined;
  const en = enemyOf();
  const mine = intel.items.filter((i) => i.team === en);
  return {
    bases: mine.filter((i) => i.type === "hab" || i.type === "fob" || i.type === "rally").map((i) => ({ x: i.x, y: i.y, w: k * (i.type === "rally" ? 0.4 : i.type === "hab" ? 0.8 : 1) })),
    zones: mine.filter((i) => i.type === "hot" || i.type === "cold").map((i) => ({ x: i.x, y: i.y, r: i.r ?? 200, s: (i.type === "cold" ? -1 : 1) * Math.min(k, 1.5) * (i.s ?? 1) * (i.type === "cold" ? 0.9 : 1) })),
  };
}

function saveIntel() {
  if (!session) return;
  store.saveIntelSoon(session.layer, intel);
  drawIntel();
  refresh();
  if (editor && !intelSel) editorPanel();
}

function drawIntel() {
  intelLayer.clearLayers();
  if (!session || !(showIntel || editor)) return;
  const en = enemyOf();
  for (const it of intel.items) {
    const theirs = it.team === en;
    const col = theirs ? "#ff8a3d" : "#5aa2ff";
    const dim = !editor && !theirs; // our own side's entries don't affect this match
    if (it.type === "hot" || it.type === "cold") {
      const c = L.circle(ll(it.x, it.y), {
        radius: it.r ?? 200,
        color: it.type === "hot" ? "#ff4d6d" : "#8b98a8",
        weight: intelSel === it.id ? 3 : 1.5,
        dashArray: it.type === "cold" ? "6 6" : undefined,
        fillOpacity: dim ? 0.03 : it.type === "hot" ? 0.1 : 0.14,
        fillColor: it.type === "hot" ? "#ff4d6d" : "#3a4350",
        opacity: dim ? 0.35 : 0.9,
        interactive: editor,
      });
      if (editor) c.on("click", (e) => (L.DomEvent.stopPropagation(e), intelPanel(it.id)));
      intelLayer.addLayer(c);
    }
    const lbl = it.type === "hot" ? "+" : it.type === "cold" ? "−" : it.type === "fob" ? "F" : it.type === "hab" ? "H" : "R";
    const mk = L.marker(ll(it.x, it.y), {
      draggable: editor,
      interactive: editor,
      icon: L.divIcon({ className: "", html: `<div class="intel ${it.type}${dim ? " dim" : ""}${intelSel === it.id ? " sel" : ""}" style="--c:${col}">${lbl}</div>`, iconSize: [18, 18], iconAnchor: [9, 9] }),
      title: `Past ${INTEL_LABEL[it.type]} · ${teamName(it.team)}${it.note ? " · " + it.note : ""}`,
    });
    if (editor) {
      mk.on("click", (e) => (L.DomEvent.stopPropagation(e), intelPanel(it.id)));
      mk.on("dragend", () => {
        suppressClick = performance.now();
        const p = xy(mk.getLatLng());
        it.x = Math.round(p.x);
        it.y = Math.round(p.y);
        saveIntel();
      });
    }
    intelLayer.addLayer(mk);
  }
}

function addIntel(type: IntelType, team: 1 | 2, x: number, y: number) {
  const it: IntelItem = { id: uid(), type, team, x: Math.round(x), y: Math.round(y) };
  if (type === "hot" || type === "cold") {
    it.r = 200;
    it.s = 1;
  }
  intel.items.push(it);
  intelSel = null;
  saveIntel();
  toast(`Added past ${INTEL_LABEL[type]} (${teamName(team)})`);
}

function intelMenu(x: number, y: number): RLevel {
  const en = enemyOf();
  const teams = (type: IntelType) => (): RLevel => ({
    title: `Whose ${INTEL_LABEL[type]}?`,
    items: [en, (3 - en) as 1 | 2].map((t) => ({ label: `${teamName(t)}${t === en ? " (enemy now)" : ""}`, color: t === en ? "#ff8a3d" : "#5aa2ff", action: () => addIntel(type, t, x, y) })),
  });
  return {
    title: "Map editor",
    items: [
      { label: "Past HAB", color: "#ff8a3d", children: teams("hab") },
      { label: "Past FOB", color: "#ffb02e", children: teams("fob") },
      { label: "Past rally", color: "#e0a050", children: teams("rally") },
      { label: "Hot zone", title: "They spend a lot of time here", color: "#ff4d6d", children: teams("hot") },
      { label: "Avoided", title: "They rarely go here", color: "#8b98a8", children: teams("cold") },
    ],
  };
}

function editorPanel() {
  if (!session || !layer) return;
  const en = enemyOf();
  const count = (t: 1 | 2, f: (i: IntelItem) => boolean) => intel.items.filter((i) => i.team === t && f(i)).length;
  const base = (i: IntelItem) => i.type === "hab" || i.type === "fob" || i.type === "rally";
  const zone = (i: IntelItem) => !base(i);
  openPanel(`<h3>Map editor · ${layer.name}</h3>
    <p class="muted">Click the map to add past HABs, FOBs, rallies, and zones a team favours or avoids. Drag to move, click to edit. Saved for this layer and used in every match you run on it.</p>
    <table class="kv">
      <tr><td></td><td>bases</td><td>zones</td></tr>
      <tr><td>${teamName(en)} (enemy now)</td><td>${count(en, base)}</td><td>${count(en, zone)}</td></tr>
      <tr><td>${teamName((3 - en) as 1 | 2)}</td><td>${count((3 - en) as 1 | 2, base)}</td><td>${count((3 - en) as 1 | 2, zone)}</td></tr>
    </table>
    <label><input type="checkbox" id="eApply" ${applyIntel ? "checked" : ""}> Apply to the model</label>
    <label>Strength <input id="eW" type="range" min="0" max="2" step="0.1" value="${cfg().intelWeight}"><span>${cfg().intelWeight.toFixed(1)}</span></label>
    <p class="muted">Only the enemy team's entries count in a match, so entries for both factions are worth keeping: sides swap between matches.</p>
    <div class="row"><button id="eDone" class="primary">Done (Y)</button></div>`);
  $("eApply").addEventListener("change", (e) => setApplyIntel((e.target as HTMLInputElement).checked));
  $("eW").addEventListener("input", (e) => {
    const v = +(e.target as HTMLInputElement).value;
    session!.config = { ...(session!.config ?? {}), intelWeight: v };
    save();
    (e.target as HTMLInputElement).nextElementSibling!.textContent = v.toFixed(1);
    refresh();
  });
  $("eDone").addEventListener("click", () => setEditor(false));
}

function intelPanel(id: string) {
  const it = intel.items.find((i) => i.id === id);
  if (!it || !session) return;
  intelSel = id;
  drawIntel();
  const zone = it.type === "hot" || it.type === "cold";
  openPanel(`<h3>Past ${INTEL_LABEL[it.type]}</h3>
    <label>Type <select id="iType">${(Object.keys(INTEL_LABEL) as IntelType[]).map((t) => `<option value="${t}" ${t === it.type ? "selected" : ""}>${INTEL_LABEL[t]}</option>`).join("")}</select></label>
    <label>Team <select id="iTeam">${([1, 2] as const).map((t) => `<option value="${t}" ${t === it.team ? "selected" : ""}>${teamName(t)}${t === enemyOf() ? " (enemy now)" : ""}</option>`).join("")}</select></label>
    ${zone ? `<label>Radius m <input id="iR" type="range" min="50" max="600" step="25" value="${it.r ?? 200}"><span>${it.r ?? 200}</span></label>
    <label>Strength <input id="iS" type="range" min="0.1" max="${it.type === "hot" ? 3 : 1}" step="0.1" value="${it.s ?? 1}"><span>${(it.s ?? 1).toFixed(1)}</span></label>` : ""}
    <label>Note <input id="iNote" value="${(it.note ?? "").replace(/"/g, "&quot;")}"></label>
    <div class="row"><button id="iDel">Delete</button><button id="iBack">Back</button></div>`);
  const upd = () => saveIntel();
  $("iType").addEventListener("change", (e) => {
    it.type = (e.target as HTMLSelectElement).value as IntelType;
    if ((it.type === "hot" || it.type === "cold") && it.r == null) (it.r = 200), (it.s = 1);
    if (it.type === "cold" && (it.s ?? 1) > 1) it.s = 1;
    upd();
    intelPanel(id);
  });
  $("iTeam").addEventListener("change", (e) => ((it.team = +(e.target as HTMLSelectElement).value as 1 | 2), upd()));
  $("iR")?.addEventListener("input", (e) => {
    it.r = +(e.target as HTMLInputElement).value;
    (e.target as HTMLInputElement).nextElementSibling!.textContent = String(it.r);
    upd();
  });
  $("iS")?.addEventListener("input", (e) => {
    it.s = +(e.target as HTMLInputElement).value;
    (e.target as HTMLInputElement).nextElementSibling!.textContent = it.s.toFixed(1);
    upd();
  });
  $("iNote").addEventListener("change", (e) => ((it.note = (e.target as HTMLInputElement).value || undefined), upd()));
  $("iDel").addEventListener("click", () => {
    intel.items = intel.items.filter((i) => i.id !== id);
    intelSel = null;
    saveIntel();
    editorPanel();
  });
  $("iBack").addEventListener("click", () => {
    intelSel = null;
    drawIntel();
    editorPanel();
  });
}

function setApplyIntel(on: boolean) {
  applyIntel = on;
  localStorage.setItem("squadprob:applyIntel", on ? "1" : "0");
  refresh();
}

function setEditor(on: boolean) {
  if (!session) return;
  editor = on;
  intelSel = null;
  document.body.classList.toggle("editing", on);
  $("btnEditor").classList.toggle("active", on);
  if (on) {
    setTool("select");
    select(null);
    editorPanel();
  } else closePanel();
  drawIntel();
}

map.on("click", (e: L.LeafletMouseEvent) => {
  if (editor && session) {
    if (performance.now() - suppressClick < 300) return;
    if (radialOpen()) return closeRadial();
    if (radialJustClosed()) return;
    const p = xy(e.latlng);
    if (intelSel) {
      intelSel = null;
      drawIntel();
      editorPanel();
    }
    openRadial(map.getContainer(), e.containerPoint.x, e.containerPoint.y, intelMenu(p.x, p.y), () => undefined);
    return;
  }
  if (tool !== "select" || !session) return;
  if (performance.now() - suppressClick < 300) return; // the tail of a mark drag
  if (radialOpen()) return closeRadial();
  if (radialJustClosed()) return;
  if (selected) select(null);
  const p = xy(e.latlng);
  menuPin?.remove();
  menuPin = L.circleMarker(e.latlng, { radius: 5, color: "#fff", weight: 2, fillColor: "#000", fillOpacity: 0.6, interactive: false }).addTo(map);
  openRadial(map.getContainer(), e.containerPoint.x, e.containerPoint.y, markMenu(p.x, p.y), () => {
    menuPin?.remove();
    menuPin = null;
  });
});
map.on("movestart zoomstart", () => closeRadial());

// ---- mark placement with drag-for-direction, right-drag pan, shift-drag heading on existing marks ----
let placing: { x: number; y: number; px: L.Point; alt: boolean; mark?: Mark } | null = null;
const preview = L.polyline([], { color: "#ffffff", weight: 3, dashArray: "6 4", interactive: false });
const MIN_DRAG_PX = 12;

function startHeadingDrag(m: Mark, e: L.LeafletMouseEvent) {
  placing = { x: m.x, y: m.y, px: map.latLngToContainerPoint(ll(m.x, m.y)), alt: false, mark: m };
  preview.setLatLngs([ll(m.x, m.y), e.latlng]).addTo(map);
}

map.on("mousedown", (e: L.LeafletMouseEvent) => {
  const oe = e.originalEvent;
  if (oe.button !== 0 || tool === "select" || tool === "paint") return;
  const p = xy(e.latlng);
  placing = { x: p.x, y: p.y, px: e.containerPoint, alt: oe.altKey };
  preview.setLatLngs([e.latlng, e.latlng]).addTo(map);
});
map.on("mousemove", (e: L.LeafletMouseEvent) => {
  if (!placing) return;
  preview.setLatLngs(placing.px.distanceTo(e.containerPoint) >= MIN_DRAG_PX ? [ll(placing.x, placing.y), e.latlng] : []);
});
function finishPlacing(e: { containerPoint: L.Point; latlng: L.LatLng }) {
  if (!placing) return;
  const pl = placing;
  placing = null;
  preview.remove();
  const dragged = pl.px.distanceTo(e.containerPoint) >= MIN_DRAG_PX;
  const q = xy(e.latlng);
  const heading = dragged ? Math.atan2(q.y - pl.y, q.x - pl.x) : undefined;
  if (pl.mark) {
    if (heading != null) {
      pl.mark.heading = heading;
      if (pl.mark.speed === 0) pl.mark.speed = undefined;
      commit();
      select(pl.mark.id);
    } else drawMarks();
    return;
  }
  placeMark(pl.x, pl.y, heading, pl.alt);
}
map.on("mouseup", (e: L.LeafletMouseEvent) => finishPlacing(e));
window.addEventListener("mouseup", (e) => {
  if (placing && e.button === 0) finishPlacing({ containerPoint: map.mouseEventToContainerPoint(e), latlng: map.mouseEventToLatLng(e) });
});

// right-button drag pans the map in every tool
{
  const el = $("map");
  let rp: { x: number; y: number } | null = null;
  el.addEventListener("contextmenu", (e) => e.preventDefault());
  el.addEventListener("mousedown", (e) => {
    if (e.button === 2) rp = { x: e.clientX, y: e.clientY };
  });
  window.addEventListener("mousemove", (e) => {
    if (!rp) return;
    map.panBy([rp.x - e.clientX, rp.y - e.clientY], { animate: false });
    rp = { x: e.clientX, y: e.clientY };
  });
  window.addEventListener("mouseup", (e) => {
    if (e.button === 2) rp = null;
  });
}

// painting
let painting = false;
function paintAt(latlng: L.LatLng) {
  if (!meta) return;
  const p = xy(latlng);
  const cx = (p.x / meta.width) * PAINT_RES;
  const cy = (p.y / meta.height) * PAINT_RES;
  const rx = (paintRadius / meta.width) * PAINT_RES;
  const ry = (paintRadius / meta.height) * PAINT_RES;
  for (let j = Math.max(0, Math.floor(cy - ry)); j <= Math.min(PAINT_RES - 1, Math.ceil(cy + ry)); j++)
    for (let i = Math.max(0, Math.floor(cx - rx)); i <= Math.min(PAINT_RES - 1, Math.ceil(cx + rx)); i++) {
      const dx = (i + 0.5 - cx) / rx;
      const dy = (j + 0.5 - cy) / ry;
      if (dx * dx + dy * dy <= 1) paint[j * PAINT_RES + i] = paintBrush;
    }
}
map.on("mousedown", (e: L.LeafletMouseEvent) => {
  if (tool !== "paint" || e.originalEvent.button !== 0) return;
  painting = true;
  paintAt(e.latlng);
  drawPaint();
});
let lastPaintDraw = 0;
map.on("mousemove", (e: L.LeafletMouseEvent) => {
  const p = xy(e.latlng);
  if (painting) {
    paintAt(e.latlng);
    if (performance.now() - lastPaintDraw > 50) {
      drawPaint();
      lastPaintDraw = performance.now();
    }
  }
  if (meta && p.x >= 0 && p.y >= 0 && p.x <= meta.width && p.y <= meta.height) {
    let s = `${gridRef(p.x, p.y)}`;
    if (field && grid) {
      // expected enemies within 100 m
      const r = 100;
      let sum = 0;
      const { w, h, cell, expected } = field;
      for (let j = Math.max(0, Math.floor((p.y - r) / cell)); j <= Math.min(h - 1, Math.floor((p.y + r) / cell)); j++)
        for (let i = Math.max(0, Math.floor((p.x - r) / cell)); i <= Math.min(w - 1, Math.floor((p.x + r) / cell)); i++)
          if (Math.hypot((i + 0.5) * cell - p.x, (j + 0.5) * cell - p.y) <= r) sum += expected[j * w + i];
      s += ` · ~${sum.toFixed(1)} enemies within 100 m`;
      if (heights && meta.heightmap) {
        const u = Math.min(meta.heightmap.w - 1, Math.floor((p.x / meta.width) * meta.heightmap.w));
        const v = Math.min(meta.heightmap.h - 1, Math.floor((p.y / meta.height) * meta.heightmap.h));
        s += ` · ${heights[v * meta.heightmap.w + u].toFixed(0)} m`;
      }
    }
    $("hover").textContent = s;
  }
});
function endPaint() {
  if (!painting) return;
  painting = false;
  paintChanged();
}
map.on("mouseup", endPaint);
document.addEventListener("mouseup", endPaint);

let paintSaveTimer: number | undefined;
function paintChanged() {
  drawPaint();
  terrainChanged();
  refresh();
  window.clearTimeout(paintSaveTimer);
  const v = layer?.variant;
  paintSaveTimer = window.setTimeout(() => v && store.savePaint(v, paint).catch(() => toast("Paint saved locally only")), 600);
}
function terrainChanged() {
  if (grid && meta && layer) updateTerrain(grid, meta, heights, combinePaint(paint, autoWater), layer.border, cfg());
}

// timeline
slider.addEventListener("input", () => {
  live = false;
  $("btnLive").classList.remove("on");
  refresh();
});
$("btnLive").onclick = () => {
  live = !live;
  $("btnLive").classList.toggle("on", live);
  updateSliderRange();
  refresh();
};
$("btnPlay").onclick = () => {
  playing = !playing;
  $("btnPlay").textContent = playing ? "❚❚" : "▶";
  if (playing) {
    live = false;
    $("btnLive").classList.remove("on");
  }
};
setInterval(() => {
  if (playing) {
    const v = Math.min(+slider.max, +slider.value + 10);
    slider.value = String(v);
    if (v >= +slider.max) $("btnPlay").click();
    refresh();
  }
}, 250);

// clock
function updateStartBtn() {
  const running = session?.startWall != null;
  $("btnStart").textContent = running ? "Stop clock" : "Start";
  $("btnStart").classList.toggle("primary", !running);
}
$("btnStart").onclick = () => {
  if (!session) return;
  if (session.startWall == null) {
    if (session.offset === 0 || confirm(`Resume the clock from ${fmt(session.offset)}? (Cancel restarts at 00:00)`)) {
      session.startWall = Date.now();
    } else {
      session.startWall = Date.now();
      session.offset = 0;
    }
  } else {
    session.offset = matchNow();
    session.startWall = null;
  }
  live = true;
  $("btnLive").classList.add("on");
  updateStartBtn();
  save();
  refreshAll();
};
$<HTMLInputElement>("clockSet").addEventListener("keydown", (e) => {
  if (e.key !== "Enter" || !session) return;
  const inp = e.target as HTMLInputElement;
  const v = parseClock(inp.value);
  if (v == null) return toast("Use mm:ss");
  if (session.startWall == null) session.startWall = Date.now();
  session.offset = v - (Date.now() - session.startWall) / 1000;
  inp.value = "";
  inp.blur();
  updateStartBtn();
  save();
  refreshAll();
  toast(`Clock synced to ${fmt(v)}`);
});
setInterval(() => {
  if (!session) return;
  $("clockNow").textContent = fmt(matchNow());
  if (live) {
    updateSliderRange();
    drawTicks();
    refresh();
  }
}, 1000);

// toolbar
document.querySelectorAll<HTMLButtonElement>("#tools [data-tool]").forEach((b) => b.addEventListener("click", () => setTool(b.dataset.tool as Tool)));
$("btnMode").onclick = () => {
  displayMode = displayMode === "relative" ? "count" : "relative";
  $("btnMode").firstChild!.textContent = displayMode === "relative" ? "%" : "#";
  refresh();
};
$("btnGrid").onclick = () => {
  showGrid = !showGrid;
  drawGrid();
};
$("btnTerrain").onclick = () => {
  // cycles: off → movement cost → ground cover → off
  if (!showTerrain && !showCover) showTerrain = true;
  else if (showTerrain) {
    showTerrain = false;
    showCover = true;
  } else showCover = false;
  $("btnTerrain").classList.toggle("active", showTerrain || showCover);
  refresh();
};
$("btnSessions").onclick = sessionsDialog;
$("btnVeh").onclick = () => {
  showVehicles = !showVehicles;
  $("btnVeh").classList.toggle("active", showVehicles);
  drawVehHeat();
};
$("btnHeat").onclick = () => {
  showHeat = !showHeat;
  $("btnHeat").classList.toggle("active", showHeat);
  drawHeat();
};
$("btnEditor").onclick = () => setEditor(!editor);
$("btnSurf").classList.toggle("active", showSurf);
$("btnSurf").onclick = () => {
  showSurf = !showSurf;
  localStorage.setItem("squadprob:showSurf", showSurf ? "1" : "0");
  $("btnSurf").classList.toggle("active", showSurf);
  drawSurfaces();
};
$("btnIntel").classList.toggle("active", showIntel);
$("btnIntel").onclick = () => {
  showIntel = !showIntel;
  localStorage.setItem("squadprob:showIntel", showIntel ? "1" : "0");
  $("btnIntel").classList.toggle("active", showIntel);
  drawIntel();
};
$("btnFob").onclick = () => {
  showFob = !showFob;
  $("btnFob").classList.toggle("active", showFob);
  drawVehHeat();
  drawMarks();
};
$("btnLanes").onclick = () => ($("panel").querySelector("#laneList") ? closePanel() : lanePanel());
$("btnRoster").onclick = () => ($("panel").querySelector("#rUnit") ? closePanel() : rosterPanel());
$("btnSettings").onclick = () => ($("panel").querySelector("#sReset") ? closePanel() : settingsPanel());

document.addEventListener("keydown", (e) => {
  const tgt = e.target as HTMLElement;
  if (tgt.tagName === "INPUT" || tgt.tagName === "SELECT" || tgt.tagName === "TEXTAREA") return;
  if (!$("dialog").classList.contains("hidden")) return;
  const k = e.key.toLowerCase();
  const map2: Record<string, Tool> = { s: "seen", h: "sound", d: "death", r: "rally", b: "hab", e: "emplacement", o: "radio", q: "friendly", c: "cleared", p: "paint", v: "vehicle" };
  if (k === "a") return $("panel").querySelector("#laneList") ? closePanel() : lanePanel();
  if (k === "f") return $("btnFob").click();
  if (k === "u") return $("panel").querySelector("#rUnit") ? closePanel() : rosterPanel();
  if (k === "x") return $("btnVeh").click();
  if (k === "i") return $("btnHeat").click();
  if (k === "y") return setEditor(!editor);
  if (k === "w") return $("btnSurf").click();
  if (k === "j") return $("btnIntel").click();
  if ((k === "+" || k === "=" || k === "-") && selected && session) {
    const m = session.marks.find((x) => x.id === selected);
    if (m && m.type !== "cleared") {
      m.count = Math.max(1, Math.min(20, m.count + (k === "-" ? -1 : 1)));
      commit();
      select(m.id);
    }
    return;
  }
  if (map2[k]) return setTool(map2[k]);
  if (k === "k" && selected) return startLink(selected);
  if (k === "escape") {
    if (linkFrom) {
      linkFrom = null;
      document.body.classList.remove("linking");
      return;
    }
    setTool("select");
    select(null);
    return;
  }
  if (k === "m") return $("btnMode").click();
  if (k === "g") return $("btnGrid").click();
  if (k === "t") return $("btnTerrain").click();
  if (k === "l") return $("btnLive").click();
  if (k === " ") {
    e.preventDefault();
    return $("btnPlay").click();
  }
  if ((k === "delete" || k === "backspace") && selected) return deleteMark(selected);
  if (/^[1-9]$/.test(k) && selected && session) {
    const m = session.marks.find((x) => x.id === selected);
    if (m && m.type !== "cleared") {
      m.count = +k;
      commit();
      select(m.id);
    }
  }
  if (k === "arrowleft" || k === "arrowright") {
    live = false;
    $("btnLive").classList.remove("on");
    slider.value = String(+slider.value + (k === "arrowleft" ? -15 : 15) * (e.shiftKey ? 4 : 1));
    refresh();
  }
});

// ---------------- boot ----------------
(async function boot() {
  try {
    index = await getJSON<IndexEntry[]>("data/index.json");
    units = await getJSON<Record<string, Unit>>("data/units.json").catch(() => ({}));
  } catch {
    dialog(`<h2>Map data missing</h2><p>Could not load data/index.json. Run tools/build_data.py.</p>`);
    return;
  }
  setTool("select");
  const last = localStorage.getItem("squadprob:lastId");
  if (last) {
    try {
      await openSession(await store.loadSession(last));
      return;
    } catch {
      const lc = store.localCurrent();
      if (lc) {
        await openSession(lc);
        return;
      }
    }
  }
  sessionsDialog();
})();

// expose for debugging
(window as unknown as { squadprob: unknown }).squadprob = { get session() { return session; }, get field() { return field; }, geodesic };
