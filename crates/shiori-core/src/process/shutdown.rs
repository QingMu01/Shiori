//! Shared shutdown signal and in-flight request tracking.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Shutdown {
    requested: AtomicBool,
    in_flight: AtomicUsize,
    changed: Condvar,
    lock: Mutex<()>,
    connections: AtomicUsize,
    connection_changed: Condvar,
    connection_lock: Mutex<()>,
}

pub struct ActiveGuard<'a> {
    shutdown: &'a Shutdown,
}

pub struct ConnectionGuard {
    shutdown: Arc<Shutdown>,
}

impl Shutdown {
    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    pub fn request(&self) {
        if !self.requested.swap(true, Ordering::SeqCst) {
            let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
            self.changed.notify_all();
            drop(_guard);
            crate::storage::store::notify_event_waiters();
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

    /// Registers an accepted connection when the process-wide limit allows.
    /// The returned guard releases the slot when the connection thread exits.
    pub fn try_register_connection(self: &Arc<Self>, max: usize) -> Option<ConnectionGuard> {
        let mut current = self.connections.load(Ordering::SeqCst);
        loop {
            if current >= max {
                return None;
            }
            match self.connections.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Some(ConnectionGuard {
                        shutdown: self.clone(),
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }

    pub fn active_connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    pub fn wait_for_connections(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .connection_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        while self.connections.load(Ordering::SeqCst) > 0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .connection_changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|p| p.into_inner());
            guard = next;
        }
    }

    fn leave_connection(&self) {
        let previous = self.connections.fetch_sub(1, Ordering::SeqCst);
        if previous <= 1 {
            let _guard = self
                .connection_lock
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            self.connection_changed.notify_all();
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

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.shutdown.leave_connection();
    }
}
