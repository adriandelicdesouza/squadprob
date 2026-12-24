# squadprob Tutorial

A quick-start guide to running a match in **squadprob** (v5.0.2), kept open on a second monitor. Every input is manual: no screen capture, no game API.

---

## 1. Choose a Mode

When you launch squadprob, the **Welcome** screen offers three modes plus **Settings** and **Tutorial** (this guide):

- **Live Match** — Pick the current map, layer, teams, factions, and units, then track the match as it happens.
- **Scenario Builder** — Place squads, vehicles, FOBs, HABs, rallies, and waves on a map, tick success flags, save the setup, and run it in Plan mode.
- **Planning Tool** — Opens a match with a plan already forked so you can sketch routes and timing before or during a game.

> **Tip:** In **Settings**, you can check the **Changelog** cards for recent changes, configure your homeserver connection (Cloudflare Access service token), and adjust default display options.

---

## 2. Pick a Map & Layer

1. Search for the map by name in the **Picker** (or click one of the last five combinations at the top).
2. Select the **layer** grouped by game mode, with the flag layout previewed.
3. Choose **Team 1** and **Team 2** side, faction, and unit.
4. *(Optional)* In the **Game server** row, link a server by `ip:query port` to view its current and next layer, player count, and queue.

Once loaded, open the **Matchup Drawer** to inspect both teams' vehicles (with quick **Wiki** and **Squad Armor** links) and commander assets.

---

## 3. Navigate the Map (2D & 3D)

### 2D View
- **Pan:** Right-drag, middle-drag, or left-drag on empty map in **Select** mode.
- **Zoom:** Mouse wheel.
- **Map style:** Use the layers button on the map to switch between **Topographic**, **Topographic dark**, and the **game picture**, plus adjust **contrast**, **brightness**, and **marker size**.
- **Search:** Press `Ctrl+K` to jump to flags, marks, commands, or grid references (e.g. `C4-5` or `G9-7-1`).

### 3D View
- Toggle into 3D to see relief, trees, buildings, bridges, attack-direction cones on FOB/HAB marks, and chunky toy-soldier 3D models for units, vehicles, and all 15 FOB deployables (tinted by side colour).
- **Controls:** `WASD` to move, `Q`/`E` to yaw, `R`/`F` to pitch, `Z`/`X` to zoom, `C` to toggle pointer lock.
- Adjust **Height ×** to exaggerate terrain relief.

---

## 4. Place, Move & Re-aim Marks

Mark tools sit along the bottom bar. Select a tool and click on the map:

- **Enemy marks:** Seen, Sound, Teammate Death, Rally, HAB, FOB (`F`; press it again for the deployables, grouped into Weapons, Support and Fortifications), Vehicle, Cleared (circle or polygon).
- **Friendly marks:** Squad, Fireteam, Player, Vehicle, FOB, HAB, Rally, and a Deployables entry with the same groups.
- **Direction & speed:** While placing a moving mark (squad, vehicle, contact), **drag** out from the click point to set its heading and speed.
- **Move a mark:** In **Select** mode, **drag** any mark to preview and release to move it.
  - Dragging a **box (`Shift+drag`)** on empty map selects multiple marks so you can move or delete them together.
  - Friendly marks moved during a live match start a new position at the current time and preserve their earlier history; enemy marks shift in place.
- **Re-aim heading & speed:** Hold `Ctrl` (or `Shift`) and drag from a mark that takes a heading.
- **Edit details:** Click a mark to open its card (headcount, vehicle/kit type, notes, or `Separate group (never auto-link)`). Right-click a mark for the radial menu.
- **An enemy moved:** Right-click its mark, pick **Moved**, then click where it is now or the later mark it became. The forecast follows it from there.
- **Remove vs. Destroy:** Use **Remove** when a friendly FOB/HAB/deployable was dug down or moved by your team (so it is not counted as destroyed).

---

## 5. FOB Finding & Enemy Emplacement Reach

- **FOB spots (▲ button / Intel tab):** Combines learned FOB locations from past matches with current contacts, emplacements, and HABs to shade likely enemy FOB positions.
- **Supply roads (View / Intel panel or Ctrl+K):** Colours the roads enemy logistics trucks are likely to use and rings the best places to stop them. Mark an enemy FOB and it works out the trips to that FOB. **Our trucks** shows where ours are easiest to catch. The shares are estimates.
- **Search areas for hidden FOBs (View panel):** When an enemy HAB or deployable is marked without a known radio within 150 m, squadprob highlights the valid buildable search area.
- **Enemy emplacement reach (View panel):** Toggle **Enemy emplacement reach** to shade the ground a marked enemy emplacement can cover (`SPG-9` direct viewshed up to 2,600 m; `Mortar` / `UB-32` indirect rings) in both 2D and 3D.
- **Routes (U key or the route button):** Arm the Route tool and click waypoints on the 2D or 3D map. A floating **Route** card opens beside the tool column where you can pick **Drive** or **Foot**, choose **Fastest**, **Balanced**, or **Stealth** (or fine-tune **Avoid visibility**), adjust **Look range**, and toggle **Show seen-from shading**. Higher visibility weights detour behind terrain and buildings using the 3D scene and show average/peak exposure alongside distance, ETA, and estimated detection chance.

---

## 6. Mortar Calculator

1. Open the **Mortar calculator** panel (its display toggles are grouped right inside the expandable section).
2. Click once to place the **mortar origin**, and a second time to place the **target** (two-click auto-arm). Drag either marker directly on the 2D or 3D map to reposition it while keeping the firing solution and height difference live.
3. Pick a weapon from the **Weapon** list; ballistics use that weapon's fixed velocity and spread from the weapon table and recalculate immediately when switched.
4. Read the firing solution: azimuth, elevation (both high/low arcs where available), flight time, deviation grid, and spread/damage outlines.
5. If terrain or a ridge blocks the shot, squadprob warns you and draws the blocked portion of the arc in **red** in both 2D and 3D.

---

## 7. Timeline, Heatmap & Forecast

- The **heatmap** shows estimated enemy presence in relative likelihood or expected headcount, spreading from marks/spawns across the terrain and draining where you clear ground or have friendly eyes.
- Drag the **timeline cursor** backward to replay earlier moments, or forward past **Now** to preview the forecast.
- Click **Now** to snap back to live tracking.

---

## 8. Quick Reference

| Action | Shortcut / Gesture |
| --- | --- |
| Search flags, marks, grids | `Ctrl+K` |
| Pan (2D) | Right/middle-drag, or left-drag in Select mode |
| Marquee multi-select (2D) | `Shift+drag` on empty map |
| Re-aim heading & speed | `Ctrl+drag` (or `Shift+drag`) on a mark |
| Radial menu | Right-click a mark |
| 3D camera move / yaw / pitch / zoom | `WASD` / `Q`,`E` / `R`,`F` / `Z`,`X` |
| 3D pointer lock | `C` |
