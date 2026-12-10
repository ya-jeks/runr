use std::collections::HashMap;
use std::sync::Arc;

use crate::common::metrics::MetricsProvider;
use crate::config::service::{ServiceSection, ServiceType};
use crate::http::controllers::action_runner::ActionRunner;
use crate::http::controllers::{unit_file_error, unit_name};
use crate::http::dto::{
    ActionAck, ApiError, ApiResult, DisableServiceOptions, EnableServiceOptions, KillScope,
    KillSignal, LogInfoResponse, RestartOptions, ServiceStatusDto, StartOptions, StopOptions,
    UnitKind, UnitName,
};
use crate::log_collector::reader::LogReader;
use crate::orchestration::{
    ServiceState, ServiceStatus, Supervisor, TimeProvider, compute_downtime, compute_in_state_for,
    compute_uptime,
};
use crate::repository::UnitRepository;

/// Controller for managing services
#[derive(Clone)]
pub struct ServicesController {
    repo: Arc<dyn UnitRepository>,
    supervisor: Arc<Box<dyn Supervisor + Send>>,
    time: Arc<dyn TimeProvider>,
    metrics: Arc<MetricsProvider>,
    action_runner: ActionRunner,
}

impl ServicesController {
    pub fn new(
        repo: Arc<dyn UnitRepository>,
        supervisor: Arc<Box<dyn Supervisor + Send>>,
        time: Arc<dyn TimeProvider>,
        metrics: Arc<MetricsProvider>,
        action_runner: ActionRunner,
    ) -> Self {
        Self {
            repo,
            supervisor,
            time,
            metrics,
            action_runner,
        }
    }

    async fn fill_metrics(&self, dto: &mut ServiceStatusDto) {
        if let Some(pid) = dto.pid {
            let (vm_rss, vm_hwm, ticks, cpu) = self.metrics.get_process_metrics(pid).await;
            dto.memory_vm_rss_bytes = vm_rss;
            dto.memory_vm_hwm_bytes = vm_hwm;
            dto.cpu_ticks = ticks;
            dto.cpu_usage_percent = cpu;
        } else if let Some(pgid) = dto.pgid {
            let (vm_rss, vm_hwm, ticks, cpu) = self.metrics.get_process_group_metrics(pgid).await;
            dto.memory_vm_rss_bytes = vm_rss;
            dto.memory_vm_hwm_bytes = vm_hwm;
            dto.cpu_ticks = ticks;
            dto.cpu_usage_percent = cpu;
        }
    }

    fn map_service_status(
        &self,
        s: &ServiceStatus,
        autostart: bool,
        service_type: ServiceType,
        svc_cfg: Option<&ServiceSection>,
    ) -> ServiceStatusDto {
        let now = self.time.now_utc();

        // Dynamically compute durations based on current time
        let in_state_for = compute_in_state_for(s.last_state_change_at, now);
        let uptime = compute_uptime(s.state == ServiceState::Running, s.running_since, now);
        let downtime = compute_downtime(s.state == ServiceState::Running, s.down_since, now);

        let started_at = uptime.map(|d| now - chrono::Duration::milliseconds(d.as_millis() as i64));

        ServiceStatusDto {
            name: s.name.clone(),
            state: s.state,
            pid: s.pid,
            pgid: s.pgid,
            restarts: s.restarts,
            in_state_for_ms: in_state_for.as_millis() as u64,
            uptime_ms: uptime.map(|d| d.as_millis() as u64),
            downtime_ms: downtime.map(|d| d.as_millis() as u64),
            next_restart_in_ms: s.next_restart_in.map(|d| d.as_millis() as u64),
            started_at,
            autostart,
            service_type,
            memory_vm_rss_bytes: 0,
            memory_vm_hwm_bytes: 0,
            cpu_ticks: 0,
            cpu_usage_percent: 0.0,
            exec_start: svc_cfg.map(|c| c.exec_start.clone()),
            exec_start_pre: svc_cfg.and_then(|c| c.exec_start_pre.clone()),
            exec_stop: svc_cfg.and_then(|c| c.exec_stop.clone()),
            exec_reload: svc_cfg.and_then(|c| c.exec_reload.clone()),
            restart_policy: svc_cfg.map(|c| c.restart.to_string()),
            restart_sec: svc_cfg.and_then(|c| c.restart_sec.map(|d| d.as_secs_f64())),
            kill_mode: svc_cfg.map(|c| c.kill_mode.to_string()),
            timeout_stop_sec: svc_cfg.and_then(|c| c.timeout_stop.map(|d| d.as_secs_f64())),
            timeout_start_sec: svc_cfg.and_then(|c| c.timeout_start.map(|d| d.as_secs_f64())),
            user: svc_cfg.and_then(|c| c.user.clone()),
            group: svc_cfg.and_then(|c| c.group.clone()),
            working_directory: svc_cfg.and_then(|c| {
                c.working_directory
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
            }),
        }
    }

    pub async fn list_services(&self) -> ApiResult<Vec<UnitName>> {
        self.repo.list_services().await.map_err(ApiError::internal)
    }

    pub async fn service_status(&self, name: &str) -> ApiResult<ServiceStatusDto> {
        let name = unit_name(name, ".service")?;
        let st = self
            .supervisor
            .status(&name)
            .map_err(|_| ApiError::NotFound {
                kind: UnitKind::Service,
                name: name.to_string(),
            })?;

        let svc_cfg = self
            .repo
            .get_service(&st.name)
            .await
            .map_err(ApiError::internal)?;
        let autostart = svc_cfg
            .as_ref()
            .and_then(|s| s.service.autostart)
            .unwrap_or(true);
        let service_type = svc_cfg
            .as_ref()
            .map(|s| s.service.r#type)
            .unwrap_or(ServiceType::Simple);

        let mut dto = self.map_service_status(
            &st,
            autostart,
            service_type,
            svc_cfg.as_ref().map(|s| &s.service),
        );
        self.fill_metrics(&mut dto).await;
        Ok(dto)
    }

    pub async fn list_service_statuses(&self) -> ApiResult<Vec<ServiceStatusDto>> {
        let v = self
            .supervisor
            .list_statuses()
            .map_err(ApiError::internal)?;
        let mut out = Vec::with_capacity(v.len());

        for s in v.iter() {
            let svc_cfg = self
                .repo
                .get_service(&s.name)
                .await
                .map_err(ApiError::internal)?;
            let autostart = svc_cfg
                .as_ref()
                .and_then(|sv| sv.service.autostart)
                .unwrap_or(true);
            let service_type = svc_cfg
                .as_ref()
                .map(|sv| sv.service.r#type)
                .unwrap_or(ServiceType::Simple);
            let mut dto = self.map_service_status(
                s,
                autostart,
                service_type,
                svc_cfg.as_ref().map(|sv| &sv.service),
            );
            self.fill_metrics(&mut dto).await;
            out.push(dto);
        }
        Ok(out)
    }

    pub async fn get_service_state_map(&self) -> ApiResult<HashMap<String, String>> {
        let statuses = self
            .supervisor
            .list_statuses()
            .map_err(ApiError::internal)?;
        Ok(statuses
            .into_iter()
            .map(|s| (s.name.clone(), s.state.to_string()))
            .collect())
    }

    pub async fn start_service(&self, name: &str, _opts: StartOptions) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        let sup = self.supervisor.clone();
        self.action_runner
            .run(
                "start enqueued",
                move || async move { sup.start(&name).await },
            )
            .await
    }

    pub async fn stop_service(&self, name: &str, _opts: StopOptions) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        let sup = self.supervisor.clone();
        self.action_runner
            .run(
                "stop enqueued",
                move || async move { sup.stop(&name).await },
            )
            .await
    }

    pub async fn restart_service(&self, name: &str, _opts: RestartOptions) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        let sup = self.supervisor.clone();
        self.action_runner
            .run("restart enqueued", move || async move {
                sup.stop(&name).await?;
                sup.start(&name).await?;
                Ok(())
            })
            .await
    }

    pub async fn reload_service(&self, name: &str) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        let sup = self.supervisor.clone();
        self.action_runner
            .run(
                "reload enqueued",
                move || async move { sup.reload(&name).await },
            )
            .await
    }

    /// `kill` combines the signal with the scope:
    ///
    /// - `hup`: reload the service (`ExecReload`, or `SIGHUP` when it is not set).
    /// - `term`, `int`: the regular stop sequence (`ExecStop`, `KillMode`), the
    ///   service ends up `Stopped` and is not restarted.
    /// - `kill`: `SIGKILL` without a restart. With scope `main` only the main
    ///   process is killed and its children are left alone; with scope `group`
    ///   (the default) the whole process group goes.
    pub async fn kill_service(
        &self,
        name: &str,
        sig: KillSignal,
        scope: KillScope,
    ) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        match sig {
            KillSignal::Hup => self.reload_service(&name).await,
            KillSignal::Term | KillSignal::Int => {
                self.stop_service(
                    &name,
                    StopOptions {
                        timeout: None,
                        force: false,
                    },
                )
                .await
            }
            KillSignal::Kill => {
                let sup = self.supervisor.clone();
                let main_only = matches!(scope, KillScope::Main);
                self.action_runner
                    .run("kill enqueued", move || async move {
                        if main_only {
                            sup.kill_main(&name).await
                        } else {
                            sup.kill(&name).await
                        }
                    })
                    .await
            }
        }
    }

    /// Writes `Autostart=` into the unit file of the service and reloads the
    /// repository. The change reaches the running service with the next
    /// `daemon-reload`.
    async fn set_autostart(&self, name: &str, enabled: bool) -> ApiResult<()> {
        let unit_file = format!("{}.service", name);
        self.repo
            .set_unit_autostart(&unit_file, enabled)
            .await
            .map_err(|e| unit_file_error(e, UnitKind::Service, name))?;

        // Refresh repository to pick up the change
        self.repo.refresh().await.map_err(ApiError::internal)?;
        Ok(())
    }

    /// Enable a service (set Autostart=yes on disk, optionally start)
    pub async fn enable_service(
        &self,
        name: &str,
        opts: EnableServiceOptions,
    ) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        self.set_autostart(&name, true).await?;

        if opts.now {
            // Also start the service
            let sup = self.supervisor.clone();
            let name_owned = name.clone();
            self.action_runner
                .run("enable+start enqueued", move || async move {
                    sup.start(&name_owned).await
                })
                .await
        } else {
            self.action_runner
                .run("enabled", move || async move { Ok(()) })
                .await
        }
    }

    /// Disable a service (set Autostart=no on disk, optionally stop)
    pub async fn disable_service(
        &self,
        name: &str,
        opts: DisableServiceOptions,
    ) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".service")?;
        self.set_autostart(&name, false).await?;

        if opts.now {
            // Also stop the service
            let sup = self.supervisor.clone();
            let name_owned = name.clone();
            self.action_runner
                .run("disable+stop enqueued", move || async move {
                    sup.stop(&name_owned).await
                })
                .await
        } else {
            self.action_runner
                .run("disabled", move || async move { Ok(()) })
                .await
        }
    }

    /// Get log directory information for a service
    pub async fn service_log_info(&self, name: &str) -> ApiResult<LogInfoResponse> {
        let name = unit_name(name, ".service")?;

        // Check service exists
        let _ = self
            .supervisor
            .status(&name)
            .map_err(|_| ApiError::NotFound {
                kind: UnitKind::Service,
                name: name.to_string(),
            })?;

        // Get service config to find log directory
        let svc_cfg = self
            .repo
            .get_service(&name)
            .await
            .map_err(ApiError::internal)?;

        let log_directory = svc_cfg
            .and_then(|s| s.log)
            .and_then(|l| l.directory)
            .map(|p| p.to_string_lossy().to_string());

        Ok(LogInfoResponse { log_directory })
    }

    /// Read last N lines from service log
    pub async fn service_log_tail(&self, name: &str, lines: u64) -> ApiResult<String> {
        let info = self.service_log_info(name).await?;

        let log_dir = info.log_directory.ok_or_else(|| ApiError::NotFound {
            kind: UnitKind::Service,
            name: format!("{} (log directory not configured)", name),
        })?;

        let reader = LogReader::new(log_dir.into());
        reader.tail(lines).await.map_err(|e| ApiError::Internal {
            message: format!("failed to read log: {}", e),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::config::cgroup::Cgroup;
    use crate::config::service::{RestartPolicy, Service};
    use crate::config::timer::Timer;
    use crate::http::controllers::action_runner::ActionRegistry;
    use crate::orchestration::{ServiceEvent, ServiceHandle};
    use crate::repository::{ServiceStartPromise, TimerRuntimeState, TimerStatus};
    use async_trait::async_trait;
    use chrono::{DateTime, Utc};

    #[derive(Clone)]
    struct DummyRepo;

    #[async_trait]
    impl UnitRepository for DummyRepo {
        async fn refresh(&self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn list_services(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["test.service".into()])
        }
        async fn get_service(&self, _name: &str) -> anyhow::Result<Option<Service>> {
            Ok(None)
        }
        async fn list_timers(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec![])
        }
        async fn get_timer(&self, _name: &str) -> anyhow::Result<Option<Timer>> {
            Ok(None)
        }
        async fn timer_target_service(&self, _timer_name: &str) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
        async fn timer_state(
            &self,
            _timer_name: &str,
        ) -> anyhow::Result<Option<TimerRuntimeState>> {
            Ok(None)
        }
        async fn start_timer(&self, _timer_name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop_timer(&self, _timer_name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn next_timer_run(
            &self,
            _timer_name: &str,
            _now: DateTime<Utc>,
        ) -> anyhow::Result<Option<DateTime<Utc>>> {
            Ok(None)
        }
        async fn promises(&self, _now: DateTime<Utc>) -> anyhow::Result<Vec<ServiceStartPromise>> {
            Ok(vec![])
        }
        async fn list_timer_statuses(
            &self,
            _now: DateTime<Utc>,
        ) -> anyhow::Result<Vec<TimerStatus>> {
            Ok(vec![])
        }
        async fn list_cgroups(&self) -> anyhow::Result<Vec<(String, Cgroup)>> {
            Ok(vec![])
        }
        async fn get_unit_config(&self, _name: &str) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
    }

    #[derive(Clone)]
    struct DummySup;

    #[async_trait]
    impl Supervisor for DummySup {
        fn register(&self, _handle: ServiceHandle) -> anyhow::Result<()> {
            Ok(())
        }
        fn services(&self) -> Vec<ServiceHandle> {
            vec![]
        }
        fn subscribe_events(
            &self,
        ) -> anyhow::Result<tokio::sync::broadcast::Receiver<ServiceEvent>> {
            Err(anyhow::anyhow!("no"))
        }
        async fn start_all(&self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn start_selected(&self, _names: &[String]) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop_all(&self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn shutdown(&self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn start(&self, _name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop(&self, _name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn reload(&self, _name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn kill(&self, _name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn update_config(&self, _name: &str, _config: ServiceSection) -> anyhow::Result<()> {
            Ok(())
        }
        fn status(&self, name: &str) -> anyhow::Result<Arc<ServiceStatus>> {
            let now = Utc::now();
            Ok(Arc::new(ServiceStatus {
                name: name.to_string(),
                state: ServiceState::Running,
                pid: Some(1234),
                restart_policy: RestartPolicy::Always,
                pgid: None,
                last_known_pid: None,
                restarts: 0,
                stop_timeout: std::time::Duration::from_secs(10),
                last_state_change_at: now - chrono::Duration::seconds(100),
                running_since: Some(now - chrono::Duration::seconds(100)),
                down_since: None,
                in_state_for: Duration::from_secs(100),
                uptime: Some(Duration::from_secs(100)),
                downtime: None,
                next_restart_in: None,
            }))
        }
        fn list_statuses(&self) -> anyhow::Result<Vec<Arc<ServiceStatus>>> {
            Ok(vec![])
        }
    }

    #[derive(Clone)]
    struct FixedTime;
    impl TimeProvider for FixedTime {
        fn now_utc(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn started_at(&self) -> DateTime<Utc> {
            Utc::now()
        }
    }

    fn controller(repo: Arc<dyn UnitRepository>) -> ServicesController {
        let time = Arc::new(FixedTime);
        let metrics = Arc::new(MetricsProvider::new(time.clone()));
        let sup: Arc<Box<dyn Supervisor + Send>> = Arc::new(Box::new(DummySup));
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        ServicesController::new(repo, sup, time, metrics, runner)
    }

    #[tokio::test]
    async fn should_reject_a_name_that_is_not_a_unit_name() {
        // axum decodes `%2F` into `/`: the router alone lets a path through as
        // the name of a unit.
        let controller = controller(Arc::new(DummyRepo));

        for name in ["../x", "..", "", "a/b"] {
            let err = controller.service_status(name).await.expect_err(name);
            assert!(
                matches!(err, ApiError::InvalidRequest { .. }),
                "{name:?}: {err}"
            );
            let err = controller
                .enable_service(name, EnableServiceOptions { now: false })
                .await
                .expect_err(name);
            assert!(matches!(err, ApiError::InvalidRequest { .. }), "{name:?}");
        }
    }

    #[tokio::test]
    async fn should_report_an_unknown_unit_on_enable_as_not_found() {
        use crate::repository::fs::FsUnitRepository;

        let dir = tempfile::tempdir().unwrap();
        let controller = controller(Arc::new(
            FsUnitRepository::try_new(dir.path()).await.unwrap(),
        ));

        let err = controller
            .enable_service("missing", EnableServiceOptions { now: false })
            .await
            .expect_err("the unit does not exist");

        // Used to be an internal error (500) for a name that is simply unknown.
        assert!(
            matches!(err, ApiError::NotFound { ref name, .. } if name == "missing"),
            "{err}"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn should_list_services() {
        let repo: Arc<dyn UnitRepository> = Arc::new(DummyRepo);
        let time = Arc::new(FixedTime);
        let metrics = Arc::new(MetricsProvider::new(time.clone()));
        let sup: Arc<Box<dyn Supervisor + Send>> = Arc::new(Box::new(DummySup));
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        let controller = ServicesController::new(repo, sup, time, metrics, runner);

        let services = controller.list_services().await.unwrap();
        assert_eq!(services, vec!["test.service"]);
    }

    #[tokio::test]
    async fn should_get_service_status() {
        let repo: Arc<dyn UnitRepository> = Arc::new(DummyRepo);
        let time = Arc::new(FixedTime);
        let metrics = Arc::new(MetricsProvider::new(time.clone()));
        let sup: Arc<Box<dyn Supervisor + Send>> = Arc::new(Box::new(DummySup));
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        let controller = ServicesController::new(repo, sup, time, metrics, runner);

        let status = controller.service_status("test").await.unwrap();
        assert_eq!(status.name, "test");
        assert_eq!(status.state, ServiceState::Running);
    }
}
