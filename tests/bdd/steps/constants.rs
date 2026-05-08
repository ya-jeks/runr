use std::time::Duration;

/// Default timeout for most operations (10 seconds)
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Long timeout for operations that may take more time (20 seconds)
pub const LONG_TIMEOUT: Duration = Duration::from_secs(20);

/// Default polling interval for wait loops (200ms)
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Fast polling interval for quick checks (100ms)
pub const FAST_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Number of retries for process alive checks
pub const PROCESS_CHECK_RETRIES: u32 = 50;

/// Number of retries for metrics checks
pub const METRICS_CHECK_RETRIES: u32 = 20;
