use std::sync::Arc;

use axum::{
    Extension, Router,
    routing::{delete, get, post},
};
use tower_http::trace::TraceLayer;

pub mod api_impl;
pub mod controllers;
pub mod dto;
pub mod errors;
pub mod handlers;

pub use api_impl::HttpApiImpl;
pub use dto::*;

/// Builds `axum::Router` with meta/health and control routes.
/// Public function — covered by unit tests below.
pub fn build_router(api: Arc<dyn dto::RunrHttpApi>) -> Router {
    let api_v1 = Router::new()
        .route("/healthz", get(handlers::healthz))
        .route("/readyz", get(handlers::readyz))
        .route("/daemon/info", get(handlers::daemon_info))
        .route("/daemon/shutdown", post(handlers::shutdown))
        .route("/capabilities", get(handlers::capabilities))
        // repository
        .route("/units/reload", post(handlers::reload_units))
        .route("/units/:name/config", get(handlers::get_unit_config))
        // listing / status
        .route("/units", get(handlers::list_units))
        .route("/services", get(handlers::list_services))
        .route("/timers", get(handlers::list_timers))
        .route("/services/statuses", get(handlers::list_service_statuses))
        .route("/timers/statuses", get(handlers::list_timer_statuses))
        .route("/services/:name", get(handlers::service_status))
        .route("/timers/:name", get(handlers::timer_status))
        // controls: services
        .route("/services/:name/start", post(handlers::start_service))
        .route("/services/:name/stop", post(handlers::stop_service))
        .route("/services/:name/restart", post(handlers::restart_service))
        .route("/services/:name/reload", post(handlers::reload_service))
        .route("/services/:name/kill", post(handlers::kill_service))
        .route("/services/:name/enable", post(handlers::enable_service))
        .route("/services/:name/disable", post(handlers::disable_service))
        // service logs
        .route("/services/:name/log/info", get(handlers::service_log_info))
        .route("/services/:name/log", get(handlers::service_log_tail))
        // controls: timers
        .route("/timers/:name/start", post(handlers::start_timer))
        .route("/timers/:name/stop", post(handlers::stop_timer))
        .route("/timers/:name/enable", post(handlers::enable_timer))
        .route("/timers/:name/disable", post(handlers::disable_timer))
        .route("/timers/:name/history", get(handlers::timer_history))
        .route("/actions/:id", get(handlers::action_status))
        .layer(Extension(api));

    Router::new()
        .nest("/api/v1", api_v1)
        .layer(TraceLayer::new_for_http())
}

/// Builds `axum::Router` with background on demand service routes.
/// This router requires a separate BackgroundController extension.
pub fn build_background_router(ctrl: Arc<controllers::BackgroundController>) -> Router {
    Router::new()
        .route("/background", post(handlers::run_background))
        .route("/background", get(handlers::list_background))
        .route("/background/:id", get(handlers::background_status))
        .route("/background/:id", delete(handlers::remove_background))
        .route("/background/:id/stop", post(handlers::stop_background))
        .route(
            "/background/:id/log",
            get(handlers::download_background_log),
        )
        .layer(Extension(ctrl))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::service::ServiceType;
    use crate::orchestration::ServiceState;
    use crate::repository::TimerRuntimeState;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt; // for `oneshot`

    struct DummyApi;

    #[async_trait::async_trait]
    impl dto::RunrHttpApi for DummyApi {
        async fn healthz(&self) -> dto::ApiResult<()> {
            Ok(())
        }
        async fn readyz(&self) -> dto::ApiResult<()> {
            Ok(())
        }
        async fn daemon_info(&self) -> dto::ApiResult<dto::DaemonInfo> {
            Ok(dto::DaemonInfo {
                name: "runr".into(),
                version: "0.0.0".into(),
                started_at: chrono::Utc::now(),
                pid: std::process::id() as i32,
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
                supports_reload: false,
                supports_config_put: false,
                supports_actions_poll: true,
            })
        }
        async fn shutdown(&self) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn reload_units(&self) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn list_units(&self) -> dto::ApiResult<Vec<dto::UnitListItem>> {
            Ok(vec![dto::UnitListItem {
                name: "a.service".into(),
                kind: dto::UnitKind::Service,
                state: "Running".into(),
                active_at: None,
                summary: Some("pid=1".into()),
                metrics: None,
            }])
        }
        async fn list_services(&self) -> dto::ApiResult<Vec<dto::UnitName>> {
            Ok(vec!["a.service".into(), "b.service".into()])
        }
        async fn list_timers(&self) -> dto::ApiResult<Vec<dto::UnitName>> {
            Ok(vec!["a".into(), "backup".into()])
        }
        async fn service_status(&self, name: &str) -> dto::ApiResult<dto::ServiceStatusDto> {
            Ok(dto::ServiceStatusDto {
                name: name.into(),
                state: ServiceState::Running,
                pid: Some(1),
                pgid: Some(1),
                restarts: 0,
                in_state_for_ms: 1000,
                uptime_ms: Some(1000),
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
            Ok(vec![dto::ServiceStatusDto {
                name: "a.service".into(),
                state: ServiceState::Running,
                pid: Some(1),
                pgid: Some(1),
                restarts: 0,
                in_state_for_ms: 1000,
                uptime_ms: Some(1000),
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
            }])
        }
        async fn timer_status(
            &self,
            name: &str,
            _now: chrono::DateTime<chrono::Utc>,
        ) -> dto::ApiResult<dto::TimerStatusDto> {
            Ok(dto::TimerStatusDto {
                name: name.into(),
                state: TimerRuntimeState::Started,
                next_run: None,
                last_run: None,
                target_service: "a.service".into(),
                enabled: Some(true),
            })
        }
        async fn list_timer_statuses(
            &self,
            _now: chrono::DateTime<chrono::Utc>,
        ) -> dto::ApiResult<Vec<dto::TimerStatusDto>> {
            Ok(vec![dto::TimerStatusDto {
                name: "a".into(),
                state: TimerRuntimeState::Started,
                next_run: None,
                last_run: None,
                target_service: "a.service".into(),
                enabled: Some(true),
            }])
        }
        async fn get_service_config(&self, _name: &str) -> dto::ApiResult<dto::UnitConfigText> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn get_timer_config(&self, _name: &str) -> dto::ApiResult<dto::UnitConfigText> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn start_service(
            &self,
            _name: &str,
            _opts: dto::StartOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn stop_service(
            &self,
            _name: &str,
            _opts: dto::StopOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn restart_service(
            &self,
            _name: &str,
            _opts: dto::RestartOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn reload_service(&self, _name: &str) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn kill_service(
            &self,
            _name: &str,
            _sig: dto::KillSignal,
            _scope: dto::KillScope,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn service_log_info(&self, _name: &str) -> dto::ApiResult<dto::LogInfoResponse> {
            Ok(dto::LogInfoResponse {
                log_directory: Some("/tmp/logs".into()),
            })
        }
        async fn service_log_tail(&self, _name: &str, _lines: u64) -> dto::ApiResult<String> {
            Ok("test log line\n".into())
        }
        async fn start_timer(&self, _name: &str) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn stop_timer(&self, _name: &str) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn enable_timer(
            &self,
            _name: &str,
            _opts: dto::EnableTimerOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn disable_timer(
            &self,
            _name: &str,
            _opts: dto::DisableTimerOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn enable_service(
            &self,
            _name: &str,
            _opts: dto::EnableServiceOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn disable_service(
            &self,
            _name: &str,
            _opts: dto::DisableServiceOptions,
        ) -> dto::ApiResult<dto::ActionAck> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
            })
        }
        async fn timer_history(&self, _name: &str) -> dto::ApiResult<Vec<dto::TimerRunRecordDto>> {
            Ok(vec![])
        }
        async fn action_status(&self, _action_id: &str) -> dto::ApiResult<dto::ActionStatus> {
            Err(dto::ApiError::NotSupported {
                message: "not implemented".into(),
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

    #[tokio::test]
    async fn should_return_200_on_healthz() {
        let api: Arc<dyn dto::RunrHttpApi> = Arc::new(DummyApi);
        let app = build_router(api);

        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/healthz")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn should_route_list_services() {
        let api: Arc<dyn dto::RunrHttpApi> = Arc::new(DummyApi);
        let app = build_router(api);

        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/services")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
    }

    async fn status_of(uri: &str) -> StatusCode {
        let api: Arc<dyn dto::RunrHttpApi> = Arc::new(DummyApi);
        let app = build_router(api);

        app.oneshot(
            Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
    }

    #[tokio::test]
    async fn should_route_ordinary_unit_names() {
        for uri in [
            "/api/v1/services/nginx.service",
            "/api/v1/services/nginx",
            "/api/v1/timers/backup.timer",
            "/api/v1/units/nginx.service/config",
        ] {
            assert_eq!(status_of(uri).await, StatusCode::OK, "{uri}");
        }
    }
}

#[cfg(test)]
mod path_parameter_tests {
    use axum::extract::Path;
    use axum::http::Request;
    use axum::routing::get;
    use tower::ServiceExt;

    use super::Router;

    async fn echo_name(Path(name): Path<String>) -> String {
        name
    }

    #[tokio::test]
    async fn should_decode_percent_encoded_path_parameters() {
        let app: Router = Router::new().route("/services/:name", get(echo_name));

        async fn name_of(app: &Router, uri: &str) -> String {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let body = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            String::from_utf8_lossy(&body).into_owned()
        }

        // The router matches on the raw path, so `%2F` does not change the route,
        // but the handler still receives `/`. A unit name is used as a file name:
        // this is why the controllers check every name they get (see
        // `controllers::unit_name`) instead of relying on the router.
        assert_eq!(
            name_of(&app, "/services/nginx.service").await,
            "nginx.service"
        );
        assert_eq!(
            name_of(&app, "/services/..%2F..%2Fetc%2Fpasswd").await,
            "../../etc/passwd"
        );
        assert_eq!(name_of(&app, "/services/%2E%2E").await, "..");
    }
}
