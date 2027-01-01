//! A persistent pool of render threads.
//!
//! The view used to be rendered under `std::thread::scope`, which starts and
//! joins every helper thread on every frame. On the development machine that
//! alone cost ~0.4 ms of a ~1.3 ms frame at 8 threads. The pool starts its
//! helpers once and parks them between frames.
//!
//! Handing out a task is a store to an atomic plus one `unpark` per helper,
//! and the last helper to finish unparks the caller. A mutex and condition
//! variable were tried first: every woken helper then queued on the one lock,
//! which put back about half of what the pool had saved.
//!
//! [`Pool::run`] lends a borrowed closure to the helpers for the duration of
//! one call. That is the one `unsafe` in the game: the closure's lifetime is
//! erased to hand it across threads, and `run` does not return, or unwind,
//! until every helper is done with it. That is the contract
//! `std::thread::scope` keeps, and what makes the borrow sound.
//!
//! The pool has room for one task at a time, so `run` takes `&mut self`. With
//! `&self`, two threads could call it at once, or a task could call it again:
//! the second call would overwrite the first one's task and count of busy
//! helpers, and either call could then return while a helper was still using
//! the closure it had lent.

// Denied everywhere else (see Cargo.toml).
#![allow(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, Thread};

/// How long a woken helper spins waiting for a task before it parks again.
const WAKE_SPIN: std::time::Duration = std::time::Duration::from_millis(2);

/// A task the pool runs, with its lifetime erased. Only [`Pool::run`] makes
/// one, and it outlives every use (see the module docs).
#[derive(Clone, Copy)]
struct TaskPtr(*const (dyn Fn() + Sync + 'static));

// SAFETY: the pointee is `Sync`, so calling it from several threads at once is
// allowed; the pointer is only dereferenced while `Pool::run` keeps it alive.
unsafe impl Send for TaskPtr {}

struct Shared {
    /// The current task. Written by `run` before `generation` is bumped and
    /// read by helpers after they see the new generation, so the lock is
    /// never contended; it only makes the hand-over safe to write down.
    task: Mutex<Option<TaskPtr>>,
    /// Bumped by every `run`, so a helper runs each task exactly once.
    generation: AtomicU64,
    /// Helpers still working on the current task.
    busy: AtomicUsize,
    /// A helper's call panicked; `run` re-raises it.
    panicked: AtomicBool,
    shutdown: AtomicBool,
    /// Set by `wake`, cleared when the task is handed out: helpers only spin
    /// for a task while it is set, so a stale wake-up never spins.
    armed: AtomicBool,
    /// The thread inside `run`, which the last helper to finish unparks.
    caller: Mutex<Option<Thread>>,
}

/// Threads that each call the same task once per [`Pool::run`].
pub struct Pool {
    shared: Arc<Shared>,
    helpers: Vec<JoinHandle<()>>,
}

impl Pool {
    /// A pool of `threads` threads in all: the caller's plus `threads - 1`
    /// helpers. If the system won't start that many, the pool makes do with
    /// the ones it got; [`Pool::threads`] says how many that is.
    pub fn new(threads: usize) -> Pool {
        let shared = Arc::new(Shared {
            task: Mutex::new(None),
            generation: AtomicU64::new(0),
            busy: AtomicUsize::new(0),
            panicked: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            armed: AtomicBool::new(false),
            caller: Mutex::new(None),
        });
        let helpers = (1..threads.max(1))
            .map_while(|i| {
                let shared = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name(format!("render-{i}"))
                    .spawn(move || helper(&shared))
                    .ok()
            })
            .collect();
        Pool { shared, helpers }
    }

    /// Get the helpers out of their sleep ahead of the next [`Pool::run`],
    /// so they are spinning on the task when it comes rather than paying a
    /// full wake-up then. They park again if nothing comes within
    /// [`WAKE_SPIN`].
    pub fn wake(&self) {
        self.shared.armed.store(true, Ordering::SeqCst);
        for h in &self.helpers {
            h.thread().unpark();
        }
    }

    /// Threads in the pool, the caller's included.
    pub fn threads(&self) -> usize {
        self.helpers.len() + 1
    }

    /// Call `task` once on every thread of the pool, the caller's included,
    /// and return when every call has finished. A panic in a helper's call is
    /// raised again here, once all calls are done.
    ///
    /// `&mut self` is part of what makes this sound, not a convenience: it
    /// rules out a second `run` while this one's task is lent out.
    pub fn run(&mut self, task: &(dyn Fn() + Sync)) {
        if self.helpers.is_empty() {
            task();
            return;
        }
        let sh = &*self.shared;
        // SAFETY: only the lifetime changes. `_done` waits, on return and on
        // unwind alike, until no helper is using the task any more, so every
        // use of the pointer happens while `task` is still borrowed here. No
        // other `run` can replace the task or reset `busy` in the meantime,
        // because this one holds the pool exclusively.
        let erased = unsafe { std::mem::transmute::<&(dyn Fn() + Sync), &'static (dyn Fn() + Sync)>(task) };
        *lock(&sh.task) = Some(TaskPtr(erased));
        *lock(&sh.caller) = Some(std::thread::current());
        sh.busy.store(self.helpers.len(), Ordering::SeqCst);
        sh.generation.fetch_add(1, Ordering::SeqCst);
        sh.armed.store(false, Ordering::SeqCst);
        for h in &self.helpers {
            h.thread().unpark();
        }
        let _done = WaitForHelpers(sh);
        task();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // Nothing panics while holding these locks, but don't wedge if it did.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Blocks until the helpers have finished the current task, then forgets it.
/// A drop guard so an unwinding caller still waits.
struct WaitForHelpers<'a>(&'a Shared);

impl Drop for WaitForHelpers<'_> {
    fn drop(&mut self) {
        let sh = self.0;
        // By the time the caller's own share is done the others are nearly
        // done too: spin a little before paying for a park.
        let mut spins = 0u32;
        while sh.busy.load(Ordering::SeqCst) > 0 {
            if spins < 2000 {
                spins += 1;
                std::hint::spin_loop();
            } else {
                // Spurious wake-ups are fine: the loop checks again.
                std::thread::park();
            }
        }
        *lock(&sh.task) = None;
        if sh.panicked.swap(false, Ordering::SeqCst) && !std::thread::panicking() {
            panic!("a render thread panicked");
        }
    }
}

fn helper(sh: &Shared) {
    let mut seen = 0;
    loop {
        if sh.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let generation = sh.generation.load(Ordering::SeqCst);
        if generation != seen {
            seen = generation;
            let task = lock(&sh.task).expect("every generation comes with a task");
            // SAFETY: `run` keeps the task alive until `busy` reaches zero,
            // and this helper only decrements it after the call has returned.
            let ok = catch_unwind(AssertUnwindSafe(|| unsafe { (*task.0)() })).is_ok();
            if !ok {
                sh.panicked.store(true, Ordering::SeqCst);
            }
            if sh.busy.fetch_sub(1, Ordering::SeqCst) == 1 {
                if let Some(t) = lock(&sh.caller).as_ref() {
                    t.unpark();
                }
            }
            continue;
        }
        // Nothing to do: sleep. After `wake` a task is on its way, so spin
        // for it a while before sleeping again. Any other wake-up (a stale
        // one from `run`, or spurious) goes straight back to sleep: between
        // frames the helpers must not burn a core each.
        std::thread::park();
        let t0 = std::time::Instant::now();
        while sh.armed.load(Ordering::SeqCst)
            && sh.generation.load(Ordering::SeqCst) == seen
            && !sh.shutdown.load(Ordering::SeqCst)
            && t0.elapsed() < WAKE_SPIN
        {
            for _ in 0..64 {
                std::hint::spin_loop();
            }
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        for h in self.helpers.drain(..) {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}
