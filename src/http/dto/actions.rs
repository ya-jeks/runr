use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Unified acknowledgment for control operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionAck {
    pub action_id: String,
    pub accepted_at: DateTime<Utc>,
    pub message: Option<String>,
}

/// State of an asynchronous action
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionState {
    Accepted,
    Running,
    Succeeded,
    Failed,
}

/// Status of an asynchronous action
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionStatus {
    pub action_id: String,
    pub state: ActionState,
    pub updated_at: DateTime<Utc>,
    pub error: Option<String>,
    /// Optional exit code for actions representing process execution.
    /// For successful oneshot runs, this will be Some(0).
    /// For failures, it may be a non-zero value or None if the code is unavailable.
    pub exit_code: Option<i32>,
}
