//! DOOM-style raycasting FPS written in Rust.
//!
//! Controls: W/Up move, S/Down back, A/D strafe, Left/Right turn, Space shoot,
//! R restart (after death), L language, Esc quit.
//!
//! Flags: `--headless` (no window, fixed timestep), `--frames N` (stop after N),
//! `--bot` (AI plays), `--selftest` (validate levels and exit 0/1),
//! `--shot PATH` (dump one frame as a PPM) with `--shot-level N`,
//! `--shot-pos X,Y` and `--shot-angle DEG` to aim the camera, `--skill N`
//! (1-5 or BABY/EASY/NORMAL/HARD/NIGHTMARE) to preset the difficulty slider.
//! `--lang en|fr|de|ja|zh` picks the display language (default: `DOOM_LANG`,
//! then the locale); L cycles it in game. `--scale N` sets the render
//! resolution (N x 640x400; the window defaults to 2) and `--threads N` the
//! render threads. `--bench` times the renderer.
#![allow(dead_code)]

mod audio;
mod bench;
mod bot;
mod cjk_glyphs;
mod color;
mod constants;
mod difficulty;
mod entity;
mod game;
mod hud;
mod i18n;
mod level;
mod lighting;
mod pool;
mod render;
mod selftest;
mod sprites;
#[cfg(test)]
mod tests;
mod textures;
mod theme;
mod types;

use constants::*;
use game::Game;
use minifb::{Key, Scale, ScaleMode, Window, WindowOptions};
use std::time::Instant;

/// Physical keys mapped onto each game action (mirrors the X11/Win32 mapping).
const KEYMAP: &[(usize, &[Key])] = &[
    (K_FWD, &[Key::W, Key::Up]),
    (K_BACK, &[Key::S, Key::Down]),
    (K_STRAFEL, &[Key::A]),
    (K_STRAFER, &[Key::D]),
    (K_TURNL, &[Key::Left]),
    (K_TURNR, &[Key::Right]),
    (K_SHOOT, &[Key::Space]),
    (K_RESTART, &[Key::R]),
    (K_QUIT, &[Key::Escape]),
    (K_WEAPON1, &[Key::Key1]),
    (K_WEAPON2, &[Key::Key2]),
    (K_WEAPON3, &[Key::Key3]),
    (K_LANG, &[Key::L]),
];

/// Furthest from the origin `--shot-pos` may put the camera, in map cells.
const SHOT_POS_MAX: f64 = 1000.0;

/// Everything the command line can set. Parsed out of `main` so the flag
/// handling can be tested without spawning a process.
#[derive(Debug, PartialEq)]
struct Args {
    headless: bool,
    selftest: bool,
    /// Render a fixed set of views and print frame times (`--frames` = reps).
    bench: bool,
    bot: bool,
    /// Stop after this many frames; negative means run until quit.
    max_frames: i64,
    shot: Option<String>,
    shot_level: usize,
    shot_pos: Option<(f64, f64)>,
    shot_angle: Option<f64>,
    /// Starting skill (`SKILL_*`); `None` leaves the slider on NORMAL.
    skill: Option<usize>,
    /// Display language (`LANG_*`); `None` follows the environment.
    lang: Option<usize>,
    /// Render scale (framebuffer = 640x400 times this); `None` picks 2 for
    /// the window and 1 for headless runs and shots.
    scale: Option<usize>,
    /// Render threads; `None` uses the machine's cores in the window (up to
    /// 8) and one thread headless.
    threads: Option<usize>,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            headless: false,
            selftest: false,
            bench: false,
            bot: false,
            max_frames: -1,
            shot: None,
            shot_level: 0,
            shot_pos: None,
            shot_angle: None,
            skill: None,
            lang: None,
            scale: None,
            threads: None,
        }
    }
}

/// Parse `argv` (including argv[0]). Unknown flags are ignored, and a flag
/// whose value is missing or unparseable keeps the default rather than failing
/// the run — this is a game, not a build tool.
fn parse_args(argv: &[String]) -> Args {
    let mut a = Args::default();
    let mut i = 1;
    while i < argv.len() {
        // Value-taking flags consume the next argument when there is one.
        let value = |i: &mut usize| -> Option<&str> {
            if *i + 1 < argv.len() {
                *i += 1;
                Some(argv[*i].as_str())
            } else {
                None
            }
        };
        match argv[i].as_str() {
            "--headless" => a.headless = true,
            "--selftest" => a.selftest = true,
            "--bench" => a.bench = true,
            "--bot" => a.bot = true,
            "--frames" => {
                if let Some(v) = value(&mut i) {
                    a.max_frames = v.parse().unwrap_or(-1);
                }
            }
            "--shot" => {
                if let Some(v) = value(&mut i) {
                    a.shot = Some(v.to_string());
                }
            }
            "--shot-level" => {
                if let Some(v) = value(&mut i) {
                    a.shot_level = v.parse().unwrap_or(0);
                }
            }
            "--shot-pos" => {
                if let Some(v) = value(&mut i) {
                    let mut it = v.split(',').map(|s| s.trim().parse::<f64>());
                    if let (Some(Ok(x)), Some(Ok(y))) = (it.next(), it.next()) {
                        // Off the map is fine, but NaN, infinity and values
                        // that overflow a cell index are not.
                        if [x, y].iter().all(|c| c.abs() <= SHOT_POS_MAX) {
                            a.shot_pos = Some((x, y));
                        }
                    }
                }
            }
            "--shot-angle" => {
                if let Some(v) = value(&mut i) {
                    a.shot_angle = v.parse::<f64>().ok().filter(|d| d.is_finite()).map(|d| d.to_radians());
                }
            }
            "--scale" => {
                if let Some(v) = value(&mut i) {
                    a.scale = v.parse().ok().filter(|s| (1..=MAX_SCALE).contains(s));
                }
            }
            "--threads" => {
                if let Some(v) = value(&mut i) {
                    a.threads = v.parse().ok().filter(|&t: &usize| t >= 1).map(|t| t.min(MAX_THREADS));
                }
            }
            "--lang" => {
                if let Some(v) = value(&mut i) {
                    a.lang = i18n::parse_lang(v);
                }
            }
            "--skill" => {
                if let Some(v) = value(&mut i) {
                    a.skill = difficulty::parse_skill(v);
                }
            }
            _ => {}
        }
        i += 1;
    }
    a
}

/// Build the one-frame game state a `--shot` run renders.
fn shot_game(args: &Args) -> Game {
    let mut g = Game::new();
    g.set_scale(args.scale.unwrap_or(1));
    g.threads = args.threads.unwrap_or(1);
    g.load_high_scores();
    g.reset_game();
    if args.shot_level > 0 {
        g.load_level(args.shot_level.min(LEVEL_COUNT - 1));
    }
    // Camera overrides let a shot frame anything in the level, not just
    // whatever the spawn point happens to face.
    if let Some((x, y)) = args.shot_pos {
        g.player.x = x;
        g.player.y = y;
    }
    if let Some(a) = args.shot_angle {
        g.player.angle = a;
    }
    if let Some(s) = args.skill {
        g.set_skill(s);
    }
    g.lang = args.lang.unwrap_or(i18n::LANG_EN);
    g.show_intro = false;
    g
}

/// Do whatever the arguments ask for and return the process exit code. Split
/// from `main` so every mode except the windowed loop (which needs a real
/// display) can be driven from a test.
fn run(args: &Args) -> i32 {
    if args.selftest {
        return selftest::run_self_test();
    }
    if args.bench {
        let reps = if args.max_frames > 0 { args.max_frames as usize } else { 30 };
        return bench::run_bench(reps, args.threads.unwrap_or_else(default_threads));
    }

    // Render a single frame of one level to a PPM and exit (renderer check).
    if let Some(path) = &args.shot {
        let mut g = shot_game(args);
        g.render_frame();
        if let Err(e) = write_ppm(path, &g.pixels, g.fb_w, g.fb_h) {
            eprintln!("failed to write {path}: {e}");
            return 1;
        }
        return 0;
    }

    let mut g = play_game(args);
    let frames = if args.headless {
        run_headless(&mut g, args.bot, args.max_frames)
    } else {
        run_windowed(&mut g, args.bot, args.max_frames)
    };

    if args.bot {
        println!(
            "[bot] done: {} frames, level {}, final score {}, skill {}",
            frames,
            g.level + 1,
            g.score,
            difficulty::SKILL_NAMES[g.skill]
        );
    }
    g.audio.shutdown();
    0
}

/// Build the game a normal run, windowed or headless, starts from.
fn play_game(args: &Args) -> Game {
    let mut g = Game::new();
    // The window renders at 2x (1280x800) on every core by default; headless
    // runs stay at 1x on one thread, which keeps them cheap and comparable.
    g.set_scale(args.scale.unwrap_or(if args.headless { 1 } else { 2 }));
    g.threads = args.threads.unwrap_or(if args.headless { 1 } else { default_threads() });
    g.load_high_scores();
    // The demo ranks its runs against the table but leaves the file alone.
    g.save_scores = !args.bot;
    // Audio only makes sense for the interactive window; headless/bot test runs
    // skip it (no point spawning a PCM player, and it keeps them deterministic).
    if !args.headless {
        g.audio.init();
    }
    g.reset_game();
    if let Some(s) = args.skill {
        g.set_skill(s);
    }
    // An explicit --lang wins; otherwise follow DOOM_LANG or the locale.
    g.lang = args.lang.or_else(i18n::lang_from_env).unwrap_or(i18n::LANG_EN);
    g
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    std::process::exit(run(&parse_args(&argv)));
}

/// Render threads to use when none are asked for: the machine's cores, up
/// to 8 (past that the bands are too small to be worth another thread).
fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(8)
}

/// Dump a `w`x`h` 0RGB framebuffer as a binary PPM (P6) for offline inspection.
fn write_ppm(path: &str, pixels: &[u32], w: usize, h: usize) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(w * h * 3 + 32);
    buf.extend_from_slice(format!("P6\n{} {}\n255\n", w, h).as_bytes());
    for &px in pixels {
        buf.push(((px >> 16) & 0xFF) as u8);
        buf.push(((px >> 8) & 0xFF) as u8);
        buf.push((px & 0xFF) as u8);
    }
    std::fs::write(path, &buf)
}

fn bot_status(g: &Game, frames: u64) {
    let alive = g.enemies[..g.level_enemy_count.max(0) as usize]
        .iter()
        .filter(|e| e.alive)
        .count() as i32;
    println!(
        "[bot] t={:5.1}s  level={}  hp={:3}  ammo={:2}  score={:6}  enemies={}/{}",
        frames as f64 / 60.0,
        g.level + 1,
        g.player.health,
        g.player.ammo,
        g.score,
        g.level_enemy_count - alive,
        g.level_enemy_count
    );
    // `DOOM_DEBUG` adds a per-enemy dump — the quickest way to see *which*
    // enemy a stalled bot is failing to reach.
    if std::env::var("DOOM_DEBUG").is_ok() {
        for (i, e) in g.enemies.iter().enumerate() {
            if e.alive {
                println!(
                    "      enemy {i} kind={} at ({:.2},{:.2}) hp={} | player ({:.2},{:.2})",
                    e.kind, e.x, e.y, e.hp, g.player.x, g.player.y
                );
            }
        }
    }
}

/// Headless loop: fixed 60 Hz timestep, no window, no frame pacing — a bounded
/// `--frames` run covers a predictable span of game time and finishes fast.
fn run_headless(g: &mut Game, bot: bool, max_frames: i64) -> u64 {
    let mut frames = 0u64;
    while g.running {
        let dt = 1.0 / 60.0;
        if bot {
            g.bot_think(dt);
        }
        g.update_game(dt);
        g.render_frame();
        g.audio.tick(dt);

        if bot && frames % 60 == 0 {
            bot_status(g, frames);
        }
        frames += 1;
        if max_frames > 0 && frames >= max_frames as u64 {
            g.running = false;
        }
    }
    frames
}

/// Fold this frame's held-key state into the game: `keys` is the held state,
/// and `key_edge` gets a rising edge OR'd in (update_game clears the ones it
/// consumes, matching the C event model). `prev_down` carries last frame's
/// state across the call. Separate from the window loop so the edge detection
/// can be tested without a display.
fn apply_input(g: &mut Game, down: &[bool; K_COUNT], prev_down: &mut [bool; K_COUNT]) {
    for action in 0..K_COUNT {
        if down[action] && !prev_down[action] {
            g.key_edge[action] = true;
        }
        g.keys[action] = down[action];
        prev_down[action] = down[action];
    }
}

/// Windowed loop via minifb (handles the 2x upscale + present).
fn run_windowed(g: &mut Game, bot: bool, max_frames: i64) -> u64 {
    // At 1x the 640x400 frame is doubled by minifb to fill the usual window;
    // above that the frame is already window-sized and shown 1:1.
    let (win_scale, win_w, win_h) = if g.scale == 1 { (Scale::X2, SCREEN_W, SCREEN_H) } else { (Scale::X1, g.fb_w, g.fb_h) };
    // A frame that already fills the (fixed-size) window is copied as is.
    // minifb's default, Stretch, runs a linear resize even at 1:1, which
    // cost ~0.5 ms of a ~2.9 ms present at 1280x800.
    let scale_mode = if g.scale > 1 { ScaleMode::UpperLeft } else { ScaleMode::Stretch };
    let mut window = Window::new(
        "Doom Clone",
        win_w,
        win_h,
        WindowOptions {
            scale: win_scale,
            scale_mode,
            resize: false,
            ..WindowOptions::default()
        },
    )
    .unwrap_or_else(|e| {
        eprintln!("Failed to open window ({e}). Try --headless.");
        std::process::exit(1);
    });
    window.set_target_fps(60);

    let mut prev = Instant::now();
    let mut frames = 0u64;
    let mut prev_down = [false; K_COUNT];
    let mut shown_level = -1;

    while g.running && window.is_open() {
        let mut down = [false; K_COUNT];
        for &(action, phys) in KEYMAP {
            down[action] = phys.iter().any(|&k| window.is_key_down(k));
        }
        apply_input(g, &down, &mut prev_down);

        let now = Instant::now();
        let dt = (now - prev).as_secs_f64().min(0.05);
        prev = now;

        if bot {
            g.bot_think(dt);
        }
        g.update_game(dt);
        g.render_frame();
        g.audio.tick(dt);

        window
            .update_with_buffer(&g.pixels, g.fb_w, g.fb_h)
            .unwrap();

        // Once a level is on screen, get the next one's sky ready. Building it
        // at the level change held up that frame by some 15 ms.
        if g.level != shown_level {
            shown_level = g.level;
            textures::prepare_sky(g.level as usize + 1);
        }

        frames += 1;
        if max_frames > 0 && frames >= max_frames as u64 {
            g.running = false;
        }
    }
    frames
}
