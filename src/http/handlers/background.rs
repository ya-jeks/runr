//! HTTP handlers for background on demand services.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Path;
use axum::http::header;
use axum::response::Response;
use axum::{Extension, Json};

use crate::http::controllers::BackgroundController;
use crate::http::dto::{
    ActionAck, ApiError, BackgroundServiceResponse, BackgroundServiceStatus, RunBackgroundRequest,
};

/// Run a new background on demand service
pub async fn run_background(
    Extension(ctrl): Extension<Arc<BackgroundController>>,
    Json(req): Json<RunBackgroundRequest>,
) -> Result<Json<BackgroundServiceResponse>, ApiError> {
    Ok(Json(ctrl.run(req).await?))
}

/// List all background services
pub async fn list_background(
    Extension(ctrl): Extension<Arc<BackgroundController>>,
) -> Result<Json<Vec<BackgroundServiceStatus>>, ApiError> {
    Ok(Json(ctrl.list().await?))
}

/// Get status of a background service
pub async fn background_status(
    Path(id): Path<String>,
    Extension(ctrl): Extension<Arc<BackgroundController>>,
) -> Result<Json<BackgroundServiceStatus>, ApiError> {
    Ok(Json(ctrl.status(&id).await?))
}

/// Remove a background service (stops if running, deletes logs)
pub async fn remove_background(
    Path(id): Path<String>,
    Extension(ctrl): Extension<Arc<BackgroundController>>,
) -> Result<Json<ActionAck>, ApiError> {
    Ok(Json(ctrl.remove(&id).await?))
}

/// Stop a running background service (kill and mark as Failed)
pub async fn stop_background(
    Path(id): Path<String>,
    Extension(ctrl): Extension<Arc<BackgroundController>>,
) -> Result<Json<ActionAck>, ApiError> {
    Ok(Json(ctrl.stop(&id).await?))
}

/// Download log file for a background service
pub async fn download_background_log(
    Path(id): Path<String>,
    Extension(ctrl): Extension<Arc<BackgroundController>>,
) -> Result<Response, ApiError> {
    let data = ctrl.download_log(&id).await?;

    let response = Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}.log\"", id),
        )
        .body(Body::from(data))
        .map_err(|e| ApiError::Internal {
            message: format!("failed to build response: {}", e),
        })?;

    Ok(response)
}
