//! Error throttling mechanism for log collectors.
//!
//! This module provides a rate-limiting mechanism for error messages to prevent
//! log flooding when write errors occur frequently (e.g., disk full scenarios).

use std::time::{Duration, Instant};

// ============================================================================
// ErrorThrottle
// ============================================================================

/// Rate limiter for error logging.
///
/// Prevents flooding logs with repeated error messages by enforcing
/// a minimum interval between logged errors. Also tracks the total
/// number of bytes dropped due to errors for diagnostic purposes.
///
/// # Example
///
/// ```ignore
/// let mut throttle = ErrorThrottle::new(Duration::from_secs(5));
///
/// // First error is always logged
/// if throttle.should_log() {
///     log_error("write failed");
/// }
///
/// // Subsequent errors within 5 seconds are suppressed
/// throttle.record_dropped(1024);
///
/// // After 5 seconds, next error is logged with accumulated stats
/// if throttle.should_log() {
///     let dropped = throttle.take_dropped();
///     log_error(&format!("write failed, {} bytes dropped", dropped));
/// }
/// ```
pub struct ErrorThrottle {
    /// Minimum interval between logged errors.
    interval: Duration,
    /// Timestamp of the last logged error.
    last_log: Option<Instant>,
    /// Accumulated count of bytes dropped due to errors.
    dropped_bytes: u64,
}

impl ErrorThrottle {
    /// Creates a new throttle with the specified minimum interval between logs.
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_log: None,
            dropped_bytes: 0,
        }
    }

    /// Checks if an error should be logged now.
    ///
    /// Returns `true` if:
    /// - This is the first error (no previous log timestamp), or
    /// - The configured interval has elapsed since the last logged error.
    ///
    /// When returning `true`, updates the internal timestamp to the current time.
    pub fn should_log(&mut self) -> bool {
        let now = Instant::now();

        let should = match self.last_log {
            None => true,
            Some(prev) => now.duration_since(prev) >= self.interval,
        };

        if should {
            self.last_log = Some(now);
        }

        should
    }

    /// Records the number of bytes dropped due to an error.
    ///
    /// Uses saturating addition to prevent overflow.
    pub fn record_dropped(&mut self, bytes: u64) {
        self.dropped_bytes = self.dropped_bytes.saturating_add(bytes);
    }

    /// Returns and resets the accumulated dropped bytes counter.
    ///
    /// Useful for reporting the total bytes lost since the last logged error.
    pub fn take_dropped(&mut self) -> u64 {
        let count = self.dropped_bytes;
        self.dropped_bytes = 0;
        count
    }
}
