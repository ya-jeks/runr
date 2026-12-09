use std::sync::Arc;

use chrono::{DateTime, Utc};

use crate::common::metrics::MetricsProvider;
use crate::http::controllers::*;
use crate::http::dto::*;
use crate::orchestration::{Supervisor, TimeProvider, TimerScheduler, UnitManager};
use crate::repository::UnitRepository;

/// HTTP API implementation via delegation to controllers.
/// This is a thin wrapper that groups controllers and implements the RunrHttpApi trait.
#[derive(Clone)]
pub struct HttpApiImpl {
    daemon_ctrl: DaemonController,
    services_ctrl: ServicesController,
    timers_ctrl: TimersController,
    units_ctrl: UnitsController,
    action_runner: ActionRunner,
}

impl HttpApiImpl {
    pub fn new(
        repo: Arc<dyn UnitRepository>,
        supervisor: Box<dyn Supervisor + Send>,
        scheduler: Arc<dyn TimerScheduler>,
        time: Arc<dyn TimeProvider>,
        metrics: Arc<MetricsProvider>,
    ) -> Self {
        let manager = Arc::new(UnitManager::new(repo.clone(), supervisor, scheduler));
        Self::new_with_manager(manager, time, metrics)
    }

    pub fn new_with_manager(
        manager: Arc<UnitManager>,
        time: Arc<dyn TimeProvider>,
        metrics: Arc<MetricsProvider>,
    ) -> Self {
        let registry = ActionRegistry::new();
        let action_runner = ActionRunner::new(registry, time.clone());

        let supervisor = manager.supervisor();
        let repo = manager.repo();

        let daemon_ctrl = DaemonController::new(
            supervisor.clone(),
            metrics.clone(),
            action_runner.clone(),
            time.now_utc(),
            manager.shutdown_signal().clone(),
        );

        let services_ctrl = ServicesController::new(
            repo.clone(),
            supervisor.clone(),
            time.clone(),
            metrics.clone(),
            action_runner.clone(),
        );

        let timers_ctrl = TimersController::new(repo.clone(), action_runner.clone())
            .with_manager(manager.clone());

        let units_ctrl = UnitsController::new(
            manager.clone(),
            metrics.clone(),
            action_runner.clone(),
            services_ctrl.clone(),
        );

        Self {
            daemon_ctrl,
            services_ctrl,
            timers_ctrl,
            units_ctrl,
            action_runner,
        }
    }
}

#[async_trait::async_trait]
impl RunrHttpApi for HttpApiImpl {
    // Daemon
    async fn healthz(&self) -> ApiResult<()> {
        self.daemon_ctrl.healthz().await
    }

    async fn readyz(&self) -> ApiResult<()> {
        self.daemon_ctrl.readyz().await
    }

    async fn daemon_info(&self) -> ApiResult<DaemonInfo> {
        self.daemon_ctrl.daemon_info().await
    }

    async fn capabilities(&self) -> ApiResult<CapabilityMatrix> {
        self.daemon_ctrl.capabilities().await
    }

    async fn shutdown(&self) -> ApiResult<ActionAck> {
        self.daemon_ctrl.shutdown().await
    }

    // Units
    async fn reload_units(&self) -> ApiResult<ActionAck> {
        self.units_ctrl.reload_units().await
    }

    async fn list_units(&self) -> ApiResult<Vec<UnitListItem>> {
        self.units_ctrl.list_units().await
    }

    // Services
    async fn list_services(&self) -> ApiResult<Vec<UnitName>> {
        self.services_ctrl.list_services().await
    }

    async fn service_status(&self, name: &str) -> ApiResult<ServiceStatusDto> {
        self.services_ctrl.service_status(name).await
    }

    async fn list_service_statuses(&self) -> ApiResult<Vec<ServiceStatusDto>> {
        self.services_ctrl.list_service_statuses().await
    }

    async fn start_service(&self, name: &str, opts: StartOptions) -> ApiResult<ActionAck> {
        self.services_ctrl.start_service(name, opts).await
    }

    async fn stop_service(&self, name: &str, opts: StopOptions) -> ApiResult<ActionAck> {
        self.services_ctrl.stop_service(name, opts).await
    }

    async fn restart_service(&self, name: &str, opts: RestartOptions) -> ApiResult<ActionAck> {
        self.services_ctrl.restart_service(name, opts).await
    }

    async fn reload_service(&self, name: &str) -> ApiResult<ActionAck> {
        self.services_ctrl.reload_service(name).await
    }

    async fn kill_service(
        &self,
        name: &str,
        sig: KillSignal,
        scope: KillScope,
    ) -> ApiResult<ActionAck> {
        self.services_ctrl.kill_service(name, sig, scope).await
    }

    async fn service_log_info(&self, name: &str) -> ApiResult<LogInfoResponse> {
        self.services_ctrl.service_log_info(name).await
    }

    async fn service_log_tail(&self, name: &str, lines: u64) -> ApiResult<String> {
        self.services_ctrl.service_log_tail(name, lines).await
    }

    async fn get_service_config(&self, name: &str) -> ApiResult<UnitConfigText> {
        self.units_ctrl.get_unit_config(name).await
    }

    // Timers
    async fn list_timers(&self) -> ApiResult<Vec<UnitName>> {
        self.timers_ctrl.list_timers().await
    }

    async fn timer_status(&self, name: &str, now: DateTime<Utc>) -> ApiResult<TimerStatusDto> {
        self.timers_ctrl.timer_status(name, now).await
    }

    async fn list_timer_statuses(&self, now: DateTime<Utc>) -> ApiResult<Vec<TimerStatusDto>> {
        self.timers_ctrl.list_timer_statuses(now).await
    }

    async fn start_timer(&self, name: &str) -> ApiResult<ActionAck> {
        self.timers_ctrl.start_timer(name).await
    }

    async fn stop_timer(&self, name: &str) -> ApiResult<ActionAck> {
        self.timers_ctrl.stop_timer(name).await
    }

    async fn enable_timer(&self, name: &str, opts: EnableTimerOptions) -> ApiResult<ActionAck> {
        self.timers_ctrl.enable_timer(name, opts).await
    }

    async fn disable_timer(&self, name: &str, opts: DisableTimerOptions) -> ApiResult<ActionAck> {
        self.timers_ctrl.disable_timer(name, opts).await
    }

    async fn enable_service(&self, name: &str, opts: EnableServiceOptions) -> ApiResult<ActionAck> {
        self.services_ctrl.enable_service(name, opts).await
    }

    async fn disable_service(
        &self,
        name: &str,
        opts: DisableServiceOptions,
    ) -> ApiResult<ActionAck> {
        self.services_ctrl.disable_service(name, opts).await
    }

    async fn timer_history(&self, name: &str) -> ApiResult<Vec<TimerRunRecordDto>> {
        self.timers_ctrl.timer_history(name).await
    }

    async fn get_timer_config(&self, _name: &str) -> ApiResult<UnitConfigText> {
        Err(ApiError::NotSupported {
            message: "get_timer_config not implemented".into(),
        })
    }

    async fn get_unit_config(&self, name: &str) -> ApiResult<UnitConfigText> {
        self.units_ctrl.get_unit_config(name).await
    }

    // Actions
    async fn action_status(&self, action_id: &str) -> ApiResult<ActionStatus> {
        self.action_runner.get_status(action_id).await
    }
}
