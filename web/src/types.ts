export type MarkType = "seen" | "sound" | "death" | "rally" | "hab" | "cleared";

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
  end?: number; // match seconds when a spawn was destroyed
}

export type SlotState = "neutral" | "ours" | "enemy" | "active";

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
}

export interface VariantMeta {
  id: string;
  mapId: string;
  mapName: string;
  width: number;
  height: number;
  image: { file: string; source: string } | null;
  heightmap: { file: string; w: number; h: number; source: string } | null;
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
  headingK: number;
  objectiveK: number;
  habWeight: number;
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
  headingK: 1.5,
  objectiveK: 1.0,
  habWeight: 4,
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
};

export const PAINT_RES = 512;
export const PAINT = { none: 0, water: 1, nogo: 2, slow: 3 } as const;
