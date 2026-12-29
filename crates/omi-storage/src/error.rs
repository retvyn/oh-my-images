use thiserror::Error;

/// Unified error type returned by all `omi-storage` operations.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("storage: object not found")]
    NotFound,
    #[error("storage: invalid object key: {0}")]
    InvalidKey(String),
    #[error("storage: operation not supported by provider: {0}")]
    UnsupportedOperation(String),
    #[error("storage: unsupported provider: {0}")]
    UnsupportedProvider(String),
    #[error("storage: invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("storage: authentication failed: {0}")]
    Auth(String),
    #[error("storage: host key verification failed: {0}")]
    HostKeyMismatch(String),
    #[error("storage: io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("storage: object exceeds size limit of {limit} bytes")]
    TooLarge { limit: usize },
    #[error("storage/{provider}: {message}")]
    Backend { provider: String, message: String },
}

impl StorageError {
    pub fn backend(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Backend {
            provider: provider.into(),
            message: message.into(),
        }
    }
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound)
    }
    pub fn is_invalid_key(&self) -> bool {
        matches!(self, Self::InvalidKey(_))
    }
}

pub type StorageResult<T> = Result<T, StorageError>;
