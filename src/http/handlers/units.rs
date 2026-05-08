use std::sync::Arc;

use axum::{Extension, Json};

use crate::http::dto;

/// List all units (services, timers, cgroups)
pub async fn list_units(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<Vec<dto::UnitListItem>>, dto::ApiError> {
    Ok(Json(api.list_units().await?))
}

/// Reload all units from configuration
pub async fn reload_units(
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::ActionAck>, dto::ApiError> {
    Ok(Json(api.reload_units().await?))
}

/// Get unit configuration
pub async fn get_unit_config(
    axum::extract::Path(name): axum::extract::Path<String>,
    Extension(api): Extension<Arc<dyn dto::RunrHttpApi>>,
) -> Result<Json<dto::UnitConfigText>, dto::ApiError> {
    Ok(Json(api.get_unit_config(&name).await?))
}
