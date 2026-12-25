use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use random_image_core::Error as CoreError;

/// Error type used by HTTP handlers.
#[derive(Debug)]
pub(crate) enum AppError {
    Core(CoreError),
    Unauthorized,
    Forbidden,
    NotFound,
    Internal(String),
}

impl From<CoreError> for AppError {
    fn from(value: CoreError) -> Self {
        AppError::Core(value)
    }
}

impl From<tokio::task::JoinError> for AppError {
    fn from(value: tokio::task::JoinError) -> Self {
        AppError::Internal(format!("background task failed: {value}"))
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::Unauthorized => {
                (StatusCode::SEE_OTHER, [(header::LOCATION, "/login")]).into_response()
            }
            AppError::Forbidden => (StatusCode::FORBIDDEN, "Forbidden").into_response(),
            AppError::NotFound => (StatusCode::NOT_FOUND, "Not found").into_response(),
            AppError::Internal(message) => {
                tracing::error!(error = %message, "internal server error");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error").into_response()
            }
            AppError::Core(err) => match err {
                CoreError::NotFound(_) => (StatusCode::NOT_FOUND, "Not found").into_response(),
                CoreError::InvalidInput(message) => {
                    (StatusCode::BAD_REQUEST, message).into_response()
                }
                CoreError::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
                other => {
                    tracing::error!(error = %other, "core error while handling request");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error").into_response()
                }
            },
        }
    }
}
