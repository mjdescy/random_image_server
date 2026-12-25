use thiserror::Error;

/// Errors returned by the core library.
#[derive(Debug, Error)]
pub enum Error {
    /// Invalid configuration file or value.
    #[error("configuration error: {0}")]
    Config(String),
    /// Filesystem error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// SQLite error.
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    /// Requested resource does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// Operation conflicts with existing state.
    #[error("conflict: {0}")]
    Conflict(String),
    /// Invalid user input.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Password hashing or verification failure.
    #[error("password error: {0}")]
    Password(String),
    /// JSON serialization/deserialization error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Convenience result type used throughout the core library.
pub type Result<T> = std::result::Result<T, Error>;
