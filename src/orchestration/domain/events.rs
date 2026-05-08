use crate::orchestration::process::runner::ExitStatus;

use super::service_state::ServiceState;

/// Events that the Supervisor can aggregate/log/export.
#[derive(Debug, Clone)]
pub enum ServiceEvent {
    StateChanged {
        name: String,
        state: ServiceState,
    },
    Started {
        name: String,
        pid: i32,
    },
    Exited {
        name: String,
        pid: i32,
        status: ExitStatus,
    },
    RestartScheduled {
        name: String,
        after_ms: u64,
    },
    Failed {
        name: String,
        error: String,
    },
    /// Service with Restart=halt crashed - signal to kill all services and exit runr
    HaltRequested {
        name: String,
        status: ExitStatus,
    },
    /// Original process exited cleanly and a survivor in the process group
    /// was adopted as the new main PID (binary upgrade / exec handover).
    Adopted {
        name: String,
        old_pid: i32,
        new_pid: i32,
    },
}
