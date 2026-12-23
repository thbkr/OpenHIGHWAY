use thiserror::Error;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid flow graph: {0}")]
    InvalidGraph(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("backend '{backend}' error: {message}")]
    Backend { backend: String, message: String },

    #[error("runtime execution error: {0}")]
    Runtime(String),

    /// The operation was stopped by a user cancellation request (not a tool failure).
    #[error("cancelled")]
    Cancelled,

    /// The request clashes with current state (e.g. a run is already active for the project).
    #[error("conflict: {0}")]
    Conflict(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
