use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::units::UnitName;
use crate::config::service::ServiceType;
use crate::orchestration::ServiceState;

/// Service status information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatusDto {
    pub name: UnitName,
    pub state: ServiceState,
    pub pid: Option<i32>,
    /// Process group ID (for forking services without PIDFile)
    pub pgid: Option<i32>,
    /// Number of restarts (including failed start attempts)
    pub restarts: u64,
    pub in_state_for_ms: u64,
    /// Uptime of the current process (if running)
    pub uptime_ms: Option<u64>,
    pub downtime_ms: Option<u64>,
    pub next_restart_in_ms: Option<u64>,
    /// Timestamp when the current process was started (if running)
    pub started_at: Option<DateTime<Utc>>,
    /// Autostart service on boot (enabled/disabled), enabled by default
    pub autostart: bool,
    /// Service type: simple, oneshot
    #[serde(default)]
    pub service_type: ServiceType,
    /// VmRSS from /proc/<pid>/status (bytes) - current resident set size
    #[serde(default)]
    pub memory_vm_rss_bytes: u64,
    /// VmHWM from /proc/<pid>/status (bytes) - peak resident set size
    #[serde(default)]
    pub memory_vm_hwm_bytes: u64,
    /// Total CPU ticks (user+system)
    #[serde(default)]
    pub cpu_ticks: u64,
    /// CPU usage percent, calculated as delta over window
    #[serde(default)]
    pub cpu_usage_percent: f64,

    // --- Config properties (populated from ServiceSection) ---
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_start_pre: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_stop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_reload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_stop_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_start_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
}

/// Cgroup metrics
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CgroupMetricsDto {
    pub pressure_some_avg10: f64,
    pub pressure_full_avg10: f64,
    pub mem_anon: u64,
    pub mem_file: u64,
    pub mem_other: u64,
}

/// Request to run an ephemeral (in-memory) oneshot service
///
/// Requirements:
/// - `exec[0]` — executable file; other elements — arguments
/// - service is always treated as `Type=oneshot`, `Restart=No`
/// - if `log_path` is None, the server applies the default path `/var/log/runr/<name>.log`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunServiceRequest {
    pub name: String,
    pub exec: Vec<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Path to the log file. If not set, the server will use a default value.
    #[serde(default)]
    pub log_path: Option<String>,
    /// Client can request to wait for completion. The server may ignore this.
    #[serde(default)]
    pub wait: Option<bool>,
}

/// Signal types for kill operation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KillSignal {
    Term,
    Kill,
    Int,
    Hup,
}

/// Scope for kill operation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KillScope {
    Main,
    Group,
}

/// Options for stopping a service
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StopOptions {
    pub timeout: Option<humantime_serde::Serde<Duration>>,
    pub force: bool,
}

/// Options for starting a service
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartOptions {
    pub idempotent: bool,
}

/// Options for restarting a service
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestartOptions {
    pub stop: StopOptions,
    pub start: StartOptions,
}

/// Lines returned by `GET /services/{name}/log` when `lines` is not given.
pub const DEFAULT_LOG_LINES: u64 = 50;
/// Upper limit of the `lines` parameter, whatever the client asks for.
pub const MAX_LOG_LINES: u64 = 100_000;

/// Query parameters for log streaming
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LogQuery {
    /// Number of lines to show from the end (like tail -n).
    /// Defaults to [`DEFAULT_LOG_LINES`], capped at [`MAX_LOG_LINES`]; at most
    /// the last [`crate::log_collector::reader::MAX_TAIL_BYTES`] are read.
    #[serde(default)]
    pub lines: Option<u64>,
    /// Follow mode - stream new lines as they appear (like tail -f)
    #[serde(default)]
    pub follow: bool,
}

/// Response with log directory information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogInfoResponse {
    /// Path to the log directory (None if logging is not configured)
    pub log_directory: Option<String>,
}

/// Options for enabling a service
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnableServiceOptions {
    pub now: bool,
}

/// Options for disabling a service
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisableServiceOptions {
    pub now: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_serialize_run_service_request() {
        let req = RunServiceRequest {
            name: "task1".into(),
            exec: vec!["/bin/echo".into(), "hello".into()],
            user: Some("nobody".into()),
            group: None,
            env: vec![("A".into(), "1".into())],
            cwd: Some("/".into()),
            log_path: None,
            wait: Some(true),
        };

        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"task1\""));
        assert!(json.contains("/bin/echo"));
        assert!(json.contains("\"A\""));

        let de: RunServiceRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(de, req);
    }
}
