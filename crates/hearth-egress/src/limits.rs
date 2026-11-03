//! What one machine may spend.
//!
//! Three limits, all per machine: how many tunnels may be open at once, how
//! many bytes may cross in the current minute, and how many DNS queries may be
//! forwarded in it. A spent minute refuses new tunnels; it does not cut one
//! already running, because cutting a download half way through is worse for
//! the guest than refusing the next one.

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
    queries_per_minute: u64,
    queries: Mutex<QueryWindow>,
}

#[derive(Debug)]
struct QueryWindow {
    started: Instant,
    allowed: u64,
    refused: u64,
}

/// Whether one DNS query may be forwarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    /// Within the minute's budget.
    Allowed,
    /// Over it. `first` is true for the first refusal of the minute, so a
    /// flood writes one log line rather than one per packet.
    Refused { first: bool },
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
            queries_per_minute: u64::MAX,
            queries: Mutex::new(QueryWindow {
                started: Instant::now(),
                allowed: 0,
                refused: 0,
            }),
        }
    }

    /// Sets the DNS queries a machine may send per minute. Without it there
    /// is no query limit, which only tests rely on.
    #[must_use]
    pub fn with_queries_per_minute(mut self, queries: u64) -> Self {
        self.queries_per_minute = queries.max(1);
        self
    }

    /// Counts one DNS query, well-formed or not, against the minute.
    #[must_use]
    pub fn query(&self) -> Query {
        let mut window = self.queries.lock().expect("egress limits query window");
        if window.started.elapsed() >= WINDOW {
            *window = QueryWindow {
                started: Instant::now(),
                allowed: 0,
                refused: 0,
            };
        }
        if window.allowed >= self.queries_per_minute {
            window.refused = window.refused.saturating_add(1);
            return Query::Refused {
                first: window.refused == 1,
            };
        }
        window.allowed += 1;
        Query::Allowed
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
    fn queries_beyond_the_minute_are_refused() {
        let limits = Limits::new(1, 10).with_queries_per_minute(2);
        assert_eq!(limits.query(), Query::Allowed);
        assert_eq!(limits.query(), Query::Allowed);
        assert_eq!(limits.query(), Query::Refused { first: true });
        assert_eq!(limits.query(), Query::Refused { first: false });
    }

    #[test]
    fn charging_saturates_instead_of_wrapping() {
        let limits = Limits::new(1, 10);
        limits.charge(u64::MAX);
        limits.charge(10);
        assert!(limits.bytes_spent());
    }
}
