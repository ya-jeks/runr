use chrono::{DateTime, Utc};

use super::actions::*;
use super::daemon::*;
use super::errors::*;
use super::services::*;
use super::timers::*;
use super::units::*;

/// HTTP API trait defining all available operations
#[async_trait::async_trait]
pub trait RunrHttpApi: Send + Sync {
    // Meta / health
    async fn healthz(&self) -> ApiResult<()>;
    async fn readyz(&self) -> ApiResult<()>;
    async fn daemon_info(&self) -> ApiResult<DaemonInfo>;
    async fn capabilities(&self) -> ApiResult<CapabilityMatrix>;
    async fn shutdown(&self) -> ApiResult<ActionAck>;
    async fn reload_units(&self) -> ApiResult<ActionAck>;

    // Lists / status
    async fn list_units(&self) -> ApiResult<Vec<UnitListItem>>;
    async fn list_services(&self) -> ApiResult<Vec<UnitName>>;
    async fn list_timers(&self) -> ApiResult<Vec<UnitName>>;
    async fn service_status(&self, name: &str) -> ApiResult<ServiceStatusDto>;
    async fn list_service_statuses(&self) -> ApiResult<Vec<ServiceStatusDto>>;
    async fn timer_status(&self, name: &str, now: DateTime<Utc>) -> ApiResult<TimerStatusDto>;
    async fn list_timer_statuses(&self, now: DateTime<Utc>) -> ApiResult<Vec<TimerStatusDto>>;

    // Configuration
    async fn get_service_config(&self, name: &str) -> ApiResult<UnitConfigText>;
    async fn get_timer_config(&self, name: &str) -> ApiResult<UnitConfigText>;
    async fn get_unit_config(&self, name: &str) -> ApiResult<UnitConfigText>;

    // Service management
    async fn start_service(&self, name: &str, opts: StartOptions) -> ApiResult<ActionAck>;
    async fn stop_service(&self, name: &str, opts: StopOptions) -> ApiResult<ActionAck>;
    async fn restart_service(&self, name: &str, opts: RestartOptions) -> ApiResult<ActionAck>;
    async fn reload_service(&self, name: &str) -> ApiResult<ActionAck>;
    async fn kill_service(
        &self,
        name: &str,
        sig: KillSignal,
        scope: KillScope,
    ) -> ApiResult<ActionAck>;

    // Service logs
    async fn service_log_info(&self, name: &str) -> ApiResult<LogInfoResponse>;
    async fn service_log_tail(&self, name: &str, lines: u64) -> ApiResult<String>;

    // Timer management (runtime)
    async fn start_timer(&self, name: &str) -> ApiResult<ActionAck>;
    async fn stop_timer(&self, name: &str) -> ApiResult<ActionAck>;

    // Timer enabling (persistent)
    async fn enable_timer(&self, name: &str, opts: EnableTimerOptions) -> ApiResult<ActionAck>;
    async fn disable_timer(&self, name: &str, opts: DisableTimerOptions) -> ApiResult<ActionAck>;

    // Service enabling (persistent)
    async fn enable_service(&self, name: &str, opts: EnableServiceOptions) -> ApiResult<ActionAck>;
    async fn disable_service(
        &self,
        name: &str,
        opts: DisableServiceOptions,
    ) -> ApiResult<ActionAck>;

    // Timer history
    async fn timer_history(&self, name: &str) -> ApiResult<Vec<TimerRunRecordDto>>;

    // Action polling
    async fn action_status(&self, action_id: &str) -> ApiResult<ActionStatus>;
}
