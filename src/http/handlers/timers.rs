use std::sync::Arc;

use axum::extract::Path;
use axum::{Extension, Json};

use crate::http::dto;

/// List all timers
pub async fn list_timers(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<Vec<dto::UnitName>>, dto::ApiError> {
    Ok(Json(api.list_timers().await?))
}

/// List timer statuses
pub async fn list_timer_statuses(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<Vec<dto::TimerStatusDto>>, dto::ApiError> {
    let now = chrono::Utc::now();
    Ok(Json(api.list_timer_statuses(now).await?))
}

/// Get timer status
pub async fn timer_status(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::TimerStatusDto>, dto::ApiError> {
    let now = chrono::Utc::now();
    Ok(Json(api.timer_status(&name, now).await?))
}

/// Start a timer
pub async fn start_timer(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.start_timer(&name).await?))
}

/// Stop a timer
pub async fn stop_timer(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.stop_timer(&name).await?))
}

/// Enable a timer
pub async fn enable_timer(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::EnableTimerOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.enable_timer(&name, opts).await?))
}

/// Disable a timer
pub async fn disable_timer(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
    Json(opts): Json<dto::DisableTimerOptions>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.disable_timer(&name, opts).await?))
}

/// Get timer history
pub async fn timer_history(
    Path(name): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<Vec<dto::TimerRunRecordDto>>, dto::ApiError> {
    Ok(Json(api.timer_history(&name).await?))
}
