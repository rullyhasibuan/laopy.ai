use axum::{http::StatusCode, response::{IntoResponse, Response}, Json};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
    #[error("invalid request: {0}")]
    BadRequest(&'static str),
    #[error("authentication failed")]
    Unauthorized,
    #[error("conflicting idempotent operation")]
    Conflict,
    #[error("insufficient wallet credits")]
    InsufficientFunds,
    #[error("upstream AI provider failed")]
    Upstream,
    #[error("internal operation failed")]
    Internal,
}

#[derive(Serialize)]
struct ErrorBody { error: &'static str }

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::Database(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23505") =>
                (StatusCode::CONFLICT, "resource_already_exists"),
            Self::Database(_) => (StatusCode::INTERNAL_SERVER_ERROR, "database_error"),
            Self::BadRequest(message) => {
                tracing::debug!(%message, "request validation failed");
                (StatusCode::BAD_REQUEST, "invalid_request")
            }
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Conflict => (StatusCode::CONFLICT, "idempotency_conflict"),
            Self::InsufficientFunds => (StatusCode::PAYMENT_REQUIRED, "insufficient_credits"),
            Self::Upstream => (StatusCode::BAD_GATEWAY, "provider_error"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        };
        if status.is_server_error() {
            tracing::error!(error = %self, "request failed");
        }
        (status, Json(ErrorBody { error: code })).into_response()
    }
}
