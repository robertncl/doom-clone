//! Software sound synthesis plus output by piping raw PCM to an external player
//! (`paplay`/`aplay`/`play`/`sox`). If none is found, audio is a silent no-op —
//! the game runs fine without it. (There's no native Windows audio backend, and
//! none of those players exist on Windows, so audio stays silent there.)

use crate::constants::*;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::time::{Duration, Instant};

pub(crate) const AUDIO_RATE: f64 = 22050.0;
pub(crate) const MAX_SOUNDS: usize = 16;
pub(crate) const AUDIO_BUF_MAX: usize = 4096;
/// Frames of sound that may wait for the player before new ones are dropped.
const QUEUE_FRAMES: usize = 8;
/// How long [`Audio::shutdown`] lets the player finish before killing it.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// External players to try, in order; each reads raw s16le mono on stdin.
/// The first one that launches wins.
const PLAYERS: &[(&str, &[&str])] = &[
    ("paplay", &["--raw", "--format=s16le", "--rate=22050", "--channels=1", "--latency-msec=80"]),
    ("aplay", &["-q", "-t", "raw", "-f", "S16_LE", "-r", "22050", "-c", "1", "--buffer-time=80000"]),
    ("play", &["-q", "-t", "raw", "-r", "22050", "-c", "1", "-e", "signed", "-b", "16", "-"]),
    ("sox", &["-q", "-t", "raw", "-r", "22050", "-c", "1", "-e", "signed", "-b", "16", "-", "-d"]),
];

pub(crate) const SOUND_DUR: [f64; SND_KIND_MAX] =
    [0.20, 0.15, 0.50, 0.30, 0.25, 0.35, 0.35, 0.90, 1.60, 0.40, 0.70];

#[derive(Clone, Copy, Default)]
struct ActiveSound {
    kind: usize,
    t: f64,
    active: bool,
    seed: u32,
}

pub struct Audio {
    sounds: [ActiveSound; MAX_SOUNDS],
    pub(crate) ok: bool,
    rng: u32,
    child: Option<Child>,
    /// Feeds the thread that writes to the player's stdin. The write blocks
    /// when the player stops reading, so it must not happen on the game loop.
    queue: Option<SyncSender<Vec<u8>>>,
}

/// Every file called `bin` in the absolute directories of `path` (a `PATH`
/// value), in order. Relative and empty entries are skipped: they mean the
/// working directory, where a planted `paplay` would run as the player.
pub(crate) fn player_paths(bin: &str, path: &std::ffi::OsStr) -> Vec<PathBuf> {
    let file = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .filter(|p| p.is_file())
        .collect()
}

fn audio_noise(s: &mut u32) -> u32 {
    *s = s.wrapping_mul(1664525).wrapping_add(1013904223);
    *s
}

pub(crate) fn sound_sample(kind: usize, t: f64, seed: &mut u32) -> f64 {
    let tau = 2.0 * std::f64::consts::PI;
    match kind {
        SND_SHOOT => {
            let env = (-t * 18.0).exp();
            let n = ((audio_noise(seed) >> 16) as i32 - 32768) as f64 / 32768.0;
            let boom = (t * 100.0 * tau).sin() * env * 0.7;
            n * env * 0.9 + boom
        }
        SND_HIT => {
            let env = (-t * 14.0).exp();
            let mut freq = 240.0 - t * 380.0;
            if freq < 40.0 {
                freq = 40.0;
            }
            (t * freq * tau).sin() * env
        }
        SND_DEATH => {
            let env = (-t * 4.0).exp();
            let n = ((audio_noise(seed) >> 16) as i32 - 32768) as f64 / 32768.0;
            let mut freq = 360.0 - t * 500.0;
            if freq < 50.0 {
                freq = 50.0;
            }
            (t * freq * tau).sin() * env * 0.5 + n * env * 0.35
        }
        SND_PICKUP_HEALTH => {
            let env = (-t * 6.0).exp();
            let freq = 700.0 + t * 1600.0;
            (t * freq * tau).sin() * env * 0.8
        }
        SND_PICKUP_AMMO => {
            let env = (-t * 11.0).exp();
            let f1 = (t * 1500.0 * tau).sin();
            let f2 = (t * 2300.0 * tau).sin();
            (f1 + f2 * 0.5) * env * 0.6
        }
        SND_FIREBALL => {
            let env = (-t * 5.0).exp() * (1.0 - (-t * 28.0).exp());
            let n = ((audio_noise(seed) >> 16) as i32 - 32768) as f64 / 32768.0;
            let lf = (t * 180.0 * tau).sin() * 0.4;
            n * env * 0.9 + lf * env
        }
        SND_PLAYER_HURT => {
            let env = (-t * 7.0).exp();
            let n = ((audio_noise(seed) >> 16) as i32 - 32768) as f64 / 32768.0;
            let freq = 380.0 + (t * 30.0).sin() * 80.0;
            (t * freq * tau).sin() * env * 0.5 + n * env * 0.35
        }
        SND_LEVEL_CLEAR => {
            let env = (-t * 1.4).exp();
            let freqs = [523.25, 659.25, 783.99];
            let mut idx = (t * 6.0) as usize;
            if idx > 2 {
                idx = 2;
            }
            (t * freqs[idx] * tau).sin() * env * 0.6
        }
        SND_GAME_OVER => {
            let env = (-t * 0.8).exp();
            let freq = 220.0 * 0.5f64.powf(t / 0.7);
            (t * freq * tau).sin() * env * 0.8
        }
        SND_PICKUP_WEAPON => {
            // A confident rising two-note chime — heavier than the ammo blip.
            let env = (-t * 5.0).exp();
            let freq = if t < 0.12 { 500.0 } else { 750.0 };
            let click = ((audio_noise(seed) >> 16) as i32 - 32768) as f64 / 32768.0;
            (t * freq * tau).sin() * env * 0.7 + click * (-t * 40.0).exp() * 0.3
        }
        SND_EXPLOSION => {
            // A barrel going up: a noise crack over a low body that decays
            // slowly into a rumble.
            let crack = (-t * 26.0).exp();
            let body = (-t * 3.2).exp();
            let n = ((audio_noise(seed) >> 16) as i32 - 32768) as f64 / 32768.0;
            let mut freq = 90.0 - t * 60.0;
            if freq < 30.0 {
                freq = 30.0;
            }
            n * (crack * 0.7 + body * 0.35) + (t * freq * tau).sin() * body * 0.6
        }
        _ => 0.0,
    }
}

impl Audio {
    pub fn new() -> Audio {
        Audio {
            sounds: [ActiveSound::default(); MAX_SOUNDS],
            ok: false,
            rng: 0x2545_F491,
            child: None,
            queue: None,
        }
    }

    pub fn play(&mut self, kind: usize) {
        if !self.ok || kind >= SND_KIND_MAX {
            return;
        }
        for s in self.sounds.iter_mut() {
            if !s.active {
                self.rng = self.rng.wrapping_mul(1103515245).wrapping_add(12345);
                s.kind = kind;
                s.t = 0.0;
                s.active = true;
                s.seed = ((self.rng >> 8) & 0xFFFF) | 1;
                return;
            }
        }
    }

    pub fn init(&mut self) {
        self.init_with(PLAYERS);
    }

    /// Open the first of `candidates` that launches. Split out from [`init`] so
    /// a test can point it at a program that is guaranteed to exist.
    pub(crate) fn init_with(&mut self, candidates: &[(&str, &[&str])]) {
        self.shutdown(); // never leave an earlier player behind
        let path = std::env::var_os("PATH").unwrap_or_default();
        for (bin, args) in candidates {
            for exe in player_paths(bin, &path) {
                let spawned = Command::new(exe)
                    .args(*args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                let Ok(mut child) = spawned else { continue };
                let stdin = child.stdin.take();
                self.child = Some(child);
                let (tx, rx) = sync_channel::<Vec<u8>>(QUEUE_FRAMES);
                let writer = std::thread::Builder::new().name("audio".into()).spawn(move || {
                    let Some(mut stdin) = stdin else { return };
                    // Ends when the queue closes or the player goes away.
                    while let Ok(bytes) = rx.recv() {
                        if stdin.write_all(&bytes).is_err() {
                            return;
                        }
                    }
                });
                if writer.is_err() {
                    self.shutdown();
                    return;
                }
                self.queue = Some(tx);
                self.ok = true;
                return;
            }
        }
    }

    /// Close the player's input, give it a moment to play out what it has,
    /// then kill it if it is still there, and reap it either way.
    pub fn shutdown(&mut self) {
        self.ok = false;
        self.queue = None; // the writer drains the queue, then closes the pipe
        let Some(mut child) = self.child.take() else { return };
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Process id of the running player, if any.
    #[cfg(test)]
    pub(crate) fn player_pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    pub(crate) fn mix_samples(&mut self, buf: &mut [i16]) {
        let count = buf.len();
        for (i, slot) in buf.iter_mut().enumerate() {
            let sample_time = i as f64 / AUDIO_RATE;
            let mut mix = 0.0;
            for s in self.sounds.iter_mut() {
                if !s.active {
                    continue;
                }
                let st = s.t + sample_time;
                if st >= SOUND_DUR[s.kind] {
                    continue;
                }
                mix += sound_sample(s.kind, st, &mut s.seed);
            }
            if mix > 1.0 {
                mix = 1.0;
            }
            if mix < -1.0 {
                mix = -1.0;
            }
            *slot = (mix * 28000.0) as i16;
        }
        let advance = count as f64 / AUDIO_RATE;
        for s in self.sounds.iter_mut() {
            if !s.active {
                continue;
            }
            s.t += advance;
            if s.t >= SOUND_DUR[s.kind] {
                s.active = false;
            }
        }
    }

    pub fn tick(&mut self, dt: f64) {
        if !self.ok || dt <= 0.0 {
            return;
        }
        let mut samples = (dt * AUDIO_RATE + 0.5) as usize;
        if samples == 0 {
            return;
        }
        if samples > AUDIO_BUF_MAX {
            samples = AUDIO_BUF_MAX;
        }
        let mut buf = [0i16; AUDIO_BUF_MAX];
        self.mix_samples(&mut buf[..samples]);

        let Some(queue) = &self.queue else { return };
        let bytes: Vec<u8> = buf[..samples].iter().flat_map(|s| s.to_le_bytes()).collect();
        match queue.try_send(bytes) {
            // A full queue means the player has stalled: lose this frame of
            // sound rather than hold up the game.
            Ok(()) | Err(TrySendError::Full(_)) => {}
            // The writer hit a broken pipe: the player is gone, stop quietly.
            Err(TrySendError::Disconnected(_)) => self.ok = false,
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self::new()
    }
}
