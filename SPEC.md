# squadprob: enemy infantry probability map for Squad

Status: agreed spec v1 (2026-12-17). Owner: Adrian. Solo tool, not shared.

## 1. Purpose

A web app for the game *Squad* that I keep open on a second monitor during a match. I place marks by hand for enemy contacts (seen, heard, teammate killed, spawns, cleared areas). The app turns those marks, plus the map's terrain and objectives, into a probability heatmap of where enemy infantry is likely to be. A time slider lets me scrub backward and forward to see how that probability spreads and decays over the match.

There are no game APIs. Every input is manual.

## 2. Hosting and access

- URL: `https://squad.delicsouza.com`.
- Served from the homeserver through the existing cloudflared tunnel. It reuses the ingress slot that `games.delicsouza.com` used (localhost:5001). `games.service` was stopped on 2026-12-17. It still needs `sudo systemctl disable games.service`.
- Protected by Cloudflare Access, allowing only Adrian's email.
- Small backend on the homeserver for saving (see §8). The frontend is a static SPA.

## 3. Map data (merge the most complete sources)

| Data | Primary source | Fallback |
|---|---|---|
| Map list, layers, game modes | Squad Wiki pipeline `finished.json` (27 maps, 453 layers, Oct 2024) | None |
| Minimap images | Wiki pipeline `images/` (per layer) | squadmc-maps tiles (2020) |
| Mains, capture points, RAAS lanes, protection zones, world bounds (`mapTextureCorners`) | Wiki pipeline | None |
| Heightmaps | SquadCalc's heightmap PNGs, fetched once per map and cached locally (personal use only, non-commercial licence). Height = `(255 + r - b) * landscapeScale[2]` | squadmc-maps heightmaps (19 maps, 2020) |
| Water / no-go / slow areas | Painted by me in the app (§6) | None |

- An import script builds one normalized `maps/<mapId>.json` per map, plus `layers/<layer>.json` and image assets. The app only reads those normalized files.
- World coordinates are in metres, using UE units (cm) / 100 from the wiki data. All internal maths runs on a grid in metres.
- If a source is missing for a map, the app still works and drops that factor. For example, with no heightmap it ignores slope.

## 4. Match setup

1. Pick a map, then a layer (for example Harju RAAS v1), then my team. That sets which main belongs to the enemy.
2. The app loads the minimap, heightmap, saved paint for that map, capture points and lanes.
3. **Start** button: I press it when the in-game match clock starts. Match time T=0 is then synced to wall clock. I can also type the current match clock to resync at any point.
4. During the match I click capture points to set their state (active, ours, theirs, neutral). In RAAS this is how I tell the app which lane is live.

## 5. Marks

Each mark has a position, a match time (stamped automatically from the synced clock and editable), a type, a headcount (default 1) and an optional note.

| Type | Meaning | Default uncertainty |
|---|---|---|
| Seen | Enemy infantry seen | Gaussian, σ ≈ 25 m |
| Sound | Heard gunfire, footsteps or voices | Gaussian, σ ≈ 100 m |
| Teammate death | Placed on the teammate's spot. The shooter is somewhere around it | Ring, 50 to 300 m |
| HAB / Rally | Enemy spawn. Keeps emitting probability over time until I mark it destroyed | Source, emits at a set rate |
| Cleared (negative) | Area checked, nobody there | Polygon or circle that drains probability |

- Marks can be dragged, edited and deleted.
- I can optionally link marks into the same group. If I don't, the app auto-chains marks that are close in space and time (§7).

## 6. Terrain painting

- Brush tool on the map with layers for **water** (slow), **no-go** (impassable: cliffs, walls, out of bounds) and **slow** (dense forest, rubble).
- Paint is saved per map and reused in every match on that map, across layers.
- Brush size, eraser and opacity toggle.

## 7. Probability model

A grid over the map (about 10 m cells, adjusted for performance) holds an infantry density field that evolves over match time.

- **Sources:** each mark adds density shaped by its type and uncertainty at its timestamp. HAB/rally marks and the enemy main emit continuously.
- **Movement:** each step diffuses density outward at foot speed, between about 2 m/s (cautious) and about 5 m/s (sprint). Spreading is slower on steep slopes from the heightmap and on painted water or slow areas, and it stops at no-go cells and map borders.
- **Dynamic flow (drift):**
  - Toward the active and contested capture points, and along the live RAAS lane.
  - Along a group's inferred heading, taken from the sequence of linked or auto-chained marks (velocity estimate), and fading with time.
- **Negative info:** cleared areas multiply density down at that time. It then refills naturally from the surroundings.
- **Decay:** an old mark's influence spreads out until it is no longer informative.
- **Backward scrub:** the field is computed over the whole timeline. Scrubbing back shows the state at that time, using only marks up to that time. Recompute is incremental when a mark changes.
- **Display, toggleable:**
  - Relative likelihood (normalized hot and cold).
  - Expected headcount per area, using mark headcounts against an enemy team cap of about 50 (layer team size if known).
- Every parameter above (σ values, speeds, drift weights, decay) sits in one config object with sliders in a settings panel.

## 8. Saving

- **Map paint:** per map, stored on the homeserver backend.
- **Match sessions:** map, layer, team, marks, capture point states and clock sync. Saved on the homeserver, can be loaded and resumed later, and export or import as JSON.
- Autosave during a match. The browser keeps a local cache so a dropped connection loses nothing.

## 9. UI (second monitor, mouse and keyboard)

- Full-screen map (Leaflet with CRS.Simple), heatmap overlay, Squad grid overlay (A1-style keypads).
- Bottom: timeline slider with mark ticks, play/pause, a "now" button, and the match clock.
- Hotkeys for mark types (for example S seen, H sound, D death, R rally/HAB, C cleared). Click places the mark, then a small popover sets the headcount.
- Side panel: mark list, capture point states, paint tools, settings, save/load.

## 10. Out of scope for v1

- Multi-user sharing or live sync with a squad.
- Vehicles (infantry only).
- Automatic input from the game (screen reading, logs, APIs).

## 11. Build notes

- Repo: `adriandelicdesouza/squadprob`.
- Respect source licences. The wiki pipeline data and minimaps come from OWI assets, SquadCalc is non-commercial, and SquadMaps is AGPL (not used).
