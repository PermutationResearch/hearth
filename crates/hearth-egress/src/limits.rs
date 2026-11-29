//! What one machine may spend.
//!
//! Two limits, both per listener: how many tunnels may be open at once, and
//! how many bytes may cross in the current minute. A spent minute refuses new
//! tunnels; it does not cut one already running, because cutting a download
//! half way through is worse for the guest than refusing the next one.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// One minute, measured from the first byte of the window.
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug)]
struct Window {
    started: Instant,
    bytes: u64,
}

/// The per-listener budget.
#[derive(Debug)]
pub struct Limits {
    tunnels: std::sync::Arc<Semaphore>,
    max_tunnels: usize,
    bytes_per_minute: u64,
    window: Mutex<Window>,
    refused: AtomicU64,
}

impl Limits {
    /// Builds the budget. `max_tunnels` is validated by the config; zero
    /// here behaves as one so a caller cannot accidentally lock a machine out.
    #[must_use]
    pub fn new(max_tunnels: usize, bytes_per_minute: u64) -> Self {
        Self {
            tunnels: std::sync::Arc::new(Semaphore::new(max_tunnels.max(1))),
            max_tunnels: max_tunnels.max(1),
            bytes_per_minute,
            window: Mutex::new(Window {
                started: Instant::now(),
                bytes: 0,
            }),
            refused: AtomicU64::new(0),
        }
    }

    /// Takes a tunnel slot without waiting. `None` means every slot is in use.
    #[must_use]
    pub fn try_tunnel(&self) -> Option<OwnedSemaphorePermit> {
        self.tunnels.clone().try_acquire_owned().ok().map_or_else(
            || {
                self.refused.fetch_add(1, Ordering::Relaxed);
                None
            },
            Some,
        )
    }

    /// Whether the current minute's byte budget is spent.
    #[must_use]
    pub fn bytes_spent(&self) -> bool {
        let mut window = self.window.lock().expect("egress limits window");
        if window.started.elapsed() >= WINDOW {
            *window = Window {
                started: Instant::now(),
                bytes: 0,
            };
        }
        window.bytes >= self.bytes_per_minute
    }

    /// Adds `bytes` to the window. Saturating, so a `u64` overflow cannot
    /// wrap the counter back to zero and refund a spent budget.
    pub fn charge(&self, bytes: u64) {
        let mut window = self.window.lock().expect("egress limits window");
        if window.started.elapsed() >= WINDOW {
            *window = Window {
                started: Instant::now(),
                bytes: 0,
            };
        }
        window.bytes = window.bytes.saturating_add(bytes);
    }

    /// How many connections were refused for lack of a tunnel slot.
    #[must_use]
    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    /// The configured minute budget, for the startup line.
    #[must_use]
    pub fn bytes_per_minute(&self) -> u64 {
        self.bytes_per_minute
    }

    /// The configured concurrent-tunnel cap.
    #[must_use]
    pub fn max_tunnels(&self) -> usize {
        self.max_tunnels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spent_minute_refuses_new_tunnels_until_it_rolls() {
        let limits = Limits::new(4, 10);
        assert!(!limits.bytes_spent());
        limits.charge(10);
        assert!(limits.bytes_spent());
    }

    #[test]
    fn a_full_slot_set_refuses_and_counts() {
        let limits = Limits::new(1, 1000);
        let held = limits.try_tunnel().expect("first slot");
        assert!(limits.try_tunnel().is_none());
        assert_eq!(limits.refused(), 1);
        drop(held);
        assert!(limits.try_tunnel().is_some());
    }

    #[test]
    fn charging_saturates_instead_of_wrapping() {
        let limits = Limits::new(1, 10);
        limits.charge(u64::MAX);
        limits.charge(10);
        assert!(limits.bytes_spent());
    }
}
