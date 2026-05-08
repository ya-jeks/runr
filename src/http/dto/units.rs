use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::services::CgroupMetricsDto;

/// Unit type similar to systemd
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitKind {
    Service,
    Timer,
    Cgroup,
}

/// Generic unit name. For services usually `name.service`, for timers — `name` (or `name.timer`).
pub type UnitName = String;

/// Item in the unified units list
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitListItem {
    pub name: UnitName,
    pub kind: UnitKind,
    pub state: String,
    pub active_at: Option<DateTime<Utc>>,
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<CgroupMetricsDto>,
}

/// Unit configuration as text
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitConfigText {
    pub name: UnitName,
    pub kind: UnitKind,
    pub source_path: Option<String>,
    pub etag: Option<String>,
    pub content_type: String,
    pub body: String,
}

/// Request to update unit configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutUnitConfigRequest {
    pub body: String,
    pub if_match: Option<String>,
}
