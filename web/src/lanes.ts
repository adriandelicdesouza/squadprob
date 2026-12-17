// Lane / flag inference and enemy objectives.
//
// A layer has a set of possible lanes (sequences of slots from team 1 main to team 2 main). Each slot is a
// cluster of candidate points; one of them is the real flag in a match. From the flags you have confirmed
// (and what past matches on this layer picked) we compute:
//   P(lane), P(point is the live flag), and the enemy's likely attack/defend objectives.
import type { Layer, Session, Slot, SlotState } from "./types";

export interface History {
  matches: number;
  laneCounts: Record<string, number>; // lane signature -> matches (this layer)
  pointCounts: Record<string, Record<string, number>>; // slotId -> point name -> matches (this layer)
  sightings: [number, number, number, number][]; // x, y, t, count (same variant, same enemy side)
  habs: [number, number][]; // enemy HAB / rally positions (same variant, same enemy side)
}

export const EMPTY_HISTORY: History = { matches: 0, laneCounts: {}, pointCounts: {}, sightings: [], habs: [] };

export interface LaneInfo {
  lanes: { name: string; slots: string[]; p: number; consistent: boolean }[];
  pointP: Map<string, number>; // `${slotId}|${pointKey}` -> probability it is a live flag this match
  slotP: Map<string, number>; // slotId -> probability the slot is on the live lane
  attractors: { x: number; y: number; w: number; role: "attack" | "defend"; slot: string; point: string; key: string }[];
  front: Map<string, number>; // slotId -> probability the slot is at the front line
  steps: Map<string, Set<number>>; // pointKey -> step numbers (1 = first flag out of our main) on possible lanes
  next: Set<string>; // pointKeys you can pick as the next step
  stepSlots: Map<number, Set<string>>; // picked step -> slot ids it may belong to
  implied: Map<string, { ours: number; enemy: number }>; // slotId -> P(owned) implied by flags you set further along the lane
}

/** One map location can sit in several clusters (and several steps); key it by name and position. */
export function pointKey(p: { name: string; x: number; y: number }) {
  return `${p.name}@${Math.round(p.x / 10)},${Math.round(p.y / 10)}`;
}

/** Slots of a lane between the mains, ordered from `team`'s side outward. */
export function midFrom(layer: Layer, slots: string[], team: number) {
  const byId = new Map(layer.slots.map((s) => [s.id, s]));
  const mid = slots.filter((id) => byId.get(id) && !byId.get(id)!.team);
  return team === 1 ? mid : [...mid].reverse();
}

const MAX_LANES = 300;

export function laneSignature(slots: string[]) {
  return slots.join(">");
}

/** Every candidate lane on the layer, ordered team 1 main → team 2 main. */
export function candidateLanes(layer: Layer): { name: string; slots: string[] }[] {
  const byId = new Map(layer.slots.map((s) => [s.id, s]));
  const m1 = layer.slots.find((s) => s.team === 1);
  const m2 = layer.slots.find((s) => s.team === 2);
  if (layer.lanes.length) {
    return layer.lanes.map((l) => {
      const seq = l.slots.filter((id) => byId.has(id));
      if (m1 && seq[0] !== m1.id) seq.unshift(m1.id);
      if (m2 && seq[seq.length - 1] !== m2.id) seq.push(m2.id);
      return { name: l.name, slots: seq };
    });
  }
  // graph layers: enumerate forward paths along the edges
  if (m1 && m2 && layer.edges.length > 1) {
    const adj = new Map<string, string[]>();
    for (const [a, b] of layer.edges) {
      const A = byId.get(a);
      const B = byId.get(b);
      if (!A || !B) continue;
      const [lo, hi] = A.order <= B.order ? [a, b] : [b, a];
      (adj.get(lo) ?? adj.set(lo, []).get(lo)!).push(hi);
    }
    const out: { name: string; slots: string[] }[] = [];
    const walk = (cur: string, path: string[]) => {
      if (out.length >= MAX_LANES) return;
      if (cur === m2.id) {
        out.push({ name: `Path ${out.length + 1}`, slots: path });
        return;
      }
      for (const n of adj.get(cur) ?? []) if (!path.includes(n)) walk(n, [...path, n]);
    };
    walk(m1.id, [m1.id]);
    if (out.length) return out;
  }
  // linear layers (AAS, Invasion): one lane through every slot in order
  const seq = [...layer.slots].sort((a, b) => a.order - b.order).map((s) => s.id);
  return [{ name: "Line", slots: seq }];
}

function stateOf(s: Session, id: string): SlotState {
  return s.slotStates[id] ?? "neutral";
}

export function inferLanes(layer: Layer, session: Session, hist: History = EMPTY_HISTORY): LaneInfo {
  const lanes = candidateLanes(layer);
  const byId = new Map(layer.slots.map((s) => [s.id, s]));
  const chain = session.chain ?? [];
  const known = layer.slots.filter((s) => !s.team && stateOf(session, s.id) !== "neutral").map((s) => s.id);
  // A point can sit in several alternative clusters (Fallujah's Askari Hill is in both step-2
  // clusters). Setting its state marks all of them, but a lane only runs through one: known
  // clusters that share a point and a state form a group, and a lane needs just one of each group.
  const knownGroups: string[][] = [];
  for (const id of known) {
    const s = byId.get(id)!;
    const keys = new Set(s.points.map((p) => pointKey(p)));
    const pin = session.slotPoint?.[id];
    const g = knownGroups.find((grp) =>
      grp.some((o) => {
        const so = byId.get(o)!;
        if (stateOf(session, o) !== stateOf(session, id)) return false;
        const po = session.slotPoint?.[o];
        // pinned to points: same point; otherwise any shared point
        if (pin && po) return pin === po;
        return so.points.some((p) => keys.has(pointKey(p)));
      }),
    );
    if (g) g.push(id);
    else knownGroups.push([id]);
  }
  const excluded = new Set(
    layer.slots.filter((s) => !s.team && s.points.length && (session.pointExcluded?.[s.id]?.length ?? 0) >= s.points.length).map((s) => s.id),
  );

  // P(lane) ∝ prior(history) × [lane contains every confirmed slot and no excluded slot]
  const totalHist = Object.values(hist.laneCounts).reduce((a, b) => a + b, 0);
  const scored = lanes.map((l) => {
    const set = new Set(l.slots);
    const ours = midFrom(layer, l.slots, session.myTeam);
    const chainOk = chain.every((key, k) => !!ours[k] && byId.get(ours[k])!.points.some((p) => pointKey(p) === key));
    const consistent = chainOk && knownGroups.every((g) => g.some((k) => set.has(k))) && !l.slots.some((k) => excluded.has(k));
    const prior = (1 + (hist.laneCounts[laneSignature(l.slots)] ?? 0)) / (lanes.length + totalHist);
    return { ...l, consistent, w: consistent ? prior : 0 };
  });
  let Z = scored.reduce((a, l) => a + l.w, 0);
  if (Z <= 0) {
    // contradictory input: fall back to how many confirmed slots each lane explains
    for (const l of scored) {
      const set = new Set(l.slots);
      l.w = 1e-3 + knownGroups.filter((g) => g.some((k) => set.has(k))).length;
    }
    Z = scored.reduce((a, l) => a + l.w, 0);
  }
  const outLanes = scored.map((l) => ({ name: l.name, slots: l.slots, p: l.w / Z, consistent: l.consistent }));

  const slotP = new Map<string, number>();
  for (const l of outLanes) for (const id of l.slots) slotP.set(id, (slotP.get(id) ?? 0) + l.p);

  // stepped picking: which steps each location can be, which slots each picked step maps to,
  // and which locations can be picked next
  // ownership is monotone along a lane: a flag you hold means every flag behind it (toward your
  // main) is yours too; an enemy flag means everything behind it on their side is theirs; the
  // active flag splits the two
  const implied = new Map<string, { ours: number; enemy: number }>();
  for (const l of outLanes) {
    if (l.p < 1e-3 || !l.consistent) continue;
    const ours = midFrom(layer, l.slots, session.myTeam);
    let lastOurs = -1;
    let firstEnemy = ours.length;
    ours.forEach((id, k) => {
      const st = stateOf(session, id);
      if (st === "ours" || st === "active") lastOurs = Math.max(lastOurs, st === "active" ? k - 1 : k);
      if (st === "enemy" || st === "active") firstEnemy = Math.min(firstEnemy, st === "active" ? k + 1 : k);
    });
    ours.forEach((id, k) => {
      const e = implied.get(id) ?? { ours: 0, enemy: 0 };
      if (k <= lastOurs) e.ours += l.p;
      if (k >= firstEnemy) e.enemy += l.p;
      implied.set(id, e);
    });
  }
  const steps = new Map<string, Set<number>>();
  const next = new Set<string>();
  const stepSlots = new Map<number, Set<string>>();
  const chosenPt = new Map<string, string>(); // slotId -> pointKey implied by the chain
  for (const l of outLanes) {
    if (l.p < 1e-3 || !l.consistent) continue;
    const ours = midFrom(layer, l.slots, session.myTeam);
    ours.forEach((id, k) => {
      // once a point of a cluster is confirmed (any state, or picked as a step), the cluster's other
      // points are out of this match; points you ruled out are out too
      const sl = byId.get(id)!;
      const pin = session.slotPoint?.[id];
      const ex = new Set(session.pointExcluded?.[id] ?? []);
      for (const p of sl.points) {
        const key = pointKey(p);
        const pinnedElsewhere = pin && pin !== key && !(pin === p.name && !sl.points.some((q) => q !== p && q.name === p.name));
        const chainElsewhere = k < chain.length && sl.points.some((q) => pointKey(q) === chain[k]) && chain[k] !== key;
        if (pinnedElsewhere || chainElsewhere || ex.has(p.name)) continue;
        if (!steps.has(key)) steps.set(key, new Set());
        steps.get(key)!.add(k + 1);
        if (k === chain.length) next.add(key);
        if (k < chain.length && key === chain[k]) {
          chosenPt.set(id, key);
          if (!stepSlots.has(k + 1)) stepSlots.set(k + 1, new Set());
          stepSlots.get(k + 1)!.add(id);
        }
      }
    });
  }

  // which point inside a cluster is live: confirmed point, else history frequency, else uniform
  const pointP = new Map<string, number>();
  for (const s of layer.slots) {
    const ps = slotP.get(s.id) ?? 0;
    const chosen = session.slotPoint?.[s.id] ?? chosenPt.get(s.id);
    const counts = hist.pointCounts[s.id] ?? {};
    const tot = s.points.reduce((a, p) => a + 1 + (counts[p.name] ?? 0), 0);
    const ex = new Set(session.pointExcluded?.[s.id] ?? []);
    const tot2 = s.points.reduce((a, p) => a + (ex.has(p.name) ? 0 : 1 + (counts[p.name] ?? 0)), 0) || tot;
    for (const p of s.points) {
      // names can repeat inside a cluster (two "Foot Hills"), so match by position key; old saves used names
      const isChosen = chosen === pointKey(p) || (chosen === p.name && !s.points.some((q) => q !== p && q.name === p.name));
      const within = chosen ? (isChosen ? 1 : 0) : ex.has(p.name) ? 0 : (1 + (counts[p.name] ?? 0)) / tot2;
      pointP.set(`${s.id}|${pointKey(p)}`, ps * within);
    }
  }

  // front line per lane hypothesis. Ownership is monotone along the lane: team 1 holds a prefix,
  // team 2 a suffix. Confirmed states pin it; unknown fronts default to the middle.
  const me = session.myTeam;
  const enemy: 1 | 2 = me === 1 ? 2 : 1;
  const front = new Map<string, number>();
  const att = new Map<string, { attack: number; defend: number }>();
  for (const l of outLanes) {
    if (l.p <= 1e-4) continue;
    const mid = l.slots.filter((id) => !byId.get(id)!.team);
    if (!mid.length) continue;
    const owner = (id: string): 1 | 2 | 0 | -1 => {
      const st = stateOf(session, id);
      if (st === "ours") return me;
      if (st === "enemy") return enemy;
      if (st === "active") return -1; // contested
      return 0;
    };
    // last team-1 index and first team-2 index from what is known
    let last1 = -1;
    let first2 = mid.length;
    let contested = -1;
    mid.forEach((id, i) => {
      const o = owner(id);
      if (o === 1) last1 = Math.max(last1, i);
      if (o === 2) first2 = Math.min(first2, i);
      if (o === -1 && contested < 0) contested = i;
    });
    // front weights over slot indices. Contested flags pin it; otherwise the front lies in the
    // unknown gap between the two sides' held flags, most likely near the middle of the lane.
    const fw = new Map<number, number>();
    if (contested >= 0) fw.set(contested, 1);
    else {
      let a = last1 + 1;
      let b = first2 - 1;
      if (a > b) {
        // no gap (sides adjacent or contradictory): the boundary flags themselves
        a = Math.min(Math.max(last1, 0), mid.length - 1);
        b = Math.min(Math.max(first2, 0), mid.length - 1);
        if (a > b) [a, b] = [b, a];
      }
      const centre = Math.min(b, Math.max(a, (mid.length - 1) / 2));
      let z = 0;
      for (let i = a; i <= b; i++) {
        const v = Math.exp(-((i - centre) ** 2) / (2 * 0.7 * 0.7));
        fw.set(i, v);
        z += v;
      }
      for (const [i, v] of fw) fw.set(i, v / z);
    }
    for (const [i, v] of fw) front.set(mid[i], (front.get(mid[i]) ?? 0) + l.p * v);
    // enemy attacks the front slot(s) and defends the slot behind them on their side
    const dir = enemy === 1 ? -1 : 1; // index step toward the enemy's own main
    for (const [i, v] of fw) {
      const a = att.get(mid[i]) ?? { attack: 0, defend: 0 };
      a.attack += l.p * v;
      att.set(mid[i], a);
      const j = i + dir;
      if (j >= 0 && j < mid.length && !fw.has(j)) {
        const d = att.get(mid[j]) ?? { attack: 0, defend: 0 };
        d.defend += 0.5 * l.p * v;
        att.set(mid[j], d);
      }
    }
  }

  const attractors: LaneInfo["attractors"] = [];
  for (const [id, a] of att) {
    const s = byId.get(id)!;
    for (const p of s.points) {
      const pp = pointP.get(`${id}|${pointKey(p)}`) ?? 0;
      const sp = slotP.get(id) || 1;
      const within = pp / sp;
      if (a.attack * within > 0.02) attractors.push({ x: p.x, y: p.y, w: a.attack * within, role: "attack", slot: id, point: p.name, key: pointKey(p) });
      if (a.defend * within > 0.02) attractors.push({ x: p.x, y: p.y, w: a.defend * within, role: "defend", slot: id, point: p.name, key: pointKey(p) });
    }
  }
  return { lanes: outLanes.sort((a, b) => b.p - a.p), pointP, slotP, attractors, front, steps, next, stepSlots, implied };
}

/** Points sorted by how likely they are a live flag (for the UI). */
export function slotLabel(s: Slot) {
  return s.points.length === 1 ? s.points[0].name : `${s.points.length} options`;
}
