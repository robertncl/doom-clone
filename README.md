# doom-clone

A minimal DOOM-style raycasting FPS written in Rust. It uses the
[`minifb`](https://crates.io/crates/minifb) crate for a cross-platform window +
framebuffer, so the same code runs on Linux/Windows/macOS without per-platform
code.

Verified building and running on aarch64 Ubuntu 24.04 (WSLg) — both windowed
and `--headless` modes exit cleanly.

## Controls

| Key | Action |
| --- | --- |
| `W` / Up arrow | Move forward |
| `S` / Down arrow | Move backward |
| `A` / `D` | Strafe left / right |
| Left / Right arrow | Turn |
| `Space` | Shoot |
| `1` / `2` / `3` | Select pistol / shotgun / rifle (if owned) |
| `R` | Restart (after death) |
| `L` | Switch language (English, French, German, Japanese, Chinese) |
| `Esc` | Quit |

On the title screen, Left / Right (or `A` / `D`) move the **difficulty slider**
and any other key starts the game.

## Difficulty

Five skills: BABY, EASY, NORMAL, HARD, NIGHTMARE. They all drive one
*pressure* value that scales enemy damage, HP, speed, attack rate and fireball
speed, plus how much health and ammo pickups give back:

| Skill | Level 1 | Level 9 | Shape |
| --- | --- | --- | --- |
| BABY | −0.6 | −0.6 | flat |
| EASY | −0.3 | −0.3 | flat |
| NORMAL | 0 | 0 | flat: the original hand-tuned game, unchanged |
| HARD | +0.25 | +0.5 | climbs every level |
| NIGHTMARE | +0.5 | +1.0 | climbs steeply. By level 9 enemies hit 2× as hard with 1.5× HP |

The skill you pick carries over when you restart, and the game-over screen
shows it. The numbers live in `src/difficulty.rs`.

## Features

- A multi-threaded software renderer that draws the 3D view at the window's
  native 1280×800 (any multiple of 640×400), with mipmapped 256-pixel textures
- DDA raycasting with bilinear-filtered procedural textures, coloured fog,
  and a per-level lightmap (soft shadows in corners, flickering torches,
  glowing lava, and light from muzzle flashes, fireballs and explosions)
- Every level has its own look: dusk, night and hell skies outdoors; grated,
  cobbled, rocky or plated floors; wall torches, lamps, screens, banners and
  wear; and standing props such as braziers, lamp posts, pillars, skulls and
  dead trees (see [Graphics and levels](#graphics-and-levels))
- Smooth, velocity-based player movement with acceleration and friction
- Nine levels that escalate: plain corridors early, then lava, barrels and
  heavier demons in the back half
- Four enemy kinds — grunt (charges and melees), imp (keeps its distance and
  throws fireballs), wraith (fast, translucent, spirals in), baron (armoured
  bruiser with a three-way fireball fan)
- Environment hazards: lava floor that burns you, and fuel barrels that chain
  detonate — good for clearing a pack, bad if you pop one at your feet
- Three weapons (pistol / shotgun / rifle) found as pickups, muzzle flash + ammo
- HUD (health, ammo, weapon), kind-coloured minimap, crosshair, death/win banners
- Movement-driven weapon bob for visual feedback
- Built-in AI bot (`--bot`) that pathfinds, fights, grabs guns, and routes
  around lava
- Self-test mode (`--selftest`) that validates level geometry and reachability

## Languages

The game is playable in English, French, German, Japanese and Chinese. Press
`L` at any time to cycle languages, or start with `--lang en|fr|de|ja|zh`.
Without the flag it follows `DOOM_LANG`, then your locale (`LC_ALL`,
`LC_MESSAGES`, `LANG`), and otherwise English. All text lives in
`src/i18n.rs`.

French and German accents are drawn as marks over the game's own pixel font.
Japanese and Chinese use 16×16 glyphs from [GNU Unifont](https://unifoundry.com/unifont/)
17.0.05, embedded in `src/cjk_glyphs.rs`. Only the characters the game uses
are included, and Japanese text uses Unifont's Japanese glyph forms. The
glyphs are used under the SIL Open Font License 1.1; see
`assets/fonts/UNIFONT-OFL.txt`. After changing any Japanese or Chinese text,
regenerate the table:

```sh
# from https://ftp.gnu.org/gnu/unifont/unifont-17.0.05/ (check the .sig files)
python3 tools/gen_cjk_glyphs.py unifont_all-17.0.05.hex.gz unifont_jp-17.0.05.bdf.gz
```

A test fails if a translation uses a character the table lacks.

## Graphics and levels

Each level gets a theme (`src/theme.rs`): floor and ceiling textures or an
open sky, fog colour and thickness, ambient light, how often wall faces carry
a light fixture, a decoration or wear, and which props stand around. A theme
only changes how a level looks. Geometry, spawns and every rule come from the
map, so the bot's results don't change.

| Level | Theme | Sky / ceiling | Light |
| --- | --- | --- | --- |
| 1 | Outpost | dusk sky over hills | torches, warm haze |
| 2 | Base | strip-lit panels | ceiling strips and caged lamps, cold blue |
| 3 | Catacombs | stone vault | torches only, very dark |
| 4 | Hell court | blood-red sky | braziers, glowing cracks |
| 5 | Night ruins | stars and moon | torches against blue night |
| 6 | Bastion | pipes and girders | ceiling strips and lamps, hazard markings |
| 7 | Gauntlet | ember-smoke sky | lava glow, braziers |
| 8 | Foundry | pipes and girders | coolant screens, ceiling strips, lava glow |
| 9 | Inferno | blood-red sky | lava and fire |

Which cells get a floor patch, which wall faces get a fixture, and where props
stand is rolled from a hash of the level and position, so a level looks the
same every time. `src/lighting.rs` bakes the lightmap when a level loads, with
walls blocking light, then mixes in flicker and moving lights each frame.

## Screenshots

Smooth bilinear-filtered textures (walls, floor, ceiling) and responsive player control:

| | |
|---|---|
| ![Brick corridor](screenshot1.png) | ![Interior view](screenshot2.png) |

Textures are procedurally generated with detail (brick mortar, stone cracks, metal rivets, wood grain) and smoothly interpolated to eliminate the blocky nearest-neighbor look. Player movement eases in/out instead of snapping.

The later levels add lava floors and fuel barrels, and a couple of heavier demons:

| | |
|---|---|
| ![Foundry furnace](screenshot3.png) | ![Inferno core](screenshot4.png) |

Left: the level 8 furnace — the rifle and medkit are behind a lava crossing, with a barrel parked between them. Right: the level 9 core, where a baron holds the one dry tile in a ring of fire.

## Building & running

Needs a Rust toolchain ([rustup](https://rustup.rs/)); no system X11 dev
packages are required.

```
cargo run --release                              # windowed
cargo run --release -- --headless --frames 120   # smoke test
cargo run --release -- --selftest                # validate levels
cargo run --release -- --bot                     # watch the AI play
```

The code is split into focused modules: `render` (raycaster), `sprites`,
`hud`, `entity` (game logic), `textures`, `level`, `audio`, `bot`, `selftest`,
and `game` (the central `Game` struct that holds all state).

Notes:
- Run with `--release`; the debug build's per-pixel work is much slower.
- On Linux, minifb is built **x11-only** (`default-features = false`,
  `features = ["x11"]`). This avoids the Wayland dependency chain (which pulls a
  `getrandom` that needs a very recent toolchain) and needs no X11 dev packages
  (X11 is loaded at runtime via `dlopen`). X11/XWayland covers Linux and WSLg.
- `Cargo.lock` is kept at format v3 so older Cargo (back to ~1.75) can read it.

## Command-line flags

| Flag | Effect |
| --- | --- |
| `--headless` | Run the simulation with no window (uses a fixed 60 Hz timestep). |
| `--frames N` | Stop after `N` frames (handy with `--headless`/`--bot`). |
| `--bot` | Let the built-in AI play. Works windowed (watch it) or headless. Its scores are not saved. |
| `--selftest` | Validate every level (geometry, spawns, reachability, capacity) and exit 0/1. |
| `--shot PATH` | Render one frame to a binary PPM and exit (renderer checks). |
| `--shot-level N` | Which level `--shot` renders (0-based). |
| `--shot-pos X,Y` | Put the `--shot` camera at a map position instead of the spawn. |
| `--shot-angle DEG` | Face the `--shot` camera in a given direction. |
| `--skill S` | Preset the difficulty slider: `1`-`5` or a name (`hard`, `nightmare`, …). |
| `--lang L` | Display language: `en`, `fr`, `de`, `ja` or `zh` (a locale such as `de_DE.UTF-8` also works). |
| `--scale N` | Render resolution: `N` × 640×400, 1 to 4. The window defaults to 2 (1280×800); headless runs and `--shot` default to 1. |
| `--threads N` | Render threads. The window defaults to the machine's cores, up to 8; headless runs default to 1. At most 32. |
| `--bench` | Render fixed views of every level plus close-range enemies and print best-of-N frame times at 640×400 and 1280×800, on one thread and on `--threads`, with a per-stage split (`--frames N` sets the repetitions). |

### Bot (AI player)

`--bot` hands the controls to an AI that reads the world state and drives the
same keys a human would. It BFS-pathfinds around walls, ranks goals by *path*
distance (straight-line distance makes it yo-yo in a maze), only fires when it
has line of sight, manages range (closes on far targets, backs off meleeing
grunts), dodges fireballs, grabs health/ammo when low, detours for a gun it
doesn't own yet, routes around lava unless the only way through is over it, and
auto-restarts for an endless attract-mode demo. Examples:

```
cargo run --release -- --bot                            # watch it play in a window
cargo run --release -- --headless --bot --frames 10800  # 3 min of play, prints score per second
```

## Tests and coverage

252 tests, **97% line coverage** of the game code.

```
cargo test --release          # the whole suite (~40s)
./coverage.sh                 # coverage summary (~15min, instrumented)
./coverage.sh --open          # HTML report
```

The suite lives under `src/tests/`, one module per area of the game, and runs
the real code rather than mocks: the play-through tests drive the AI through
actual levels frame by frame (update *and* render), so they catch the failures
that only appear when the simulation, the bot and the renderer are pointed at
each other — a livelocked bot, a level that can't be cleared, a sprite that
misbehaves at some particular distance.

Coverage excludes `src/tests/` from the report on purpose. Test bodies run by
definition, so counting them would score ~100% across thousands of lines and
flatter the total; what's reported is coverage of the game itself. `coverage.sh`
needs `cargo install cargo-llvm-cov` and `rustup component add
llvm-tools-preview`.

The one part left to manual smoke testing is the windowed loop (`run_windowed`
and `main`), which needs a real display and process — `cargo run --release --
--frames 60` covers it. The input edge detection it used to contain was pulled
out into `apply_input` so that part *is* tested.

## Audio

The game synthesizes effects in software and pipes raw PCM to an external
player:

- **Linux**: tries `paplay`, then `aplay`.
- **macOS / BSD**: tries `play`, then `sox` (install via `brew install sox`).

If none of those are available — including on Windows, which has no native
backend here — audio silently disables. Players are looked up in the absolute
directories of `PATH` only, and one that stops reading loses sound rather than
holding up the game. Headless runs skip audio entirely.

## Architecture notes

- Game logic (raycasting, sprite rendering, HUD, input handling) is fully
  platform-agnostic and writes into a 32bpp framebuffer.
- `minifb` owns the platform layer: it creates the window, blits the
  framebuffer (shown 1:1 at the default 1280×800; a 640×400 frame from
  `--scale 1` is doubled to fill the same window), and surfaces key events,
  which are translated into a small set of game-defined actions.
- All shared game state lives in one `Game` struct rather than scattered
  globals.
- Rendering: one DDA ray per framebuffer column resolves that column's wall
  (extent, texture, mip level, light). The rows above the HUD bar, which is
  opaque, are then cut into bands, and each band draws its walls, its floor
  and ceiling or sky (skipping pixels a wall covers), and its part of each
  sprite. Bands share nothing mutable, so they render on separate threads (a
  persistent pool in `pool.rs`, no extra crates), and any thread count gives
  identical pixels.
- The framebuffer is `scale` × 640×400. The 3D view renders at full
  resolution; the HUD is drawn in logical pixels and scaled, so it stays
  crisp pixel art.
- Textures are 256 px with mip chains. Each wall column and floor row picks
  the level closest to one texel per pixel, which keeps distant surfaces
  stable. Sprites are procedural functions, pre-rendered once into cached,
  mipmapped rasters (`sprites::bank`). Both are built once per process.

### Why a CPU renderer

Reviewed in November 2026. Measured in a real window, a frame was 1.5 ms of
rendering and 2.7 ms of presenting, so the limit on picture quality was the
fixed 640×400 internal resolution on one core, not the software-rendering
approach. A GPU stack (wgpu or an engine) would add 150+ crates to a tree of
11, and its output couldn't be checked by the pixel-comparing test suite.
Rebuilding the renderer to be resolution-independent and parallel gives four
times the pixels for about the same frame time (1.1 ms at 1280×800 on eight
threads against 1.07 ms at 640×400 before).
- Frame delta is clamped for stability so the simulation stays sane across
  hitches.

## Test runs (verified)

```
# On aarch64 Ubuntu 24.04 (WSLg):
$ cargo run --release -- --headless --frames 120 && echo OK
OK
$ cargo run --release -- --frames 60   # opens window, runs ~1s, clean exit
```
