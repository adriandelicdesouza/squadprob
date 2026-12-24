# squadprob

An intelligence layer for *Squad*, kept open on a second monitor. You enter what you know as the
match goes (contacts, flags, spawns, your own units) and it shows where the enemy probably is now
and where they are likely to be next. Every input is manual: no screen capture, no game API.

`squadprob` (currently **v5.0.1**) is a native Windows app written in Rust. `v1`, the retired web version,
is preserved in the `v1.0.0` release, and `squad.delicsouza.com` now serves only the native app's
data endpoint (`/api/v2`).

## Disclaimer
- squadprob is a personal, non-commercial hobby project. It is not affiliated with, endorsed by or approved by
  Offworld Industries. *Squad* and its game data and art belong to Offworld Industries.
- It is a planning and learning aid. It is not intended to be used to gain an unfair advantage over other players.
- It never injects into, hooks, reads the memory of, or sends input to the game. Its estimates are guesses
  made from what you enter, community data and past matches, not live enemy positions.
- Reading the in-game map from a screen capture is only an idea for a private, personal build
  ([#281](https://github.com/adriandelicdesouza/squadprob/issues/281)). No release contains it, and it
  is not meant for public release.
- Nobody has confirmed that any use of squadprob is allowed. Following Squad's EULA and
  the rules of the server you play on is your own responsibility, and the software comes with no warranty.

## Start screen
Boot opens a **Welcome** screen with three modes and Settings: **Live Match** (the picker, then the match),
**Scenario Builder** (build a setup, save, duplicate and run it in Plan mode) and **Planning Tool** (a match
that opens with a plan already forked). The Scenario Builder chooses its map, layer, sides and units with the
same visual picker as Live. Squads, vehicles, FOBs, HABs, rallies and waves are placed by clicking on that map
and moved by dragging them; success flags are ticked from the layer's own flags, in the list or on the map.
Saved scenarios open without the homeserver, and saves and deletes made offline
are sent when it is back.

## Live mode & map features
- **Map-first layout**: the map fills the window; Contacts, Flags, Losses, Intel, View and Settings
  open as floating panels, mark tools sit at the bottom, and selecting a mark opens an editable card.
  `Ctrl+K` searches flags, marks, commands and grid squares (such as `C4-5`).
- **Picker**: searchable maps with thumbnails, layers grouped by game mode with a flag preview,
  then side, faction and unit per team. The last five combinations are one click away. Mouse or
  arrows / Enter / Esc.
- **Map styles & 3D view** (layers button on the map): Topographic (default), Topographic dark, or
  the game's own picture, in both 2D and 3D. The redraw is made in the app from the game's data:
  relief and contours from the 1 m heights, every tree and building at its place, roads read off the
  picture, and water with the picture's own shoreline (`crates/core/src/water/places.rs`, checked by
  `topocheck.rs`). In 3D, FOB and HAB marks also show attack-direction cones, and **Height ×** adjusts
  vertical exaggeration.
- **Squad-style map**: minimap, lettered 300 m grid with keypads, flags with their cluster logic
  (confirming a point rules out the rest of its cluster), mains and protection zones.
- **Marks**: seen, sound, teammate death, rally/HAB, FOB, vehicle, cleared (circle or polygon),
  friendly. Each gets a headcount, optional kit or vehicle type and a note; drag to move (preview
  only until release), drag while placing to give a heading, right-click for a radial menu.
- **Bearings**: for a call such as "contact, 245 from me", click the caller and type 245, or drag towards the
  enemy. Only ground on that line that the caller can see is shaded, more where enemies were already likely.
  Two calls within 90 s whose lines cross in view of both callers count as one enemy; the card splits them.
- **Heatmap and forecast**: the enemy presence field (terrain-aware spreading from marks and
  spawns, drift toward objectives along the inferred lane, cleared areas and your squads' eyes
  draining it) in relative likelihood or expected headcount. The timeline runs past "now", so
  scrubbing forward shows the forecast.
- **Smooth scrubbing**: the field is computed at 10 s steps on background threads, nearest to the
  cursor and to "now" first. Scrubbing blends cached frames and never waits; an edit only
  invalidates frames at or after the time it touches.
- **FOB spots**: learns where FOBs go from every saved match (yours and the enemy's, by side,
  objective and faction) and, with this match's contacts, emplacements and HABs, shades and ranks
  where the enemy FOB is now. The ▲ button on the map or "FOB spots" under the **Intel** tab; it reports how
  often its top spots were right for past matches. The enemy estimates use what it learned whether or not the
  layer is shown. Scenario runs, and Planning Tool matches whose clock was never started, teach it nothing.
- **Supply roads** (View or Intel panel, or `Ctrl+K`): colours the roads by how many of a side's logistics trips are
  likely to pass, from its main to its marked FOBs, or to the likely FOB spots while none is marked. It rings
  the up to three best places to stop them, each with its share of the trips, when the first truck can get
  there and how long your units need. Switch it to **Our trucks** to see where ours are easiest to catch. The
  shares come from simulated trips by road (`crates/core/src/supply.rs`), so they are estimates. Helicopters
  are not counted, and spots stay 300 m outside the mains' protection zones.
- **Search areas for hidden FOBs** (View panel): once an enemy HAB is marked whose FOB is unknown, shades where
  its radio can be.
- **Routes** (U, or the route button on the map): click waypoints and the route follows the roads (or
  cross-country on foot). When the route tool is armed, a floating **Route** card opens beside the tool column
  where you can pick **Drive** or **Foot**, choose **Fastest**, **Balanced** or **Stealth** (or tune the
  **Avoid visibility** slider) to detour behind terrain and buildings using the 3D scene's exposure field,
  adjust **Look range**, and toggle seen-from shading. The line is coloured by the chance that an enemy sees
  it there, and the summary and HUD report distance, estimated travel time, road share, average/peak exposure
  and detection chance.
- **Movement**: enemies spread at travel speed over the terrain: vehicles are faster along roads, and
  everyone goes round water and over bridges. Your squads only clear ground they can see.
- **Enemy vehicle board** (Losses panel, can be pinned to the map): which of the enemy unit's vehicles can be
  out now, the earliest first spawn of the rest, and when the ones you logged lost can be back. A tank, IFV or
  gun carrier is announced with a short sound, which can be switched off. It works from the unit data's timers
  and your entries, so it says "can be", never "is".
- **Outcome log & weight refinement**: squads, vehicles and FOBs lost (ours or theirs) and the match
  result, each saved with the full map state at that moment. When you leave a match, the new outcomes that say
  where the enemy was adjust the enemy rule weights in the background, for that layer and globally, once there
  are at least 8 of them (`MIN_OUTCOMES`). They move toward the weights with which the model would have expected
  the enemy there. One match moves a weight by at most a tenth, and none goes below half or above double its
  default. Match results, enemy vehicles, outcomes without a place, scenario runs and unstarted plans don't
  count, and each outcome counts once. The new weights are used from the next match, and the Outcomes panel's
  undo button takes back the last update.
- **Plan mode**: `P` forks the live match at that moment into a plan, and `L` returns to live. Place units and
  draw their routes on the map, in 2D or 3D. Routes follow the way people really go (roads, round water, over
  bridges), are coloured by risk and mark the riskiest moment. A scorecard compares plans by time to the
  objective, chance of being seen and expected losses. In a scenario, the enemy waves you set up count from
  when they arrive. Drag a unit to move it (2D map); its route is found again from there.
- **Saving**: every change is written to a local cache first and synced to the homeserver in the
  background, so a dropped connection loses nothing. Export a match with the save button on the map; import by
  dropping a `.json` onto the window.

## Keys (all rebindable in Settings)
S seen · H sound · B bearing · D death · R rally (again to pick rally or HAB) · F FOB · V vehicle · C cleared · G friendly
(again to pick the kind) · Esc select / cancel · 1–9 count of the selected mark · Del delete ·
Space play/pause · N now · ←/→ scrub 10 s · M likelihood/headcount · K grid · O outcomes · U route ·
Ctrl+K quick find · Ctrl+Z / Ctrl+Y undo/redo · P plan · L back to live.

Mouse: left click places or selects, left drag moves a mark (or pans on empty map), right or
middle drag pans, wheel zooms, right click opens the radial menu. Shift+drag on empty ground in Select mode
draws a box that selects every mark in it (2D map): drag one of them to move them all, Del removes them,
Esc clears the selection.

## Layout
- `crates/core` – map data types, session, flag reasoning, terrain from minimap and heightmap,
  world grid with geodesic distances, the presence field, rule weights, frame cache. No UI.
- `crates/app` – the Windows app (eframe/egui on wgpu, DirectX 12).
- `server/server.py` – homeserver data endpoint: `/data` (built map data) and `/api/v2`
  (matches, outcomes, learned weights, outside data feeds, precomputed grids, match history).
  The v1 web app and its routes were retired.
- `server/feeds.py`, `server/a2s.py` – outside data, fetched by the homeserver only, cached on disk
  and rate limited (see below).
- `crates/precompute` – `squadprob-precompute`, run on the homeserver after a data build: terrain,
  line-of-sight exposure, road networks and travel-from-main grids, so the app downloads them instead
  of computing. Roads are read off the map pictures by colour (`detect.rs`); maps whose roads don't
  stand out get guide points placed by hand (`traced.rs`).
- `tools/squadcalc_sync.py` + `deploy/refresh_data.sh` (weekly `squadprob-refresh.timer`) – pull
  newer layers from SquadCalc after a game update, rebuild the data, precompute. The map list follows
  SquadCalc's own `maps.js`; maps it no longer serves are skipped and logged.
- `tools/build_data.py` – builds normalized map data from the Squad Wiki pipeline, SquadCalc and
  squadmc heightmaps.
- `.github/workflows/windows.yml` – tests and builds Windows ARM64 and x64 for every PR and every merge
  into `main`. Merging a new version into `main` tags it and publishes both zips as a GitHub release.
  Branches, PRs and releases are described in [CONTRIBUTING.md](CONTRIBUTING.md).

## Outside data (Intel)
All of it goes through the homeserver, which caches it and keeps well under each source's limits.
In Live mode the **Intel** tab shows it; the picker has a **Game server** row.
- **SquadCalc** ([squadcalc.app](https://squadcalc.app), by sharkman, MIT Non-Commercial): newer
  layer data (capture zones, lanes, factions, vehicles) and crowdsourced mortar/emplacement and
  target positions, shown as overlays. squadprob is personal and non-commercial; SquadCalc is
  credited in the app and in every API response. Game data © Offworld Industries.
  The look follows SquadCalc too: its palette, Montserrat and Oswald fonts, the right-hand map
  button column and the TEAM 1 VS TEAM 2 matchup screen, redrawn natively (no SquadCalc or OWI
  images are bundled).
- **Game server**: link a server by its `ip:query port` and the app shows its current and next
  layer, teams, players and queue, flags a map change, and (optionally) uses half the player count
  as the enemy headcount. This uses Steam's public server query (A2S) against the game server;
  nothing touches the game client. The picker can jump straight to the server's current or next
  layer. BattleMetrics' API now needs a subscription; set `BATTLEMETRICS_TOKEN` in the service to
  use it instead. Without either key, server search and BattleMetrics ids go through SquadCalc's
own server browser feed (BattleMetrics data, cached 60 s); `STEAM_API_KEY` switches search to Steam.
- **Game art** (`/api/v2/assets/...`): vehicle pictures, faction flags and unit icons are fetched
  from SquadCalc's site on first use and cached on the homeserver, never committed (© Offworld
  Industries).
- **3D buildings and trees** (`/api/v2/scenery/<map>/...`): the 3D view draws every map's real
  building, wall and bridge meshes and its trees from the files SquadCalc's 3D mode uses
  (sh4rkman/SquadCalc). The homeserver fetches them on first use, rechecks weekly and serves them
  gzipped; the app keeps a copy in its cache. Trees and small props use the same stand-in
  shapes, colours and lighting as SquadCalc (ported to Rust from its 3D code). The 3D ground uses
  SquadCalc's own 3D heightmap (`3d/landscape.png`) and full-size basemap the same way. Never committed (geometry © Offworld Industries).
- **Your past matches**: where the enemy put HABs, FOBs and rallies, and where you saw them, on
  this layer in matches where they held the same side.
- **Exposure**: precomputed line of sight from the ground around each spot within 800 m, thinned by
  trees and buildings.

## Homeserver access
The app sends a Cloudflare Access **service token** (`CF-Access-Client-Id` /
`CF-Access-Client-Secret`), stored in Windows Credential Manager from Settings. The Access
application needs a Service Auth policy that allows that token.

## Develop
```
cargo test --workspace
cargo run -p squadprob -- --data <built data dir>        # offline, no server
cargo run --release -p squadprob-core --example bench -- <data dir> <layer rawName>
python3 server/server.py --data <data> --store <store>   # local endpoint
```

## License
Study only. You may clone this repository to learn how the modelling works, but you may not use the app, or
use its code or algorithms in other projects. There is no warranty, and nobody but you is responsible if you
are banned for using it. See [LICENSE](LICENSE). Third-party parts keep their own terms, listed in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
