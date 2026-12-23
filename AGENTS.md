# Rules for coding agents

For any agent that builds an issue in this repository. Antigravity and most other agents load this file by
themselves; Claude is pointed here from `CLAUDE.md`. Read [CONTRIBUTING.md](CONTRIBUTING.md) for branches,
PRs, releases and disk space, and [README.md](README.md) for what the app does and how to run it.

## Before you start
- **Build only what was dispatched.** The issue's "Build spec" section comes first; the text under it is
  background. Where the two differ, the build spec wins. "Assumption" marks a choice Adrian can still change:
  build it as written and name it in the PR.
- **One issue per PR**, on a new branch from the latest `origin/main`. Check the issue for an open PR first, and
  continue that branch instead of starting a second one.
- **`Closes #N` only when every "Done when" box is met.** Otherwise write `Part of #N` and list what is
  missing. A PR that adds the switches but not the thing they switch is `Part of`.
- Tick a box only after checking it. Say what you could not check, such as anything that needs the game, a real
  GPU, Windows or the homeserver. Never report a check you didn't run.
- `crates/app/src/live.rs`, `live3d.rs` and `store.rs` are touched by nearly every feature. Rebase onto `main`
  just before asking for a merge, and put new code in its own module where you can.

## Hard limits
- **Never touch the game client.** No injecting, hooking, memory reading, or sending keys or clicks to it. Input
  is what the user types or clicks, and data from outside the game. Showing how long to hold a key is fine;
  pressing it is not.
- **This repository and its release zips are public.** Never commit game assets (minimaps, heightmaps, icons,
  meshes), SquadCalc's files, map data, saved matches, screenshots of them, keys or server addresses. Game art
  goes through the homeserver's cache, as flags and vehicle pictures do.
- **Port facts and methods, not code, unless the licence allows it.** SquadCalc is MIT with a non-commercial
  condition: credit it. squad-ballistics has no licence: facts only.
- **Never run `cargo fmt`.** The code is not rustfmt-clean, and it rewrites every file. Match the lines around you.
- **No version bump, tag or release** unless the issue asks for one: merging a bump publishes it.
- **Don't deploy.** If a change needs the homeserver restarted or its map data rebuilt, say so in the PR.
- **Disk:** check `df -h .` before building, and run `cargo clean` in your work copy when done.

## How the interface behaves
- A button or hotkey with several options never cycles. It opens a pick list beside the button with the current
  option highlighted; 1-9 or a click picks, Esc or a click outside closes. Reuse `Picker` and `picker_ui` in
  `live.rs`.
- At most 9 entries per list or ring, so the number keys reach all of them. Split longer ones into groups.
- Radial rings offer only actions that make sense for that mark. Every node gets a `.titled()` description, and
  Delete sits at the bottom (`Node::at_bottom()`).
- A new view option goes in `Live::view_section`, in the Ctrl+K list (`entries` in `layout.rs`), and in
  `Settings` (`store.rs`), so it survives a restart. Give the field a serde default, so older settings files still
  load, and a test that they do. Grey out an option with nothing to show, and say why.
- Anything drawn on the map works in 2D and 3D, and in the Scenario Builder where it uses the same drawing
  (`mapview.rs`), unless the issue says otherwise. What is hidden must not take clicks.
- Marks that don't move (FOB, HAB, rally) take no heading. Our side is blue and the enemy red, always.
- Estimates are called estimates. Game constants are not settings: find a source, hardcode it, and cite it in a
  comment. Without a source, say it is a guess.
- Nothing slow on the UI thread. Use `assets::Job` or the existing background threads, recompute only when an
  input changes, and don't call `request_repaint` while nothing moves.
- Text is short, plain English, in sentence case.

## Code that is easy to get wrong
- **Coordinates** are metres from the map's north-west corner: x east, y south. Headings are `atan2(dy, dx)`, so
  clockwise from east. In 3D, x is east, y is up and z is south. Capture zone heights are absolute game metres;
  `zones3d::datum` lines them up with the ground.
- **Vehicle `delay` and `respawn` in the unit data are minutes.** Multiply by 60 for match time.
- **A unit can list the same `rawType` twice** with different delays, so don't key a roster by it. See
  `core/vehicles.rs`.
- **Flags:** RAAS layers repeat one real zone in several lanes. Read states with `flags::flags_at(layer, state, t)`
  and zones with `flags::zones`, for drawing and for clicks. Never read `EditState::flags_at` in UI code.
- **Sightlines** use the 3D scene's surface (`Exposure::surface`), in 2D too, never terrain alone while the
  scenery is loading.
- **Saved matches must keep opening.** New `Mark` or `Session` fields are optional with a serde default.
- **Whether a match counts as played** is `Session::is_real()` in Rust and `is_real()` in `server.py`. Keep
  them the same.
- **Changing walking speeds or slope limits** in `Grid` means raising `MOVEMENT` in `core/precomputed.rs`, or old
  travel grids stay in use.
- **Pictures** are cached for good by file name, so a new picture needs a new name. Water and road detection read
  the original picture (`MatchData.picture`), never a recoloured one.
- **Water** in the redrawn maps is marked by hand per map in `core/water/places.rs`.
- **Enemy `Weapon` marks are evidence of a radio** in `hunt.rs`, `fobhunt.rs` and `fobmodel.rs`. Only mark kinds that
  prove one may count.

## Game rules used by the app
- HABs and emplacements stand within 150 m of their FOB radio. When the radio dies, its HABs go too.
- Radios are 400 m apart, or the map's `fobExclusion`, and 150 m from a main.
- Rallies don't expire. An enemy within 30 m burns one.
- AAS and RAAS flags fall in order from each main. In Invasion, Team 1 attacks and defenders can't retake.
- Only the four Destruction layers have extra no-deploy zones.

## Testing
```
cargo test --workspace
python3 -m unittest discover -s server
python3 -m unittest discover -s tools        # needs numpy and pillow
```
- Put logic in `crates/core` with tests. `testlive::live()` gives a small Live screen for app tests without game
  data; the main window can't be built in a test.
- Test values should come from somewhere other than the code under test: a worked example, a source or a separate
  calculation.
- The app runs on Linux for a look: `cargo run -p squadprob -- --data <built data dir>`. Without a screen use Xvfb,
  with `libxkbcommon-x11-0`, `libegl1` and `mesa-vulkan-drivers` installed. Without a window manager, focus the
  window first or hotkeys don't arrive.
- Map data comes from `tools/build_data.py`, or from Adrian. It never goes into the repository.
- If you can't run the app, say so in the PR and list what someone should look at.
