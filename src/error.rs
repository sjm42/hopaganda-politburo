use std::num::TryFromIntError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    PolicyField { field: &'static str, message: &'static str },
    #[error("resource not found")]
    NotFound,
    #[error("the database already has a despot password")]
    AlreadyBootstrapped,
    #[error("bootstrap the despot password first")]
    NotBootstrapped,
    #[error("If-Match did not match the current version")]
    Stale,
    #[error("If-Match with a strong content ETag is required")]
    Precondition,
    #[error("authentication required")]
    Unauthenticated,
    #[error("device credential is invalid or expired")]
    UnauthorizedDevice,
    #[error("the enrollment window is closed")]
    EnrollmentClosed,
    #[error("the relay is already enrolled")]
    AlreadyActive,
    #[error("enrollment rejected")]
    Rejected,
    #[error("digest does not match the payload")]
    DigestMismatch,
    #[error("backup belongs to another relay")]
    IdentityMismatch,
    #[error("the relay's backup storage quota is full")]
    BackupQuota,
    #[error("storage or recovery is unavailable")]
    Unavailable,
    #[error("CSRF token is missing or invalid")]
    Csrf,
    #[error("too many attempts, retry in 30 seconds")]
    RateLimit,
    #[error("the storage task is unavailable")]
    StorageOffline,
    #[error("unsupported database schema version {0}")]
    Schema(i64),
    #[error("the system clock is before the Unix epoch")]
    Clock(#[from] std::time::SystemTimeError),
    #[error("a persisted counter is out of range")]
    Counter(#[from] TryFromIntError),
    #[error("a persisted counter is exhausted")]
    Exhausted,
    #[error("database operation failed")]
    Database(#[from] turso::Error),
    #[error("invalid stored content")]
    Json(#[from] serde_json::Error),
    #[error("invalid Hopaganda record")]
    Protocol(#[from] hopaganda_proto::Error),
    #[error("content cannot be rendered for the E1002 profile")]
    Render(hopaganda_render::RenderError),
    #[error("PNG encoding failed")]
    Png(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("local I/O failed")]
    Io(#[from] std::io::Error),
    #[error("internal task failed")]
    Task(#[from] tokio::task::JoinError),
    #[error("password hashing failed")]
    Password(argon2::password_hash::Error),
    #[error("random generation failed")]
    Random(getrandom::Error),
    #[error("page rendering failed")]
    Template(#[from] askama::Error),
}

impl From<hopaganda_render::RenderError> for Error {
    fn from(error: hopaganda_render::RenderError) -> Self {
        Self::Render(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
