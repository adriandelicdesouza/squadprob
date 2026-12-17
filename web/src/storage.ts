import { MapIntel, PAINT_RES, Session } from "./types";

async function j<T>(res: Response): Promise<T> {
  if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
  return res.json() as Promise<T>;
}

// ---- paint: run-length encoded Uint8Array, base64 ----

export function encodePaint(p: Uint8Array): string {
  const out: number[] = [];
  let i = 0;
  while (i < p.length) {
    const v = p[i];
    let n = 1;
    while (i + n < p.length && p[i + n] === v && n < 65535) n++;
    out.push(v, n & 255, n >> 8);
    i += n;
  }
  let s = "";
  const bytes = new Uint8Array(out);
  for (let k = 0; k < bytes.length; k += 8192) s += String.fromCharCode(...bytes.subarray(k, k + 8192));
  return btoa(s);
}

export function decodePaint(b64: string): Uint8Array {
  const bin = atob(b64);
  const p = new Uint8Array(PAINT_RES * PAINT_RES);
  let o = 0;
  for (let k = 0; k + 2 < bin.length; k += 3) {
    const v = bin.charCodeAt(k);
    const n = bin.charCodeAt(k + 1) | (bin.charCodeAt(k + 2) << 8);
    p.fill(v, o, Math.min(p.length, o + n));
    o += n;
  }
  return p;
}

const LS = "squadprob:";

export async function loadPaint(variant: string): Promise<Uint8Array> {
  try {
    const r = await j<{ data: string }>(await fetch(`api/paint/${encodeURIComponent(variant)}`));
    if (r.data) return decodePaint(r.data);
  } catch {
    const ls = localStorage.getItem(LS + "paint:" + variant);
    if (ls) return decodePaint(ls);
  }
  return new Uint8Array(PAINT_RES * PAINT_RES);
}

export async function savePaint(variant: string, p: Uint8Array) {
  const data = encodePaint(p);
  localStorage.setItem(LS + "paint:" + variant, data);
  await fetch(`api/paint/${encodeURIComponent(variant)}`, {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ data }),
  });
}

export interface SessionSummary {
  id: string;
  name: string;
  layer: string;
  updated: number;
  marks: number;
}

export async function listSessions(): Promise<SessionSummary[]> {
  try {
    return await j<SessionSummary[]>(await fetch("api/sessions"));
  } catch {
    const s = localStorage.getItem(LS + "current");
    if (!s) return [];
    const x = JSON.parse(s) as Session;
    return [{ id: x.id, name: x.name, layer: x.layer, updated: x.updated, marks: x.marks.length }];
  }
}

export async function loadSession(id: string): Promise<Session> {
  try {
    return await j<Session>(await fetch(`api/sessions/${encodeURIComponent(id)}`));
  } catch (e) {
    const s = localStorage.getItem(LS + "current");
    if (s && (JSON.parse(s) as Session).id === id) return JSON.parse(s);
    throw e;
  }
}

let saveTimer: number | undefined;
export let lastSaveOk = true;

export function saveSessionSoon(s: Session, onDone?: (ok: boolean) => void) {
  s.updated = Date.now();
  localStorage.setItem(LS + "current", JSON.stringify(s));
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(async () => {
    try {
      const r = await fetch(`api/sessions/${encodeURIComponent(s.id)}`, {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(s),
      });
      lastSaveOk = r.ok;
    } catch {
      lastSaveOk = false;
    }
    onDone?.(lastSaveOk);
  }, 800);
}

export async function deleteSession(id: string) {
  await fetch(`api/sessions/${encodeURIComponent(id)}`, { method: "DELETE" });
}

export function localCurrent(): Session | null {
  const s = localStorage.getItem(LS + "current");
  return s ? (JSON.parse(s) as Session) : null;
}

// ---- map editor entries, one file per layer ----
export async function loadIntel(layer: string): Promise<MapIntel> {
  try {
    const r = await j<MapIntel>(await fetch(`api/mapintel/${encodeURIComponent(layer)}`));
    if (Array.isArray(r.items)) return r;
  } catch {
    const ls = localStorage.getItem(LS + "intel:" + layer);
    if (ls) return JSON.parse(ls) as MapIntel;
  }
  return { items: [] };
}

let intelTimer: number | undefined;
export function saveIntelSoon(layer: string, intel: MapIntel) {
  localStorage.setItem(LS + "intel:" + layer, JSON.stringify(intel));
  window.clearTimeout(intelTimer);
  intelTimer = window.setTimeout(() => {
    fetch(`api/mapintel/${encodeURIComponent(layer)}`, {
      method: "PUT",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(intel),
    }).catch(() => undefined);
  }, 600);
}
