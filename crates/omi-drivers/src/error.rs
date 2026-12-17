use thiserror::Error;

/// Unified error type returned by `omi-drivers` HTTP utilities, signers, registry, and providers.
#[derive(Debug, Error)]
pub enum DriverError {
    #[error("invalid driver configuration: {0}")]
    InvalidConfig(String),
    #[error("{category}: unsupported provider {provider:?}")]
    UnknownProvider {
        category: &'static str,
        provider: String,
    },
    #[error("capability disabled: {0}")]
    CapabilityDisabled(String),
    #[error("webhook signature verification failed: {0}")]
    InvalidSignature(String),
    #[error("required signing/middle certificates are not configured: {0}")]
    MissingCertificates(String),
    #[error("payment: explicit capture not required for this gateway")]
    CaptureNotSupported,
    #[error("payment: refund is not supported for this gateway")]
    RefundNotSupported,
    #[error("oauth: provider userinfo missing unique user identifier: {0}")]
    MissingUid(String),
    #[error("ssrf guard: {0}")]
    SsrfBlocked(String),
    #[error("{context}: request failed: {message}")]
    HttpRequest { context: String, message: String },
    #[error("{context}: HTTP {status}: {body}")]
    HttpStatus {
        context: String,
        status: u16,
        body: String,
    },
    #[error("{context}: decode response: {message}")]
    Decode { context: String, message: String },
    #[error("{context}: {message}")]
    Provider { context: String, message: String },
    #[error("mail/smtp: {0}")]
    Smtp(String),
    #[error("crypto error: {0}")]
    Crypto(String),
}

pub type Result<T> = std::result::Result<T, DriverError>;
