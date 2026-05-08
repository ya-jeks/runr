use super::*;
use crate::config::service::ServiceType;
use crate::http::{build_router, dto};
use crate::orchestration::ServiceState;
use crate::repository::TimerRuntimeState;
use anyhow::Result;
use axum::Router;
use axum::serve;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::oneshot;

struct TestApi;

#[async_trait::async_trait]
impl dto::RunrHttpApi for TestApi {
    async fn healthz(&self) -> dto::ApiResult<()> {
        Ok(())
    }
    async fn readyz(&self) -> dto::ApiResult<()> {
        Ok(())
    }
    async fn daemon_info(&self) -> dto::ApiResult<dto::DaemonInfo> {
        Ok(dto::DaemonInfo {
            name: "runr-test".into(),
            version: "test".into(),
            started_at: chrono::Utc::now(),
            pid: 1,
            self_vm_rss_bytes: 0,
            self_vm_hwm_bytes: 0,
            memory_vm_rss_bytes: 0,
            memory_vm_hwm_bytes: 0,
            cpu_usage_percent: 0.0,
            features: vec![],
        })
    }
    async fn capabilities(&self) -> dto::ApiResult<dto::CapabilityMatrix> {
        Ok(dto::CapabilityMatrix {
            supports_reload: true,
            supports_config_put: false,
            supports_actions_poll: true,
        })
    }
    async fn shutdown(&self) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn reload_units(&self) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn list_units(&self) -> dto::ApiResult<Vec<dto::UnitListItem>> {
        Ok(vec![])
    }
    async fn list_services(&self) -> dto::ApiResult<Vec<String>> {
        Ok(vec!["nginx.service".into()])
    }
    async fn list_timers(&self) -> dto::ApiResult<Vec<String>> {
        Ok(vec![])
    }
    async fn service_status(&self, name: &str) -> dto::ApiResult<dto::ServiceStatusDto> {
        Ok(dto::ServiceStatusDto {
            name: name.into(),
            state: ServiceState::Running,
            pid: Some(123),
            pgid: Some(123),
            restarts: 0,
            in_state_for_ms: 100,
            uptime_ms: Some(100),
            downtime_ms: None,
            next_restart_in_ms: None,
            started_at: Some(chrono::Utc::now()),
            autostart: true,
            service_type: ServiceType::Simple,
            memory_vm_rss_bytes: 0,
            memory_vm_hwm_bytes: 0,
            cpu_ticks: 0,
            cpu_usage_percent: 0.0,
            exec_start: None,
            exec_start_pre: None,
            exec_stop: None,
            exec_reload: None,
            restart_policy: None,
            restart_sec: None,
            kill_mode: None,
            timeout_stop_sec: None,
            timeout_start_sec: None,
            user: None,
            group: None,
            working_directory: None,
        })
    }
    async fn list_service_statuses(&self) -> dto::ApiResult<Vec<dto::ServiceStatusDto>> {
        Ok(vec![])
    }
    async fn timer_status(
        &self,
        _name: &str,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> dto::ApiResult<dto::TimerStatusDto> {
        Ok(dto::TimerStatusDto {
            name: "t".into(),
            state: TimerRuntimeState::Stopped,
            next_run: None,
            last_run: None,
            target_service: "s".into(),
            enabled: Some(true),
        })
    }
    async fn list_timer_statuses(
        &self,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> dto::ApiResult<Vec<dto::TimerStatusDto>> {
        Ok(vec![])
    }
    async fn get_service_config(&self, name: &str) -> dto::ApiResult<dto::UnitConfigText> {
        Ok(dto::UnitConfigText {
            name: name.into(),
            kind: dto::UnitKind::Service,
            source_path: None,
            etag: None,
            content_type: "text/plain".into(),
            body: "".into(),
        })
    }
    async fn get_timer_config(&self, name: &str) -> dto::ApiResult<dto::UnitConfigText> {
        Ok(dto::UnitConfigText {
            name: name.into(),
            kind: dto::UnitKind::Timer,
            source_path: None,
            etag: None,
            content_type: "text/plain".into(),
            body: "".into(),
        })
    }
    async fn start_service(
        &self,
        _name: &str,
        _opts: dto::StartOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn stop_service(
        &self,
        _name: &str,
        _opts: dto::StopOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn restart_service(
        &self,
        _name: &str,
        _opts: dto::RestartOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn reload_service(&self, _name: &str) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn kill_service(
        &self,
        _name: &str,
        _sig: dto::KillSignal,
        _scope: dto::KillScope,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn service_log_info(&self, _name: &str) -> dto::ApiResult<dto::LogInfoResponse> {
        Ok(dto::LogInfoResponse {
            log_directory: Some("/tmp/test-logs".into()),
        })
    }
    async fn service_log_tail(&self, _name: &str, _lines: u64) -> dto::ApiResult<String> {
        Ok("test log line\n".into())
    }
    async fn start_timer(&self, _name: &str) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn stop_timer(&self, _name: &str) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn enable_timer(
        &self,
        _name: &str,
        _opts: dto::EnableTimerOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn disable_timer(
        &self,
        _name: &str,
        _opts: dto::DisableTimerOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn enable_service(
        &self,
        _name: &str,
        _opts: dto::EnableServiceOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn disable_service(
        &self,
        _name: &str,
        _opts: dto::DisableServiceOptions,
    ) -> dto::ApiResult<dto::ActionAck> {
        Ok(dto::ActionAck {
            action_id: "ok".into(),
            accepted_at: chrono::Utc::now(),
            message: None,
        })
    }
    async fn timer_history(&self, _name: &str) -> dto::ApiResult<Vec<dto::TimerRunRecordDto>> {
        Ok(vec![])
    }
    async fn action_status(&self, _action_id: &str) -> dto::ApiResult<dto::ActionStatus> {
        Ok(dto::ActionStatus {
            action_id: "ok".into(),
            state: dto::ActionState::Succeeded,
            updated_at: chrono::Utc::now(),
            error: None,
            exit_code: Some(0),
        })
    }
    async fn get_unit_config(&self, name: &str) -> dto::ApiResult<dto::UnitConfigText> {
        Ok(dto::UnitConfigText {
            name: name.to_string(),
            kind: dto::UnitKind::Service,
            source_path: None,
            etag: None,
            content_type: "text/plain".into(),
            body: "test".into(),
        })
    }
}

async fn spawn_test_server() -> (SocketAddr, oneshot::Sender<()>) {
    let api: Arc<dyn dto::RunrHttpApi> = Arc::new(TestApi);
    let app: Router = build_router(api);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });
    (addr, tx)
}

#[tokio::test]
async fn should_reject_invalid_base() {
    let err = RunrClient::new("127.0.0.1:1".into()).unwrap_err();
    assert!(err.to_string().contains("http://"));
}

#[tokio::test]
async fn should_call_list_and_status_and_actions() -> Result<()> {
    let (addr, shutdown) = spawn_test_server().await;
    let base = format!("http://{}", addr);
    let cli = RunrClient::new(base)?;

    let units = cli.list_units().await?;
    assert_eq!(units.len(), 0);

    let st = cli.service_status("nginx.service").await?;
    assert_eq!(st.name, "nginx.service");
    assert_eq!(st.state, ServiceState::Running);

    let ack = cli.start_service("nginx.service").await?;
    assert_eq!(ack.action_id, "ok");
    cli.wait_action(&ack.action_id).await?;

    let _ = shutdown.send(());
    Ok(())
}

#[tokio::test]
async fn should_call_meta_and_info_caps() -> Result<()> {
    let (addr, shutdown) = spawn_test_server().await;
    let base = format!("http://{}", addr);
    let cli = RunrClient::new(base)?;

    cli.healthz().await?;
    cli.readyz().await?;

    let info = cli.daemon_info().await?;
    assert_eq!(info.name, "runr-test");

    let caps = cli.capabilities().await?;
    assert!(caps.supports_actions_poll);

    let _ = shutdown.send(());
    Ok(())
}

#[tokio::test]
async fn should_call_lists_and_timer_statuses() -> Result<()> {
    let (addr, shutdown) = spawn_test_server().await;
    let base = format!("http://{}", addr);
    let cli = RunrClient::new(base)?;

    let services = cli.list_services().await?;
    assert_eq!(services, vec!["nginx.service".to_string()]);
    let timers = cli.list_timers().await?;
    assert!(timers.is_empty());

    let _svc_statuses = cli.list_service_statuses().await?;
    let _tmr_statuses = cli.list_timer_statuses().await?;

    let t = cli.timer_status("backup").await?;
    assert_eq!(t.target_service, "s");

    let _ = shutdown.send(());
    Ok(())
}

#[tokio::test]
async fn should_call_service_and_timer_controls() -> Result<()> {
    let (addr, shutdown) = spawn_test_server().await;
    let base = format!("http://{}", addr);
    let cli = RunrClient::new(base)?;

    let ack = cli.reload_service("nginx.service").await?;
    assert_eq!(ack.action_id, "ok");

    let ack = cli
        .kill_service("nginx.service", dto::KillSignal::Term, dto::KillScope::Main)
        .await?;
    assert_eq!(ack.action_id, "ok");

    let ack = cli.start_timer("backup").await?;
    assert_eq!(ack.action_id, "ok");
    let ack = cli.stop_timer("backup").await?;
    assert_eq!(ack.action_id, "ok");

    let ack = cli
        .enable_timer("backup", dto::EnableTimerOptions { now: false })
        .await?;
    assert_eq!(ack.action_id, "ok");
    let ack = cli
        .disable_timer("backup", dto::DisableTimerOptions { now: false })
        .await?;
    assert_eq!(ack.action_id, "ok");

    let _ = shutdown.send(());
    Ok(())
}
