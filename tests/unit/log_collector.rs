//! Tests for the log collector module.

#[path = "log_collector/config_test.rs"]
mod config_test;

#[cfg(target_os = "linux")]
#[path = "log_collector/failing_sink_test.rs"]
mod failing_sink_test;

#[path = "log_collector/log_test.rs"]
mod log_test;

#[path = "log_collector/pool_test.rs"]
mod pool_test;
