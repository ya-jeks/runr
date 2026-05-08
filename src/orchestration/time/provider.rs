use chrono::{DateTime, Utc};

/// Current time source. Allows deterministic time in tests.
pub trait TimeProvider: Send + Sync {
    fn now_utc(&self) -> DateTime<Utc>;
    /// Returns the time when the process started.
    /// Used for OnStartupSec timer calculations.
    fn started_at(&self) -> DateTime<Utc>;
}

/// System time provider: uses `Utc::now()` and records process start time.
#[derive(Debug, Clone, Copy)]
pub struct SystemTimeProvider {
    started_at: DateTime<Utc>,
}

impl SystemTimeProvider {
    /// Creates a new SystemTimeProvider, recording the current time as process start time.
    pub fn new() -> Self {
        Self {
            started_at: Utc::now(),
        }
    }
}

impl Default for SystemTimeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl TimeProvider for SystemTimeProvider {
    fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }
}
