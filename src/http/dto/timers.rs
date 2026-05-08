use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::units::UnitName;
use crate::repository::TimerRuntimeState;

/// Timer status information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerStatusDto {
    pub name: UnitName,
    pub state: TimerRuntimeState,
    pub next_run: Option<DateTime<Utc>>,
    pub last_run: Option<DateTime<Utc>>,
    pub target_service: UnitName,
    pub enabled: Option<bool>,
}

/// Options for enabling a timer
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnableTimerOptions {
    pub now: bool,
}

/// Options for disabling a timer
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisableTimerOptions {
    pub now: bool,
}

/// Record of a single timer run
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerRunRecordDto {
    pub timer_name: UnitName,
    pub service_name: UnitName,
    pub fired_at: DateTime<Utc>,
    pub success: bool,
    pub error: Option<String>,
}
