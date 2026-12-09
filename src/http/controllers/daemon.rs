use std::sync::Arc;

use crate::common::metrics::MetricsProvider;
use crate::http::controllers::action_runner::ActionRunner;
use crate::http::dto::{ActionAck, ApiError, ApiResult, CapabilityMatrix, DaemonInfo};
use crate::orchestration::{ShutdownSignal, Supervisor};

/// Controller for daemon-level operations: healthz, info, capabilities, shutdown
#[derive(Clone)]
pub struct DaemonController {
    supervisor: Arc<Box<dyn Supervisor + Send>>,
    metrics: Arc<MetricsProvider>,
    action_runner: ActionRunner,
    started_at: chrono::DateTime<chrono::Utc>,
    /// Raises the process-wide shutdown so that `main` exits after the services stopped.
    shutdown: ShutdownSignal,
}

impl DaemonController {
    pub fn new(
        supervisor: Arc<Box<dyn Supervisor + Send>>,
        metrics: Arc<MetricsProvider>,
        action_runner: ActionRunner,
        started_at: chrono::DateTime<chrono::Utc>,
        shutdown: ShutdownSignal,
    ) -> Self {
        Self {
            supervisor,
            metrics,
            action_runner,
            started_at,
            shutdown,
        }
    }

    pub async fn healthz(&self) -> ApiResult<()> {
        Ok(())
    }

    /// The supervisor is ready until a shutdown has been requested: a supervisor
    /// that is stopping its services must not be reported as a healthy instance.
    pub async fn readyz(&self) -> ApiResult<()> {
        if self.shutdown.requested_code().is_some() {
            return Err(ApiError::Unavailable {
                message: "shutdown in progress".to_string(),
            });
        }
        Ok(())
    }

    pub async fn daemon_info(&self) -> ApiResult<DaemonInfo> {
        let pid = std::process::id() as i32;
        let (vm_rss, vm_hwm, _ticks, cpu_pct) = self.metrics.get_process_metrics(pid).await;
        let (self_vm_rss, self_vm_hwm) = self.metrics.get_process_metrics_self(pid);
        Ok(DaemonInfo {
            name: "runr".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            started_at: self.started_at,
            pid,
            self_vm_rss_bytes: self_vm_rss,
            self_vm_hwm_bytes: self_vm_hwm,
            memory_vm_rss_bytes: vm_rss,
            memory_vm_hwm_bytes: vm_hwm,
            cpu_usage_percent: cpu_pct,
            features: vec![],
        })
    }

    pub async fn capabilities(&self) -> ApiResult<CapabilityMatrix> {
        Ok(CapabilityMatrix {
            supports_reload: true,
            supports_config_put: false,
            supports_actions_poll: true,
        })
    }

    /// Stops all services and then the supervisor process itself.
    ///
    /// Stopping only the services would leave a process that still answers
    /// `/healthz` and `/readyz` with 200 while managing nothing.
    pub async fn shutdown(&self) -> ApiResult<ActionAck> {
        let sup = self.supervisor.clone();
        let shutdown = self.shutdown.clone();
        self.action_runner
            .run("shutdown enqueued", move || async move {
                let result = sup.shutdown().await;
                // `main` owns the exit: it performs the (now quick) shutdown
                // sequence and terminates the process.
                shutdown.request(0);
                result
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::service::{RestartPolicy, ServiceSection};
    use crate::http::controllers::action_runner::ActionRegistry;
    use crate::orchestration::{
        ServiceEvent, ServiceHandle, ServiceState, ServiceStatus, TimeProvider,
    };
    use async_trait::async_trait;
    use chrono::{DateTime, Utc};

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
                pgid: Some(1234),
                last_known_pid: Some(1234),
                restarts: 0,
                stop_timeout: std::time::Duration::from_secs(10),
                last_state_change_at: now - chrono::Duration::seconds(100),
                running_since: Some(now - chrono::Duration::seconds(100)),
                down_since: None,
                in_state_for: std::time::Duration::from_secs(100),
                uptime: Some(std::time::Duration::from_secs(100)),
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

    #[tokio::test]
    async fn should_return_healthz_ok() {
        let time = Arc::new(FixedTime);
        let metrics = Arc::new(MetricsProvider::new(time.clone()));
        let sup: Arc<Box<dyn Supervisor + Send>> = Arc::new(Box::new(DummySup));
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        let controller =
            DaemonController::new(sup, metrics, runner, Utc::now(), ShutdownSignal::default());

        let result = controller.healthz().await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn should_return_daemon_info() {
        let time = Arc::new(FixedTime);
        let metrics = Arc::new(MetricsProvider::new(time.clone()));
        let sup: Arc<Box<dyn Supervisor + Send>> = Arc::new(Box::new(DummySup));
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        let controller =
            DaemonController::new(sup, metrics, runner, Utc::now(), ShutdownSignal::default());

        let info = controller.daemon_info().await.unwrap();
        assert_eq!(info.name, "runr");
        assert!(info.pid > 0);
    }
}
