# squadprob

An intelligence layer for *Squad*, kept open on a second monitor. You enter what you know as the
match goes (contacts, flags, spawns, your own units) and it shows where the enemy probably is now
and where they are likely to be next. Every input is manual: no screen capture, no game API.

**v2** is a native Windows app written in Rust ([spec](SPEC.md) for v1; the v2 spec lives in the
project files). v1, the web version, is retired: its code and the build that ran on the homeserver are kept in
the `v1.0.0` release, and squad.delicsouza.com now serves only the v2 data endpoint.

## v2 milestone 1: Live mode
- **Picker**: searchable maps with thumbnails, layers grouped by game mode with a flag preview,
  then side, faction and unit per team. The last five combinations are one click away. Mouse or
  arrows / Enter / Esc.
- **Squad-style map**: minimap, lettered 300 m grid with keypads, flags with their cluster logic
  (confirming a point rules out the rest of its cluster), mains and protection zones.
- **Marks**: seen, sound, teammate death, rally/HAB, FOB, vehicle, cleared (circle or polygon),
  friendly. Each gets a headcount, optional kit or vehicle type and a note; drag to move (preview
  only until release), drag while placing to give a heading, right-click for a radial menu.
- **Heatmap and forecast**: the enemy presence field (terrain-aware spreading from marks and
  spawns, drift toward objectives along the inferred lane, cleared areas and your squads' eyes
  draining it) in relative likelihood or expected headcount. The timeline runs past "now", so
  scrubbing forward shows the forecast.
- **Smooth scrubbing**: the field is computed at 10 s steps on background threads, nearest to the
  cursor and to "now" first. Scrubbing blends cached frames and never waits; an edit only
  invalidates frames at or after the time it touches.
- **Outcome log**: squads, vehicles and FOBs lost (ours or theirs) and the match result, each saved
  with the full map state at that moment so the model can learn from it (refinement is milestone 3).
- **Saving**: every change is written to a local cache first and synced to the homeserver in the
  background, so a dropped connection loses nothing. Export a match from the sidebar; import by
  dropping a `.json` onto the window.

## Keys (all rebindable in Settings)
S seen · H sound · D death · R rally (again for HAB) · F FOB · V vehicle · C cleared · G friendly
(again to switch type) · Esc select / cancel · 1–9 count of the selected mark · Del delete ·
Space play/pause · N now · ←/→ scrub 10 s · M likelihood/headcount · K grid · O outcomes ·
Ctrl+Z / Ctrl+Y undo/redo · P plan (milestone 2) · L back to live.

Mouse: left click places or selects, left drag moves a mark (or pans on empty map), right or
middle drag pans, wheel zooms, right click opens the radial menu.

## Layout
- `crates/core` – map data types, session, flag reasoning, terrain from minimap and heightmap,
  world grid with geodesic distances, the presence field, rule weights, frame cache. No UI.
- `crates/app` – the Windows app (eframe/egui on wgpu, DirectX 12).
- `server/server.py` – homeserver data endpoint: `/data` (built map data) and `/api/v2`
  (matches, outcomes, learned weights). The v1 web app and its routes were retired.
- `tools/build_data.py` – builds normalized map data from the Squad Wiki pipeline, SquadCalc and
  squadmc heightmaps.
- `.github/workflows/windows.yml` – builds Windows ARM64 and x64 on every push; a `v2*` tag
  publishes both zips as a GitHub release.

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
