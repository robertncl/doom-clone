//! The persistent render thread pool.

use crate::pool::Pool;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[test]
fn every_thread_runs_the_task_once_per_run() {
    for threads in [1, 2, 5, 8] {
        let mut pool = Pool::new(threads);
        assert_eq!(pool.threads(), threads);
        for _ in 0..50 {
            let calls = AtomicUsize::new(0);
            let names = Mutex::new(HashSet::new());
            pool.run(&|| {
                calls.fetch_add(1, Ordering::SeqCst);
                names.lock().unwrap().insert(std::thread::current().id());
            });
            assert_eq!(calls.load(Ordering::SeqCst), threads);
            assert_eq!(names.lock().unwrap().len(), threads, "each call is on its own thread");
        }
    }
}

#[test]
fn a_task_can_borrow_from_the_caller_and_share_out_work() {
    // The render loop's shape: borrowed data, and a queue the threads drain.
    let mut pool = Pool::new(4);
    let mut out = vec![0u32; 1000];
    let queue = Mutex::new(out.chunks_mut(7).enumerate());
    let base = 3u32;
    pool.run(&|| loop {
        let next = queue.lock().unwrap().next();
        match next {
            Some((i, chunk)) => chunk.iter_mut().for_each(|v| *v = base + i as u32),
            None => break,
        }
    });
    drop(queue);
    assert!(out.iter().enumerate().all(|(j, &v)| v == base + (j / 7) as u32));
}

#[test]
fn waking_without_running_is_harmless() {
    let mut pool = Pool::new(3);
    pool.wake();
    pool.wake();
    let calls = AtomicUsize::new(0);
    pool.run(&|| {
        calls.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    pool.wake();
    // Dropped while the helpers may still be spinning for a task.
}

#[test]
fn a_panicking_helper_is_reported_and_the_pool_keeps_working() {
    let mut pool = Pool::new(3);
    let caller = std::thread::current().id();
    let hit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.run(&|| {
            if std::thread::current().id() != caller {
                panic!("boom");
            }
        })
    }));
    assert!(hit.is_err(), "a helper's panic must surface in run");
    let calls = AtomicUsize::new(0);
    pool.run(&|| {
        calls.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn running_a_task_needs_the_pool_to_itself() {
    // `run` lends a borrowed closure to other threads, which is only sound
    // with one task at a time. The signature is what enforces that, so pin
    // it: this line stops compiling if `run` goes back to taking `&self`.
    let run: fn(&mut Pool, &(dyn Fn() + Sync)) = Pool::run;
    let calls = AtomicUsize::new(0);
    run(&mut Pool::new(2), &|| {
        calls.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_game_keeps_its_pool_and_restarts_it_when_the_thread_count_changes() {
    let mut g = super::new_game();
    g.load_level(0);
    g.show_intro = false;
    g.threads = 4;
    g.render_frame();
    assert_eq!(g.pool.as_ref().map(|p| p.threads()), Some(4));
    g.threads = 3;
    g.render_frame();
    assert_eq!(g.pool.as_ref().map(|p| p.threads()), Some(3));
    g.threads = 1;
    g.render_frame();
    assert!(g.pool.is_none(), "one thread needs no helpers");
}
