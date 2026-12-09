use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use crate::http::dto::ApiError;

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match &self {
            ApiError::NotFound { .. } => (StatusCode::NOT_FOUND, "not_found", self.to_string()),
            ApiError::InvalidRequest { .. } => {
                (StatusCode::BAD_REQUEST, "invalid_request", self.to_string())
            }
            ApiError::Conflict { .. } => (StatusCode::CONFLICT, "conflict", self.to_string()),
            ApiError::NotSupported { .. } => (
                StatusCode::NOT_IMPLEMENTED,
                "not_supported",
                self.to_string(),
            ),
            ApiError::ActionNotFound { .. } => {
                (StatusCode::NOT_FOUND, "not_found", self.to_string())
            }
            ApiError::BackgroundNotFound { .. } => {
                (StatusCode::NOT_FOUND, "not_found", self.to_string())
            }
            ApiError::Unavailable { .. } => (
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                self.to_string(),
            ),
            ApiError::Internal { .. } => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                self.to_string(),
            ),
        };
        let body = ErrorBody {
            code,
            message: &message,
        };
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::dto::{ApiError, UnitKind};

    #[test]
    fn should_map_not_found_to_404() {
        let err = ApiError::NotFound {
            kind: UnitKind::Service,
            name: "svc".into(),
        };
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
