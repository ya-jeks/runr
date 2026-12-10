use std::time::Duration;

/// Default timeout matching systemd DefaultTimeoutStartSec/DefaultTimeoutStopSec.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(90);

pub mod capabilities;
pub mod cmdline;
pub mod config_utils;
pub mod env;
pub mod fs_utils;
pub mod human;
pub mod ini_utils;
pub mod metrics;
pub mod proc;
pub mod unit_name;
