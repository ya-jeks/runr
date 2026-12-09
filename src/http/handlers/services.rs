use std::sync::Arc;

use axum::extract::Path;
use axum::{Extension, Json};

use crate::http::dto;

/// List all services
pub async fn list_services(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<Vec<dto::UnitName>>, dto::ApiError> {
    Ok(Json(api.list_services().await?))
}

/// List service statuses
pub async fn list_service_statuses(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<Vec<dto::ServiceStatusDto>>, dto::ApiError> {
    Ok(Json(api.list_service_statuses().await?))
}

/// Get service status
pub async fn service_status(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ServiceStatusDto>, dto::ApiError> {
    Ok(Json(api.service_status(&name).await?))
}

/// Start a service
pub async fn start_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::StartOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.start_service(&name, opts).await?))
}

/// Stop a service
pub async fn stop_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::StopOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.stop_service(&name, opts).await?))
}

/// Restart a service
pub async fn restart_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::RestartOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.restart_service(&name, opts).await?))
}

/// Reload a service
pub async fn reload_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.reload_service(&name).await?))
}

/// Request body for kill operation
#[derive(serde::Deserialize)]
pub struct KillBody {
    pub sig: dto::KillSignal,
    pub scope: dto::KillScope,
}

/// Kill a service
pub async fn kill_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(body): Json<KillBody>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.kill_service(&name, body.sig, body.scope).await?))
}

/// Enable a service
pub async fn enable_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::EnableServiceOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.enable_service(&name, opts).await?))
}

/// Disable a service
pub async fn disable_service(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::DisableServiceOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.disable_service(&name, opts).await?))
}

/// Get service log info (log directory path)
pub async fn service_log_info(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::LogInfoResponse>, dto::ApiError> {
    Ok(Json(api.service_log_info(&name).await?))
}

/// Get last N lines from service log
pub async fn service_log_tail(
    Path(name): Path<String>,
    axum::extract::Query(query): axum::extract::Query<dto::LogQuery>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<String, dto::ApiError> {
    // Without a limit the whole log file used to be read into memory.
    let lines = query
        .lines
        .unwrap_or(dto::DEFAULT_LOG_LINES)
        .min(dto::MAX_LOG_LINES);
    api.service_log_tail(&name, lines).await
}
