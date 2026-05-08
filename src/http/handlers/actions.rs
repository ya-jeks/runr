use std::sync::Arc;

use axum::extract::Path;
use axum::{Extension, Json};

use crate::http::dto;

/// Get action status by ID
pub async fn action_status(
    Path(id): Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ActionStatus>, dto::ApiError> {
    Ok(Json(api.action_status(&id).await?))
}
