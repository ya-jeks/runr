use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

use crate::config::service::RestartPolicy;

/// Service state in supervisor terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, Serialize, Deserialize)]
#[strum(serialize_all = "PascalCase")]
#[serde(rename_all = "PascalCase")]
pub enum ServiceState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Backoff,
    Failed,
}

/// State snapshot (for status API).
#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub name: String,
    pub state: ServiceState,
    pub pid: Option<i32>,
    /// Policy defining when the service should be restarted.
    pub restart_policy: RestartPolicy,
    /// Process group ID (for forking services without PIDFile)
    pub pgid: Option<i32>,
    /// PID of the last known living process in the group (for forking services without PIDFile)
    pub last_known_pid: Option<i32>,
    pub restarts: u64,

    /// Time the service may take to stop (`TimeoutStopSec`): used to derive the
    /// supervisor's shutdown budget so that slow services are not cut off.
    pub stop_timeout: Duration,

    /// When the current state was entered.
    pub last_state_change_at: DateTime<Utc>,
    /// When the service started running (if in Running state).
    pub running_since: Option<DateTime<Utc>>,
    /// When the service stopped being Running (if not in Running state).
    pub down_since: Option<DateTime<Utc>>,

    /// How long the service has been in the current state.
    pub in_state_for: Duration,
    /// If the service is currently Running - how long it has been running continuously.
    pub uptime: Option<Duration>,
    /// If the service is currently not Running - how long it has been "down" continuously.
    pub downtime: Option<Duration>,
    /// If a scheduled restart is known - in how long it should happen.
    pub next_restart_in: Option<Duration>,
}
