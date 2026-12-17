//! Shared shutdown signal and in-flight request tracking.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Shutdown {
    requested: AtomicBool,
    in_flight: AtomicUsize,
    changed: Condvar,
    lock: Mutex<()>,
}

pub struct ActiveGuard<'a> {
    shutdown: &'a Shutdown,
}

impl Shutdown {
    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    pub fn request(&self) {
        if !self.requested.swap(true, Ordering::SeqCst) {
            let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
            self.changed.notify_all();
        }
    }

    /// Marks one request as in flight; the guard must be dropped after the
    /// response has been written so shutdown waits for committed state.
    pub fn enter(&self) -> ActiveGuard<'_> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        ActiveGuard { shutdown: self }
    }

    fn leave(&self) {
        let previous = self.in_flight.fetch_sub(1, Ordering::SeqCst);
        if previous <= 1 {
            let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
            self.changed.notify_all();
        }
    }

    pub fn wait_for_in_flight(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        while self.in_flight.load(Ordering::SeqCst) > 0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|p| p.into_inner());
            guard = next;
        }
    }
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.shutdown.leave();
    }
}
