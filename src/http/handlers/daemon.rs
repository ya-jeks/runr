use std::sync::Arc;

use axum::{Extension, Json};

use crate::http::dto;

/// Health check endpoint
pub async fn healthz(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<(), dto::ApiError> {
    api.healthz().await
}

/// Readiness check endpoint
pub async fn readyz(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<(), dto::ApiError> {
    api.readyz().await
}

/// Get daemon information
pub async fn daemon_info(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::DaemonInfo>, dto::ApiError> {
    Ok(Json(api.daemon_info().await?))
}

/// Get daemon capabilities
pub async fn capabilities(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::CapabilityMatrix>, dto::ApiError> {
    Ok(Json(api.capabilities().await?))
}

/// Shutdown the daemon
pub async fn shutdown(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.shutdown().await?))
}
