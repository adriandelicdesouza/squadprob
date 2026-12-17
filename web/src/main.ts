import L from "leaflet";
import "leaflet/dist/leaflet.css";
import "./style.css";
import { Context, evaluate, Field, geodesic, Grid, makeGrid, mergedConfig, updateTerrain, computeChains } from "./model";
import {
  DEFAULT_CONFIG, IndexEntry, Layer, Mark, MarkType, ModelConfig, PAINT, PAINT_RES, Session, SlotState, VariantMeta,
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
let paintBrush: 0 | 1 | 2 | 3 = PAINT.water;
let paintRadius = 40;

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const slider = $<HTMLInputElement>("slider");

// ---------------- map ----------------
const map = L.map("map", { crs: L.CRS.Simple, minZoom: -4, maxZoom: 4, zoomSnap: 0.25, zoomDelta: 0.5, attributionControl: false, zoomControl: false, doubleClickZoom: false });
L.control.zoom({ position: "topright" }).addTo(map);
const ll = (x: number, y: number) => L.latLng(-y, x);
const xy = (p: L.LatLng) => ({ x: p.lng, y: -p.lat });
let baseLayer: L.ImageOverlay | null = null;
const heatCanvas = document.createElement("canvas");
let heatLayer: L.ImageOverlay | null = null;
const paintCanvas = document.createElement("canvas");
paintCanvas.width = paintCanvas.height = PAINT_RES;
let paintLayer: L.ImageOverlay | null = null;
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
  grid = makeGrid(meta);
  updateTerrain(grid, meta, heights, paint, layer.border, cfg());
  setupMapLayers();
  $("sessionName").textContent = s.name;
  const myF = s.myTeam === 1 ? layer.team1 : layer.team2;
  const enF = s.myTeam === 1 ? layer.team2 : layer.team1;
  $("layerName").textContent = `${layer.name} · you: ${myF.short ?? "T" + s.myTeam} vs ${enF.short ?? "enemy"}${meta.heightmap ? "" : " · no heightmap"}`;
  live = true;
  selected = null;
  updateStartBtn();
  drawFlags();
  refreshAll();
  localStorage.setItem("squadprob:lastId", s.id);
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
  drawPaint();
  drawGrid();
  map.setMaxBounds(b.pad(0.25));
  map.fitBounds(b);
}

// ---------------- rendering ----------------
let renderQueued = false;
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
  drawTicks();
  refresh();
}

function currentT(): number {
  return live ? Math.max(0, matchNow()) : +slider.value;
}

function computeAndDraw() {
  if (!session || !layer || !grid || !meta) return;
  const ctx: Context = { grid, layer, session, cfg: cfg() };
  const t0 = performance.now();
  field = evaluate(ctx, currentT());
  const dt = performance.now() - t0;
  drawHeat();
  drawMarks();
  $("tLabel").textContent = fmt(currentT());
  $("tLabel").title = `model ${dt.toFixed(0)} ms`;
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
  if (showTerrain) {
    for (let c = 0; c < w * h; c++) {
      const f = grid.speedF[c];
      img.data[c * 4] = f <= 0 ? 0 : 255;
      img.data[c * 4 + 1] = Math.round(255 * f);
      img.data[c * 4 + 2] = f <= 0 ? 255 : 0;
      img.data[c * 4 + 3] = f >= 0.99 ? 0 : Math.round(200 * (1 - f) + 40);
    }
  } else {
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
      vals = new Float32Array(w * h);
      for (let c = 0; c < w * h; c++) vals[c] = Math.max(mi > 0 ? Math.min(1, si[c] / mi) : 0, mp > 0 ? 0.32 * Math.min(1, sp[c] / mp) : 0);
    } else {
      // enemies per hectare: 0..3 maps to full colour scale
      const sm = smooth(expected);
      const scale = 10000 / (cell * cell) / 3;
      vals = sm.map((v) => v * scale);
    }
    for (let c = 0; c < w * h; c++) {
      const v = Math.pow(Math.min(1, vals[c]), displayMode === "relative" ? 0.8 : 0.5);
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
  $("legend").innerHTML = showTerrain
    ? `<span class="muted">terrain: red = slow, blue = no-go</span>`
    : displayMode === "relative"
      ? `<span class="muted">cold</span><span class="bar"></span><span class="muted">hot (relative)</span>`
      : `<span class="muted">0</span><span class="bar"></span><span class="muted">3+/ha · ${field.total.toFixed(0)} total</span>`;
}

function drawPaint() {
  const c2 = paintCanvas.getContext("2d")!;
  const img = c2.createImageData(PAINT_RES, PAINT_RES);
  const col: Record<number, [number, number, number, number]> = {
    1: [40, 120, 255, 170],
    2: [0, 0, 0, 220],
    3: [60, 160, 60, 150],
  };
  for (let i = 0; i < paint.length; i++) {
    const c = col[paint[i]];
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
  flagLayer.clearLayers();
  if (!layer || !session) return;
  const states = session.slotStates;
  const pos = new Map(layer.slots.map((s) => [s.id, s]));
  for (const [a, b] of layer.edges) {
    const A = pos.get(a);
    const B = pos.get(b);
    if (A && B) flagLayer.addLayer(L.polyline([ll(A.x, A.y), ll(B.x, B.y)], { color: "#ffffff", weight: 1.5, opacity: 0.35, dashArray: "4 6", interactive: false }));
  }
  for (const s of layer.slots) {
    if (s.team) {
      const mine = s.team === session.myTeam;
      flagLayer.addLayer(
        L.marker(ll(s.x, s.y), {
          icon: L.divIcon({ className: "", html: `<div class="flag main ${mine ? "ours" : "enemy"}">${mine ? "OUR" : "ENMY"}</div>`, iconSize: [34, 26], iconAnchor: [17, 13] }),
          interactive: false,
        }),
      );
      continue;
    }
    const st = states[s.id] ?? "neutral";
    // each point of a cluster gets its own marker; clicking any sets the whole slot
    for (const p of s.points) {
      const m = L.marker(ll(p.x, p.y), {
        icon: L.divIcon({
          className: "",
          html: `<div class="flag ${st}">${s.order}</div><div class="flag-label">${p.name}</div>`,
          iconSize: [26, 26],
          iconAnchor: [13, 13],
        }),
        title: `${p.name}: ${st} (click to cycle: active → enemy → ours → neutral)`,
        riseOnHover: true,
      });
      m.on("click", (e: L.LeafletMouseEvent) => {
        L.DomEvent.stopPropagation(e);
        if (tool === "paint") return;
        if (tool !== "select") {
          const q = xy(e.latlng);
          return placeMark(q.x, q.y);
        }
        const order: SlotState[] = ["neutral", "active", "enemy", "ours"];
        session!.slotStates[s.id] = order[(order.indexOf(st) + 1) % order.length];
        save();
        drawFlags();
        refresh();
      });
      flagLayer.addLayer(m);
    }
  }
}

const markMarkers = new Map<string, L.Marker | L.Circle>();
function drawMarks() {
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
      markLayer.addLayer(c);
      markMarkers.set(m.id, c);
      continue;
    }
    const dead = (m.type === "rally" || m.type === "hab") && m.end != null && m.end <= t;
    const label = m.type === "rally" ? "R" : m.type === "hab" ? "H" : m.count > 1 ? String(m.count) : "";
    const mk = L.marker(ll(m.x, m.y), {
      draggable: true,
      icon: L.divIcon({ className: "", html: `<div class="mk ${m.type}${dead ? " dead" : ""}${selected === m.id ? " sel" : ""}">${label}</div>`, iconSize: [22, 22], iconAnchor: [11, 11] }),
      title: `${m.type} @ ${fmt(m.t)}${m.note ? " · " + m.note : ""}`,
    });
    mk.on("click", (e) => {
      L.DomEvent.stopPropagation(e);
      select(m.id);
    });
    mk.on("dragend", () => {
      const p = xy(mk.getLatLng());
      m.x = p.x;
      m.y = p.y;
      save();
      refresh();
    });
    markLayer.addLayer(mk);
    markMarkers.set(m.id, mk);
  }
  // chains
  const chains = computeChains(vis, cfg());
  for (const m of vis) {
    const ch = chains.get(m.id);
    if (!ch) continue;
    const sp = Math.hypot(ch.vx, ch.vy);
    if (sp > 0.05 && (ch.superseded == null || ch.superseded > t)) {
      const len = Math.min(400, sp * 60);
      const ex = m.x + (ch.vx / sp) * len;
      const ey = m.y + (ch.vy / sp) * len;
      chainLayer.addLayer(L.polyline([ll(m.x, m.y), ll(ex, ey)], { color: "#ffffff", weight: 2, opacity: 0.7, dashArray: "2 6", interactive: false }));
    }
  }
  for (const a of vis)
    for (const b of vis) {
      const ch = chains.get(a.id);
      if (ch && ch.superseded === b.t && b.t > a.t && Math.hypot(b.x - a.x, b.y - a.y) <= 60 + cfg().chainSpeed * (b.t - a.t))
        chainLayer.addLayer(L.polyline([ll(a.x, a.y), ll(b.x, b.y)], { color: "#ffffff", weight: 1.5, opacity: 0.5, interactive: false }));
    }
}

function drawTicks() {
  if (!session) return;
  const max = +slider.max;
  const colors: Record<string, string> = { seen: "var(--seen)", sound: "var(--sound)", death: "var(--death)", rally: "var(--rally)", hab: "var(--hab)", cleared: "var(--cleared)" };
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

function select(id: string | null) {
  selected = id;
  drawMarks();
  if (!id || !session) return closePanel();
  const m = session.marks.find((x) => x.id === id);
  if (!m) return closePanel();
  const isSpawn = m.type === "rally" || m.type === "hab";
  openPanel(`
    <h3>${m.type.toUpperCase()} mark</h3>
    <div class="muted">${gridRef(m.x, m.y)}</div>
    <label>Type <select id="mType">${(["seen", "sound", "death", "rally", "hab", "cleared"] as MarkType[]).map((t) => `<option ${t === m.type ? "selected" : ""}>${t}</option>`).join("")}</select></label>
    <label>Time <input id="mT" value="${fmt(m.t)}" size="6"></label>
    ${m.type === "cleared" ? `<label>Radius m <input id="mR" type="number" min="10" max="500" value="${m.r ?? 75}"></label>` : isSpawn ? "" : `<label>Headcount <input id="mCount" type="number" min="1" max="20" value="${m.count}"></label>`}
    ${isSpawn ? `<label>Destroyed at <input id="mEnd" value="${m.end != null ? fmt(m.end) : ""}" placeholder="still up" size="6"></label><div class="row"><button id="mKill">Destroyed now</button></div>` : ""}
    ${!isSpawn && m.type !== "cleared" ? `<label>Group <input id="mGroup" value="${m.group ?? ""}" placeholder="auto" size="8" title="Marks with the same group name are chained as one squad"></label>` : ""}
    <label>Note <input id="mNote" value="${(m.note ?? "").replace(/"/g, "&quot;")}"></label>
    <div class="row"><button id="mDel">Delete (Del)</button><button id="mClose">Close</button></div>
    <p class="muted">Drag the mark on the map to move it. Number keys 1–9 set the headcount.</p>`);
  const on = (id: string, ev: string, fn: (e: Event) => void) => $(id)?.addEventListener(ev, fn);
  on("mType", "change", (e) => {
    m.type = (e.target as HTMLSelectElement).value as MarkType;
    commit();
    select(m.id);
  });
  on("mT", "change", (e) => {
    const v = parseClock((e.target as HTMLInputElement).value);
    if (v != null) m.t = v;
    commit();
  });
  on("mCount", "change", (e) => {
    m.count = Math.max(1, Math.min(20, +(e.target as HTMLInputElement).value || 1));
    commit();
  });
  on("mR", "change", (e) => {
    m.r = Math.max(10, Math.min(500, +(e.target as HTMLInputElement).value || 75));
    commit();
  });
  on("mEnd", "change", (e) => {
    const v = (e.target as HTMLInputElement).value.trim();
    m.end = v ? (parseClock(v) ?? undefined) : undefined;
    commit();
  });
  on("mKill", "click", () => {
    m.end = Math.round(live ? matchNow() : currentT());
    commit();
    select(m.id);
  });
  on("mGroup", "change", (e) => {
    m.group = (e.target as HTMLInputElement).value.trim() || undefined;
    commit();
  });
  on("mNote", "change", (e) => {
    m.note = (e.target as HTMLInputElement).value;
    commit();
  });
  on("mDel", "click", () => deleteMark(m.id));
  on("mClose", "click", () => select(null));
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
    <p class="muted">Saved for this map and reused in every match. Left-drag to paint.</p>
    <div class="row">
      ${[["water", PAINT.water], ["no-go", PAINT.nogo], ["slow", PAINT.slow], ["erase", PAINT.none]].map(([n, v]) => `<button class="pb ${paintBrush === v ? "primary" : ""}" data-v="${v}">${n}</button>`).join("")}
    </div>
    <label>Brush radius <input id="pR" type="range" min="10" max="200" value="${paintRadius}"><span id="pRv">${paintRadius} m</span></label>
    <div class="row"><button id="pClear">Clear all paint</button></div>
    <p class="muted">Water and slow slow movement down; no-go blocks it (walls, cliffs, deep water). Press T to see the combined movement cost.</p>`);
  $("panel").querySelectorAll<HTMLButtonElement>(".pb").forEach((b) =>
    b.addEventListener("click", () => {
      paintBrush = +b.dataset.v! as 0 | 1 | 2 | 3;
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
    ["chainSpeed", "Auto-chain max speed m/s", 1, 8, 0.5],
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

function newMatchDialog() {
  dialog(`
    <h2>New match</h2>
    <div class="grid2">
      <div><div class="muted">Map</div><select id="nMap" size="12">${index.map((m) => `<option value="${m.mapId}">${m.mapName}</option>`).join("")}</select></div>
      <div><div class="muted">Layer</div><select id="nLayer" size="12"></select></div>
    </div>
    <div style="margin-top:10px" class="muted">Your team</div>
    <div class="row" style="display:flex;gap:8px" id="nTeams"><button disabled>Pick a layer</button></div>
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
    const btn = (t: 1 | 2) => {
      const f = t === 1 ? lay.team1 : lay.team2;
      return `<button data-team="${t}" class="primary">Team ${t}: ${f.short ?? ""} ${f.faction ? "· " + f.faction : ""}</button>`;
    };
    $("nTeams").innerHTML = btn(1) + btn(2);
    $("nTeams").querySelectorAll<HTMLButtonElement>("[data-team]").forEach((b) =>
      b.addEventListener("click", async () => {
        const now = new Date();
        const s: Session = {
          id: uid(),
          name: `${lay.name} · ${now.toLocaleDateString()} ${now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`,
          layer: lay.rawName,
          myTeam: +b.dataset.team! as 1 | 2,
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
      }),
    );
  };
  $("nCancel").onclick = () => (session ? closeDialog() : sessionsDialog());
}

// ---------------- interaction ----------------
function setTool(t: Tool) {
  tool = t;
  document.querySelectorAll<HTMLButtonElement>("#tools [data-tool]").forEach((b) => b.classList.toggle("active", b.dataset.tool === t));
  $("map").classList.toggle("painting", t === "paint");
  if (t === "paint") {
    map.dragging.disable();
    paintPanel();
  } else {
    map.dragging.enable();
    if ($("panel").querySelector("#pR")) closePanel();
  }
}

function placeMark(x: number, y: number) {
  if (!session || tool === "select" || tool === "paint") return;
  const t = Math.floor(currentT());
  const m: Mark = { id: uid(), type: tool, x, y, t, count: 1 };
  if (tool === "cleared") m.r = 75;
  session.marks.push(m);
  commit();
  select(m.id);
}

map.on("click", (e: L.LeafletMouseEvent) => {
  if (tool === "paint") return;
  if (tool === "select") return select(null);
  const p = xy(e.latlng);
  placeMark(p.x, p.y);
});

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
  if (grid && meta && layer) updateTerrain(grid, meta, heights, paint, layer.border, cfg());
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
  showTerrain = !showTerrain;
  $("btnTerrain").classList.toggle("active", showTerrain);
  refresh();
};
$("btnSessions").onclick = sessionsDialog;
$("btnSettings").onclick = () => ($("panel").querySelector("#sReset") ? closePanel() : settingsPanel());

document.addEventListener("keydown", (e) => {
  const tgt = e.target as HTMLElement;
  if (tgt.tagName === "INPUT" || tgt.tagName === "SELECT" || tgt.tagName === "TEXTAREA") return;
  if (!$("dialog").classList.contains("hidden")) return;
  const k = e.key.toLowerCase();
  const map2: Record<string, Tool> = { s: "seen", h: "sound", d: "death", r: "rally", b: "hab", c: "cleared", p: "paint" };
  if (map2[k]) return setTool(map2[k]);
  if (k === "escape") {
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
