use thiserror::Error;

pub type Result<T> = std::result::Result<T, NetError>;

#[derive(Debug, Clone, Error)]
pub enum NetError {
    #[error("ssrf guard: {0}")]
    SsrfBlocked(String),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
    #[error("http client error: {0}")]
    Http(String),
    #[error("response body exceeded limit of {limit} bytes")]
    BodyTooLarge { limit: usize },
}
