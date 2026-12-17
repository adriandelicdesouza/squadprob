export type MarkType = "seen" | "sound" | "death" | "rally" | "hab" | "cleared" | "vehicle" | "emplacement" | "radio" | "friendly";

export interface Mark {
  id: string;
  type: MarkType;
  x: number; // metres, local to the minimap (east)
  y: number; // metres, local to the minimap (south)
  t: number; // match seconds
  count: number; // headcount (ignored for cleared)
  group?: string; // manual group; empty = auto-chain
  note?: string;
  r?: number; // radius for cleared areas (m)
  end?: number; // match seconds when a spawn / vehicle was destroyed
  heading?: number; // radians, 0 = east, +pi/2 = south (screen down); undefined = unknown
  speed?: number; // m/s when moving along heading; 0 = holding position
  veh?: string; // vehicle rawType (vehicle marks)
  vclass?: string; // vehicle class (MBT, IFV, APC, ...)
  dismounts?: number; // infantry that got out of / are carried by this vehicle
  kind?: "squad" | "fob" | "emplacement"; // friendly marks: what of ours is here
  kills?: { t: number; n: number }[]; // enemy marks: how many of this group we killed, and when
  solo?: boolean; // never auto-link this mark with others: a separate group
  cover?: "hidden" | "blown"; // friendly marks: does the enemy know this position (unset = undiscovered)
  since?: number; // friendly marks: match time the position was last moved (staleness counts from here)
}

export interface Vehicle {
  type: string;
  rawType: string;
  icon: string;
  count: number;
  delay: number; // minutes before first spawn
  respawn: number; // minutes
  vehType: string;
  seats: number;
  amphibious: boolean;
  atgm: boolean;
  tickets: number | null;
  singleUse: boolean;
}

export interface Unit {
  id: string;
  faction: string;
  factionName: string;
  name: string;
  type: string;
  vehicles: Vehicle[];
}

// neutral = unknown; present = confirmed in this layer but not capped by anyone
export type SlotState = "neutral" | "ours" | "enemy" | "active" | "present";

export interface Session {
  id: string;
  name: string;
  layer: string; // rawName
  myTeam: 1 | 2;
  marks: Mark[];
  slotStates: Record<string, SlotState>;
  // clock: matchTime = (Date.now() - startWall) / 1000 + offset
  startWall: number | null;
  offset: number;
  created: number;
  updated: number;
  config?: Partial<ModelConfig>;
  enemyUnit?: string;
  myUnit?: string; // your faction + unit type for this match
  slotPoint?: Record<string, string>; // slotId -> confirmed live point name
  chain?: string[]; // stepped picks: pointKey of flag 1, 2, ... counted from our main
  pointExcluded?: Record<string, string[]>; // slotId -> point names known NOT to be live
  slotExcluded?: Record<string, boolean>; // derived: every point of the slot excluded
  summary?: { lane?: string; points: Record<string, string> }; // fed to the history baseline
}

export interface Point {
  name: string;
  x: number;
  y: number;
  r: number;
}

export interface Slot {
  id: string;
  order: number;
  team: 1 | 2 | null;
  name: string;
  x: number;
  y: number;
  points: Point[];
}

export interface Layer {
  rawName: string;
  name: string;
  gamemode: string;
  version: string;
  variant: string;
  team1: { faction?: string; short?: string; tickets?: number; playerPercent?: number };
  team2: { faction?: string; short?: string; tickets?: number; playerPercent?: number };
  slots: Slot[];
  edges: [string, string][];
  lanes: { name: string; slots: string[] }[];
  protectionZones: { team: number; x: number; y: number; r: number }[];
  border?: [number, number][];
  units?: Record<string, string[]>;
  defaultUnits?: Record<string, string>;
}

export interface VariantMeta {
  id: string;
  mapId: string;
  mapName: string;
  width: number;
  height: number;
  image: { file: string; source: string } | null;
  heightmap: { file: string; w: number; h: number; source: string } | null;
  fobExclusion?: number; // min distance between two FOBs of one team (m)
}

export interface IndexEntry {
  mapId: string;
  mapName: string;
  variants: {
    id: string;
    minimap: string;
    hasImage: boolean;
    hasHeightmap: boolean;
    layers: { rawName: string; name: string; gamemode: string }[];
  }[];
}

export interface ModelConfig {
  speed: number; // mean drift speed of spread (m/s)
  maxSpeed: number; // sprint cap (m/s)
  sigmaSeen: number;
  sigmaSound: number;
  ringMin: number;
  ringMax: number;
  infoSeen: number; // seconds until a mark's influence fades (e-fold)
  infoSound: number;
  infoDeath: number;
  infoFloor: number; // share of a contact that stays on the map as presence once its detail has faded
  spreadSat: number; // s: spread slows after this long (squads settle on objectives rather than random-walk)
  headingK: number;
  objectiveK: number;
  habWeight: number;
  fobBuildRadius: number; // deployables and HABs must be within this of a FOB radio (m)
  rallyWeight: number;
  mainWeight: number;
  spawnHorizon: number; // seconds of emission history kept
  clearedRefill: number; // seconds to refill a cleared area (e-fold)
  enemyCount: number;
  slopeLimit: number; // gradient at which movement is ~0
  waterFactor: number;
  slowFactor: number;
  chainTime: number; // auto-chain max gap (s)
  chainSpeed: number; // auto-chain max implied speed (m/s)
  movingSpeed: number; // infantry speed along a manual heading (m/s)
  vehInfo: number; // vehicle sighting fades after (s)
  vehSlopeLimit: number;
  vehSlowFactor: number;
  stackRadius: number; // px on screen: clicking this close to a recent same-type mark stacks onto it
  stackTime: number; // s
  historyWeight: number; // how much past matches shape the background prior (0..1)
  visField: number; // how far you can see/clear around you in open ground (m)
  visForest: number; // ... in forest
  visUrban: number; // ... in built-up areas
  threatLimit: number;
  staleTau: number;
  intelWeight: number; // how strongly map-editor entries shape the priors // seconds until an undiscovered friendly position is probably found // expected enemies near a friendly position that make it unsafe
  routeK: number; // how strongly infantry keeps to the likely cap route (0 = ignore, 1 = only along it)
  routeSigma: number; // half-width of the route corridor (m)
}

export const DEFAULT_CONFIG: ModelConfig = {
  speed: 1.6,
  maxSpeed: 5,
  sigmaSeen: 25,
  sigmaSound: 100,
  ringMin: 50,
  ringMax: 300,
  infoSeen: 240,
  infoSound: 180,
  infoDeath: 200,
  infoFloor: 0.35,
  spreadSat: 240,
  headingK: 1.5,
  objectiveK: 1.0,
  habWeight: 4,
  fobBuildRadius: 150,
  rallyWeight: 2,
  mainWeight: 3,
  spawnHorizon: 300,
  clearedRefill: 90,
  enemyCount: 50,
  slopeLimit: 1.0,
  waterFactor: 0.35,
  slowFactor: 0.55,
  chainTime: 180,
  chainSpeed: 4,
  movingSpeed: 2.5,
  vehInfo: 240,
  vehSlopeLimit: 0.6,
  vehSlowFactor: 0.4,
  stackRadius: 18,
  stackTime: 90,
  historyWeight: 0.5,
  visField: 150,
  visForest: 50,
  visUrban: 40,
  threatLimit: 1,
  staleTau: 300,
  intelWeight: 1,
  routeK: 0.6,
  routeSigma: 140,
};

/** Rough movement speeds per vehicle class (m/s): average cross-country pace, not top speed. */
export const VEH_SPEED: Record<string, number> = {
  MBT: 9, IFV: 10, APC: 11, MGS: 11, TD: 12, MSV: 10, RSV: 12, SPAA: 11, SPA: 9,
  MRAP: 13, LTV: 14, ULTV: 15, TRAN: 11, LOGI: 11,
  UH: 40, AH: 40, BOAT: 10,
};
export const VEH_AIR = new Set(["UH", "AH"]);

export const PAINT_RES = 512;
export const PAINT = { none: 0, water: 1, nogo: 2, slow: 3, land: 4 } as const;

// ---- map editor: what you know about a layer from past matches, kept per layer ----
export type IntelType = "hab" | "fob" | "rally" | "hot" | "cold";
export interface IntelItem {
  id: string;
  type: IntelType;
  team: 1 | 2; // whose HAB/FOB/rally, or whose troops favour (hot) or avoid (cold) the zone
  x: number;
  y: number;
  r?: number; // zones: radius in metres
  s?: number; // zones: strength (hot multiplies presence by 1+s, cold by 1-s)
  note?: string;
}
export interface MapIntel {
  items: IntelItem[];
}
