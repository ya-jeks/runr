//! DTO structures for background on demand services HTTP API.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::repository::background_store::BackgroundState;

/// Request to run a background on demand service.
///
/// Unlike ephemeral services, background services:
/// - Do not require a name (UUID is generated)
/// - Survive runr restarts (state persisted to disk)
/// - Process is not killed when runr exits (no PR_SET_PDEATHSIG)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RunBackgroundRequest {
    /// Command to execute: exec[0] is the program, rest are arguments
    pub exec: Vec<String>,
    /// Optional custom ID (UUID) for the service.
    /// If not provided, a new UUID will be generated.
    #[serde(default)]
    pub id: Option<String>,
    /// User to run as (optional)
    #[serde(default)]
    pub user: Option<String>,
    /// Group to run as (optional)
    #[serde(default)]
    pub group: Option<String>,
    /// Environment variables as (key, value) pairs
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Working directory (optional)
    #[serde(default)]
    pub cwd: Option<String>,
    /// Full path to the cgroup.procs file to join (optional)
    ///
    /// Example: /sys/fs/cgroup/my_slice/my_service/cgroup.procs
    #[serde(default)]
    pub cgroup_procs_path: Option<String>,
    /// Time to wait for the process to exit after SIGTERM before sending SIGKILL (optional)
    ///
    /// Default: 90 seconds
    #[serde(default)]
    pub kill_timeout_sec: Option<u64>,
}

/// Response after creating a background service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackgroundServiceResponse {
    /// Unique identifier (UUID) for the service
    pub id: String,
    /// Process ID of the spawned process
    pub pid: i32,
    /// When the service was created
    pub created_at: DateTime<Utc>,
    /// Path to the log file
    pub log_path: String,
}

/// Status of a background service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackgroundServiceStatus {
    /// Unique identifier (UUID)
    pub id: String,
    /// Current state of the service
    pub state: BackgroundState,
    /// Process ID (if running)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    /// Exit code (if exited)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Exit signal (if killed by signal)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_signal: Option<i32>,
    /// Path to the log file
    pub log_path: String,
    /// When the service was created
    pub created_at: DateTime<Utc>,
    /// When the service finished (if applicable)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_serialize_run_background_request() {
        let req = RunBackgroundRequest {
            exec: vec!["/bin/sleep".into(), "100".into()],
            id: None,
            user: Some("nobody".into()),
            group: None,
            env: vec![("KEY".into(), "VAL".into())],
            cwd: Some("/tmp".into()),
            cgroup_procs_path: Some("/sys/fs/cgroup/test/cgroup.procs".into()),
            kill_timeout_sec: Some(30),
        };

        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("/bin/sleep"));
        assert!(json.contains("nobody"));
        assert!(json.contains("KEY"));
        assert!(json.contains("cgroup_procs_path"));

        let de: RunBackgroundRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(de, req);
    }

    #[test]
    fn should_serialize_background_service_status() {
        let status = BackgroundServiceStatus {
            id: "test-uuid".into(),
            state: BackgroundState::Running,
            pid: Some(12345),
            exit_code: None,
            exit_signal: None,
            log_path: "/var/log/runr/background/test-uuid.log".into(),
            created_at: Utc::now(),
            finished_at: None,
        };

        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("test-uuid"));
        assert!(json.contains("Running"));
        assert!(json.contains("12345"));

        let de: BackgroundServiceStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(de.id, "test-uuid");
    }
}
