//! The relay's time. Nothing else reads the system clock, except for the times given to Apple.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::time::Instant;

/// One reading of both clocks.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Now {
    /// Wall clock in Unix seconds, for what is stored or compared with the car's clock.
    pub(crate) unix: i64,
    /// For waits and ages. It never jumps, and a test can pause it.
    pub(crate) mono: Instant,
}

/// Tells the time. A test can give it a wall clock of its own.
#[derive(Clone)]
pub(crate) struct Clock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl Clock {
    pub(crate) fn new(unix: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(unix))
    }

    pub(crate) fn now(&self) -> Now {
        Now {
            unix: (self.0)(),
            mono: Instant::now(),
        }
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new(system_unix)
    }
}

/// The system clock in Unix seconds.
pub(crate) fn system_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
