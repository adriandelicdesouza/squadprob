# squadprob

Enemy infantry probability map for *Squad*, used on a second monitor. You place marks by hand
(seen, heard, teammate death, enemy rally/HAB, cleared areas) and the app projects where enemy
infantry probably is over time, using terrain (heightmap slope, painted water/no-go) and objectives.
See [SPEC.md](SPEC.md).

## Layout
- `web/` – Vite + TypeScript + Leaflet front end (`npm run build` → `web/dist`)
- `server/server.py` – stdlib Python server: static files, `/data`, `/api` (sessions, paint)
- `tools/build_data.py` – merges Squad Wiki pipeline layers, SquadCalc layers/heightmaps/basemaps, squadmc heightmaps
- `deploy/` – homeserver user service and data build script

## Keys
S seen · H sound · D death · V vehicle · R rally · B HAB · E emplacement · O FOB radio · C cleared · Q friendly · K link selected mark to another · P paint · Esc select (click the map for the radial mark menu: 1–9 pick, right-click or Backspace goes back) · U enemy vehicle roster · X vehicle heat · I infantry heat · F FOB layer · W attack surfaces · click a flag or mark for its radial menu (Alt+click a mark: full panel) · Y map editor (past HABs, FOBs, rallies, hot/avoided zones per layer) · J show map-editor entries · A lanes and flag picking ·
1–9 / + / − count of the selected mark · Del delete · M display mode · G grid · T terrain cost · L live · Space play · ←/→ scrub (Shift ×4)

Mouse: drag while placing a mark to give it a direction · Shift+drag an existing mark to re-aim it · click near a recent
same-type mark (or on it) to stack · Alt+click for a separate mark · right-drag pans in every tool.

## Run locally
```
python3 tools/build_data.py --wiki <wiki>/completed_output/"_Current Version" --out data
python3 server/server.py --data data --store /tmp/store &
cd web && npm i && npm run dev
```
