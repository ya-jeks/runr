use std::path::PathBuf;

/// Returns the cgroup v2 root directory.
/// It first checks the `RUNR_CGROUP_DIR` environment variable,
/// and falls back to `/sys/fs/cgroup` if not set.
pub fn get_cgroup_v2_root() -> PathBuf {
    std::env::var("RUNR_CGROUP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/sys/fs/cgroup"))
}

/// Returns the proc filesystem root directory.
/// It first checks the `RUNR_PROC_DIR` environment variable,
/// and falls back to `/proc` if not set.
pub fn get_proc_root() -> PathBuf {
    std::env::var("RUNR_PROC_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/proc"))
}

/// Returns the base directory for service logs.
/// It first checks the `RUNR_LOG_DIR` environment variable,
/// and falls back to `/var/log/runr` if not set.
pub fn get_log_dir() -> PathBuf {
    std::env::var("RUNR_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/log/runr"))
}

/// Returns the timeout (in ms) to wait for log file appearance when following.
/// It first checks the `RUNR_LOG_FOLLOW_TIMEOUT_MS` environment variable,
/// and falls back to 5000 if not set.
pub fn get_log_follow_timeout_ms() -> u64 {
    std::env::var("RUNR_LOG_FOLLOW_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000)
}

/// Returns the interval (in ms) between log file presence checks when following.
/// It first checks the `RUNR_LOG_FOLLOW_INTERVAL_MS` environment variable,
/// and falls back to 200 if not set.
pub fn get_log_follow_interval_ms() -> u64 {
    std::env::var("RUNR_LOG_FOLLOW_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
}
