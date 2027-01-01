//! The central `Game` struct — all the shared game state lives here, plus
//! map access, movement, RNG, and high-score handling.

use crate::audio::Audio;
use crate::constants::*;
use crate::difficulty::SKILL_NORMAL;
use crate::lighting::{Environment, Flash, MAX_FLASHES};
use crate::textures::Textures;
use crate::types::*;
use std::io::{BufRead, Read, Write};

pub struct Game {
    pub keys: [bool; K_COUNT],
    pub key_edge: [bool; K_COUNT],
    pub running: bool,
    pub muzzle_flash: i32,
    pub level: i32,
    pub level_enemy_count: i32,
    pub show_intro: bool,
    pub score: i32,
    pub score_saved: bool,
    pub final_rank: i32,
    pub level_bonus_given: bool,
    pub high_scores: [i32; MAX_HIGHSCORES],
    pub level_clear_timer: f64,
    pub pain_flash: f64,
    pub global_time: f64,
    /// Fractional lava damage carried between frames, so a burn of
    /// `HAZARD_DPS` applies smoothly instead of once per whole point.
    pub hazard_burn: f64,
    /// Cooldown so a long lava crossing doesn't retrigger the hurt sound every
    /// time another whole point of burn lands.
    pub hazard_snd_t: f64,
    /// Difficulty, `SKILL_*` (see difficulty.rs). Survives restarts.
    pub skill: usize,
    /// Display language, `LANG_*` (see i18n.rs). Survives restarts.
    pub lang: usize,

    pub player: Player,
    pub enemies: [Enemy; MAX_ENEMIES],
    pub fireballs: [Fireball; MAX_FIREBALLS],
    pub parts: [Particle; MAX_PARTICLES],
    pub pickups: [Pickup; MAX_PICKUPS],
    pub barrels: [Barrel; MAX_BARRELS],

    /// Framebuffer pixels per logical pixel, each way. The 3D view renders at
    /// this resolution; the HUD is drawn in logical pixels and scaled up.
    pub scale: usize,
    /// Framebuffer size: `SCREEN_W * scale` by `SCREEN_H * scale`.
    pub fb_w: usize,
    pub fb_h: usize,
    /// Threads the view is rendered on (1 = everything on the caller's).
    pub threads: usize,
    /// Render helpers, started on the first multi-threaded frame and kept
    /// for the next (restarted if `threads` changes).
    pub(crate) pool: Option<crate::pool::Pool>,
    pub pixels: Vec<u32>,
    pub depth: Vec<f64>,
    /// This frame's wall per framebuffer column (see `render.rs`).
    pub cols: Vec<crate::render::WallCol>,
    /// Rows each screen column's wall band covers (top and bottom, inclusive),
    /// so the floor pass can skip pixels a wall already painted.
    pub wall_top: Vec<i32>,
    pub wall_bot: Vec<i32>,
    /// Current level's working map (walls + cleared floor cells), as ASCII bytes.
    pub cur_map: [[u8; MAP_W]; MAP_H],

    /// Shared, immutable texture set (built once per process).
    pub tex: &'static Textures,
    /// The current level's dressing and lighting (see `lighting.rs`).
    pub env: Environment,
    /// Light bursts from explosions, fading out.
    pub flashes: [Flash; MAX_FLASHES],
    /// Light at the player this frame, so the gun in hand dims and tints with
    /// the room it is in.
    pub gun_light: [i32; 3],
    pub audio: Audio,
    pub bot: Bot,
    /// Where the high-score table is kept. A field rather than a hard-wired
    /// constant so a test can point it at a scratch file instead of stomping
    /// the one in the working directory.
    pub score_file: String,
    /// Whether a finished run is written to `score_file`. Off when the bot
    /// plays: it restarts for ever, and its scores would soon push every one
    /// of the player's out of the table.
    pub save_scores: bool,
    rng: u32,
}

impl Game {
    pub fn new() -> Game {
        Game {
            keys: [false; K_COUNT],
            key_edge: [false; K_COUNT],
            running: true,
            muzzle_flash: 0,
            level: 0,
            level_enemy_count: 0,
            show_intro: true,
            score: 0,
            score_saved: false,
            final_rank: 0,
            level_bonus_given: false,
            high_scores: [0; MAX_HIGHSCORES],
            level_clear_timer: 0.0,
            pain_flash: 0.0,
            global_time: 0.0,
            hazard_burn: 0.0,
            hazard_snd_t: 0.0,
            skill: SKILL_NORMAL,
            lang: crate::i18n::LANG_EN,
            player: Player::default(),
            enemies: [Enemy::default(); MAX_ENEMIES],
            fireballs: [Fireball::default(); MAX_FIREBALLS],
            parts: [Particle::default(); MAX_PARTICLES],
            pickups: [Pickup::default(); MAX_PICKUPS],
            barrels: [Barrel::default(); MAX_BARRELS],
            scale: 1,
            fb_w: SCREEN_W,
            fb_h: SCREEN_H,
            threads: 1,
            pool: None,
            pixels: vec![0; SCREEN_W * SCREEN_H],
            depth: vec![0.0; SCREEN_W],
            cols: vec![crate::render::WallCol::EMPTY; SCREEN_W],
            wall_top: vec![SCREEN_H as i32 / 2; SCREEN_W],
            wall_bot: vec![SCREEN_H as i32 / 2; SCREEN_W],
            cur_map: [[b'.'; MAP_W]; MAP_H],
            tex: Textures::shared(),
            env: Environment::default(),
            flashes: [Flash::default(); MAX_FLASHES],
            gun_light: [crate::lighting::LIGHT_ONE; 3],
            audio: Audio::new(),
            bot: Bot::default(),
            score_file: HIGHSCORE_FILE.to_string(),
            save_scores: true,
            // The RNG only drives cosmetic randomness (blood directions, imp
            // fire cadence), but those feed back into the bot's marginal
            // fights; this default is the one the demo bot clears all nine
            // levels on. Override with DOOM_SEED for reproducible alternates.
            rng: std::env::var("DOOM_SEED")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(2),
        }
    }

    /// Resize the framebuffer to `scale` times the logical 640x400 (clamped
    /// to 1..=`MAX_SCALE`). The picture is redrawn from scratch next frame.
    pub fn set_scale(&mut self, scale: usize) {
        self.scale = scale.clamp(1, MAX_SCALE);
        self.fb_w = SCREEN_W * self.scale;
        self.fb_h = SCREEN_H * self.scale;
        self.pixels = vec![0; self.fb_w * self.fb_h];
        self.depth = vec![0.0; self.fb_w];
        self.cols = vec![crate::render::WallCol::EMPTY; self.fb_w];
        self.wall_top = vec![self.fb_h as i32 / 2; self.fb_w];
        self.wall_bot = vec![self.fb_h as i32 / 2; self.fb_w];
    }

    // ---- RNG (replaces libc rand(); the exact sequence is unimportant) ----

    pub fn rand_u32(&mut self) -> u32 {
        self.rng = self.rng.wrapping_mul(1103515245).wrapping_add(12345);
        self.rng
    }

    /// Uniform f64 in [0, 1).
    pub fn rand_f64(&mut self) -> f64 {
        (self.rand_u32() >> 8) as f64 / (1u32 << 24) as f64
    }

    // ---- Map access ----

    pub fn map_wall_type(&self, mx: i32, my: i32) -> usize {
        if mx < 0 || mx >= MAP_W as i32 || my < 0 || my >= MAP_H as i32 {
            return WALL_STONE;
        }
        match self.cur_map[my as usize][mx as usize] {
            b'#' => WALL_STONE,
            b'=' => WALL_BRICK,
            b'B' => WALL_METAL,
            b'D' => WALL_WOOD,
            b'H' => WALL_HELL,
            b'T' => WALL_TECH,
            _ => WALL_NONE,
        }
    }

    pub fn map_blocked(&self, mx: i32, my: i32) -> bool {
        self.map_wall_type(mx, my) != WALL_NONE
    }

    /// True for lava tiles: walkable, but they burn anything standing on them.
    /// Out-of-bounds is not hazardous (it's solid wall anyway).
    pub fn map_hazard(&self, mx: i32, my: i32) -> bool {
        if mx < 0 || mx >= MAP_W as i32 || my < 0 || my >= MAP_H as i32 {
            return false;
        }
        self.cur_map[my as usize][mx as usize] == b'~'
    }

    pub fn reset_transients(&mut self) {
        self.enemies = [Enemy::default(); MAX_ENEMIES];
        self.fireballs = [Fireball::default(); MAX_FIREBALLS];
        self.parts = [Particle::default(); MAX_PARTICLES];
        self.pickups = [Pickup::default(); MAX_PICKUPS];
        self.barrels = [Barrel::default(); MAX_BARRELS];
        self.flashes = [Flash::default(); MAX_FLASHES];
        self.hazard_burn = 0.0;
    }

    pub fn reset_game(&mut self) {
        self.player.health = 100;
        self.player.armor = 0;
        self.player.ammo = 50;
        self.player.weapon = WP_PISTOL;
        self.player.weapons = [true, false, false]; // start with the pistol only
        self.score = 0;
        self.score_saved = false;
        self.final_rank = 0;
        self.load_level(0);
    }

    // ---- Movement ----

    /// Attempts to move to (nx, ny), sliding along walls one axis at a time.
    /// Returns a bitmask: bit 0 set if the X move succeeded, bit 1 if Y did.
    ///
    /// Only the *leading* edge of the body is tested. Checking the trailing edge
    /// as well would also veto moves that pull the body back out of a wall it
    /// already overlaps — which is reachable, because sliding along one axis can
    /// carry you sideways into the other axis's pad band. Once there, every step
    /// was rejected and the velocity zeroed, so the body could never build up the
    /// single large step needed to escape: it stuck to the wall permanently.
    pub fn try_move(&mut self, nx: f64, ny: f64) -> i32 {
        let pad = 0.18;
        let mut moved = 0;
        let lead_x = if nx > self.player.x { nx + pad } else { nx - pad };
        if !self.map_blocked(lead_x as i32, self.player.y as i32) {
            self.player.x = nx;
            moved |= 1;
        }
        let lead_y = if ny > self.player.y { ny + pad } else { ny - pad };
        if !self.map_blocked(self.player.x as i32, lead_y as i32) {
            self.player.y = ny;
            moved |= 2;
        }
        moved
    }

    pub fn all_enemies_dead(&self) -> bool {
        !self.enemies.iter().any(|e| e.alive)
    }

    // ---- High scores ----

    pub fn load_high_scores(&mut self) {
        self.high_scores = [0; MAX_HIGHSCORES];
        // Regular files only: opening a FIFO blocks forever, and a device such
        // as /dev/zero never ends a line. The byte cap covers an oversized
        // regular file — the real table is a few dozen bytes.
        match std::fs::metadata(&self.score_file) {
            Ok(m) if m.is_file() => {}
            _ => return,
        }
        if let Ok(f) = std::fs::File::open(&self.score_file) {
            let reader = std::io::BufReader::new(f.take(SCORE_FILE_MAX));
            for (i, line) in reader.lines().enumerate() {
                if i >= MAX_HIGHSCORES {
                    break;
                }
                match line {
                    Ok(s) => match s.trim().parse::<i32>() {
                        Ok(v) => self.high_scores[i] = v.max(0),
                        Err(_) => break,
                    },
                    Err(_) => break,
                }
            }
        }
        // `submit_score` relies on the table running high to low, which a
        // hand-edited or damaged file need not.
        self.high_scores.sort_unstable_by(|a, b| b.cmp(a));
    }

    /// Write the table to a fresh temp file beside the real one, then rename it
    /// into place. `File::create` on the real path would follow a symlink
    /// planted there and truncate whatever it points at (the file sits in the
    /// working directory, which may not be the player's own). `create_new`
    /// refuses any existing path, symlinks included, and `rename` replaces the
    /// link itself rather than its target. A crash mid-write also can no longer
    /// leave a half-written table behind.
    pub fn save_high_scores(&self) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let tmp = format!("{}.{}.{}.tmp", self.score_file, std::process::id(), nanos);
        let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) else {
            return; // couldn't get a fresh file: skip the save, clobber nothing
        };
        let mut body = String::new();
        for s in &self.high_scores {
            body.push_str(&format!("{}\n", s));
        }
        let wrote = f.write_all(body.as_bytes()).and_then(|_| f.sync_all());
        drop(f); // close before the rename (Windows won't move an open file)
        if wrote.is_err() || std::fs::rename(&tmp, &self.score_file).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Inserts score; returns 1-based rank if it made the list, else 0. The
    /// table goes to disk only if `save_scores` is on.
    pub fn submit_score(&mut self, s: i32) -> i32 {
        for i in 0..MAX_HIGHSCORES {
            if s > self.high_scores[i] {
                for j in (i + 1..MAX_HIGHSCORES).rev() {
                    self.high_scores[j] = self.high_scores[j - 1];
                }
                self.high_scores[i] = s;
                if self.save_scores {
                    self.save_high_scores();
                }
                return (i + 1) as i32;
            }
        }
        0
    }
}

impl Default for Game {
    fn default() -> Self {
        Self::new()
    }
}
