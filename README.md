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
S seen · H sound · D death · R rally · B HAB · C cleared · P paint · Esc select · 1–9 headcount of the selected mark ·
Del delete · M display mode · G grid · T terrain cost · L live · Space play · ←/→ scrub (Shift ×4)

## Run locally
```
python3 tools/build_data.py --wiki <wiki>/completed_output/"_Current Version" --out data
python3 server/server.py --data data --store /tmp/store &
cd web && npm i && npm run dev
```
