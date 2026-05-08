use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Daemon information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub name: String,
    pub version: String,
    pub started_at: DateTime<Utc>,
    pub pid: i32,
    /// VmRSS - current resident set size in bytes (supervisor only, without children)
    pub self_vm_rss_bytes: u64,
    /// VmHWM - peak resident set size in bytes (supervisor only, without children)
    pub self_vm_hwm_bytes: u64,
    /// VmRSS - total resident set size in bytes (supervisor + all children)
    pub memory_vm_rss_bytes: u64,
    /// VmHWM - max peak resident set size in bytes (supervisor + all children)
    pub memory_vm_hwm_bytes: u64,
    /// Approximate CPU usage percentage by the daemon process
    pub cpu_usage_percent: f64,
    pub features: Vec<String>,
}

/// Capability matrix indicating supported features
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityMatrix {
    pub supports_reload: bool,
    pub supports_config_put: bool,
    pub supports_actions_poll: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_serialize_capabilities() {
        let caps = CapabilityMatrix {
            supports_reload: true,
            supports_config_put: false,
            supports_actions_poll: true,
        };
        let json = serde_json::to_string(&caps).unwrap();
        assert!(json.contains("supports_reload"));
    }
}
