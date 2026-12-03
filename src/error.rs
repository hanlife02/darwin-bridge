use thiserror::Error;

/// Canonical error type for `darwin-bridge` operations.
#[derive(Debug, Error)]
pub enum BridgeError {
    #[error(
        "invalid host alias '{0}': must be 1-253 chars of [A-Za-z0-9._:@-] and not start with '-'"
    )]
    InvalidHost(String),

    #[error("invalid job id '{0}': must be 1-48 chars of [a-z0-9_-]")]
    InvalidJobId(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("ssh binary not found in PATH")]
    SshNotFound,

    #[error("ssh command failed for '{host}': {message}")]
    SshExecution { host: String, message: String },

    #[error("unsafe control socket directory '{path}': {reason}")]
    SocketDirUnsafe { path: String, reason: String },

    #[error("control socket path exceeds macOS UNIX socket limit ({len} bytes >= 100): {path}")]
    SocketPathTooLong { path: String, len: usize },

    #[error("file too large or truncated: {0}")]
    FileTooLarge(String),

    #[error("edit conflict: {0}")]
    EditConflict(String),

    #[error("tunnel error: {0}")]
    TunnelError(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, BridgeError>;
