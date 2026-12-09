use super::units::UnitKind;

/// API error types for distinguishing different failure scenarios
#[derive(thiserror::Error, Debug)]
pub enum ApiError {
    #[error("not found: {kind:?} {name}")]
    NotFound { kind: UnitKind, name: String },

    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    #[error("conflict: {message}")]
    Conflict { message: String },

    #[error("operation not supported: {message}")]
    NotSupported { message: String },

    #[error("internal error: {message}")]
    Internal { message: String },

    #[error("action not found: {id}")]
    ActionNotFound { id: String },

    #[error("background service not found: {id}")]
    BackgroundNotFound { id: String },

    #[error("service unavailable: {message}")]
    Unavailable { message: String },
}

impl ApiError {
    /// Create an Internal error from any displayable value.
    pub fn internal(e: impl std::fmt::Display) -> Self {
        Self::Internal {
            message: e.to_string(),
        }
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;
