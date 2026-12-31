//! Prométhée: keeping the GL context current between two calls.
//!
//! Making a context current, then not, costs far more than most of the calls
//! in between. A thread that calls [`keep_current`] leaves the context current
//! when it unlocks it, so its next lock is free. Another thread that wants the
//! context says so ([`WAITERS`]) and gets it at the next unlock, or when the
//! thread stops keeping it.
//!
//! The keeping thread must never wait for a thread that wants the context. In
//! Prométhée only pipeline compilation runs elsewhere, and it holds no wgpu
//! lock while it waits.

use alloc::boxed::Box;
use core::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
    time::Duration,
};
use std::{thread_local, time::Instant};

use parking_lot::{Condvar, Mutex};

/// A context left current on this thread.
struct Kept {
    context: usize,
    /// What it draws to, if several are possible.
    device: usize,
    unmake: Box<dyn Fn()>,
}

thread_local! {
    /// This thread asked to keep the context.
    static KEEP: Cell<bool> = const { Cell::new(false) };
    static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
}

/// Context left current on a thread that does not hold its lock.
static PARKED: Mutex<usize> = Mutex::new(0);
static FREED: Condvar = Condvar::new();
static WAITERS: AtomicU32 = AtomicU32::new(0);

static LOCKS: AtomicU64 = AtomicU64::new(0);
static SWITCHES: AtomicU64 = AtomicU64::new(0);
static NANOS: AtomicU64 = AtomicU64::new(0);

/// Locks, context switches, and time spent switching, since last asked.
pub fn context_stats() -> (u64, u64, Duration) {
    (
        LOCKS.swap(0, Ordering::Relaxed),
        SWITCHES.swap(0, Ordering::Relaxed),
        Duration::from_nanos(NANOS.swap(0, Ordering::Relaxed)),
    )
}

pub(super) fn timed<T>(switch: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let done = switch();
    SWITCHES.fetch_add(1, Ordering::Relaxed);
    NANOS.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
    done
}

/// Starts or stops keeping the context current on this thread. Call it with
/// `false` before the thread goes idle: others may be waiting.
pub fn keep_current(keep: bool) {
    KEEP.set(keep);
    if !keep {
        if let Some(kept) = KEPT.take() {
            timed(&kept.unmake);
            free();
        }
    }
}

fn free() {
    *PARKED.lock() = 0;
    FREED.notify_all();
}

/// Is `context` still current here, on `device`?
pub(super) fn is_kept(context: usize, device: usize) -> bool {
    LOCKS.fetch_add(1, Ordering::Relaxed);
    KEPT.with_borrow(|kept| {
        kept.as_ref()
            .is_some_and(|kept| (kept.context, kept.device) == (context, device))
    })
}

/// Something else takes the place of the kept context on this thread.
pub(super) fn forget() {
    if KEPT.take().is_some() {
        free();
    }
}

pub(super) fn parked_elsewhere(context: usize) -> bool {
    let here = KEPT.with_borrow(|kept| kept.as_ref().is_some_and(|k| k.context == context));
    !here && *PARKED.lock() == context
}

/// Waits until the thread that keeps `context` lets it go.
#[track_caller]
pub(super) fn wait(context: usize, limit: Duration) {
    WAITERS.fetch_add(1, Ordering::SeqCst);
    let end = Instant::now() + limit;
    let mut parked = PARKED.lock();
    let mut stuck = false;
    while *parked == context && !stuck {
        stuck = FREED.wait_until(&mut parked, end).timed_out();
    }
    drop(parked);
    WAITERS.fetch_sub(1, Ordering::SeqCst);
    assert!(
        !stuck,
        "Could not get the GL context. This is most-likely a deadlock."
    );
}

/// Unlocking: `true` if the context stays current on this thread.
pub(super) fn park(context: usize, device: usize, unmake: impl Fn() + 'static) -> bool {
    if !KEEP.get() || WAITERS.load(Ordering::SeqCst) > 0 {
        return false;
    }
    KEPT.with_borrow_mut(|kept| {
        if kept.is_none() {
            *kept = Some(Kept {
                context,
                device,
                unmake: Box::new(unmake),
            });
            *PARKED.lock() = context;
        }
    });
    true
}
