use sigy_core::{budget::BudgetError, money::MoneyError, pricing::PricingError};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("library already owned by another process")]
    LibraryBusy,
    #[error("control protocol failed: {0}")]
    Protocol(&'static str),
    #[error("control message is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("service request timed out; a submitted change may have completed")]
    Timeout,
    #[error("service is shutting down")]
    ServiceStopped,
    #[error("service rejected the request: {message}")]
    Remote { code: String, message: String },
    #[error("catalog operation failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    Budget(#[from] BudgetError),
    #[error(transparent)]
    Money(#[from] MoneyError),
    #[error(transparent)]
    Pricing(#[from] PricingError),
    #[error("paid provider work refused: {0}")]
    ProviderRefused(&'static str),
    #[error("invalid {0}")]
    InvalidInput(&'static str),
    #[error("catalog schema {found} is newer than supported schema {supported}")]
    FutureSchema { found: i64, supported: i64 },
    #[error("the database is not a recognized Sigy catalog")]
    ForeignCatalog,
    #[error("catalog integrity check failed; preserve the library for recovery")]
    CatalogIntegrity,
    #[error("record not found")]
    NotFound,
    #[error("idempotency key was reused with different request parameters")]
    IdempotencyConflict,
    #[error("request state does not permit this operation")]
    RequestState,
    #[error("ledger integrity check failed")]
    LedgerIntegrity,
    #[error("capture journal integrity check failed")]
    CaptureIntegrity,
    #[error("source catalog integrity check failed")]
    SourceIntegrity,
    #[error("source catalog admission limit reached")]
    SourceCapacity,
    #[error("podcast subscription catalog integrity check failed")]
    PodcastIntegrity,
    #[error("podcast subscription admission limit reached")]
    PodcastCapacity,
    #[error(
        "DVR quota is unavailable or exhausted; configure storage or remove eligible recordings"
    )]
    StorageQuota,
    #[error("DVR storage integrity check failed; preserve the library for recovery")]
    StorageIntegrity,
    #[error("media store {store_id} is unavailable or unmounted")]
    MissingMediaStore { store_id: String },
    #[error("media object {key} is missing")]
    MissingMediaObject { key: String },
    #[error("this operation requires the persistent service; run service start first")]
    ServiceRequired,
    #[error("source destination is not authorized by its network policy")]
    DestinationDenied,
    #[error("source acquisition failed: {0}")]
    Acquisition(&'static str),
    #[error("bounded native containment unavailable: {0}; inspect `sigy doctor`")]
    NativeContainment(#[source] processkit::Error),
    #[error("directory refresh failed: {0}")]
    DirectoryRefresh(String),
    #[error("Directory refreshes are limited to one every 2 seconds. Try again shortly.")]
    DirectoryRefreshRate,
    #[error("local analysis failed: {0}")]
    Analysis(&'static str),
    #[error("capture revision or worker generation is stale; reread current state")]
    StaleCapture,
    #[error("capture admission limit reached")]
    CaptureCapacity,
    #[error(transparent)]
    CaptureTransition(#[from] sigy_core::capture::InvalidTransition),
    #[error("system clock cannot be represented: {0}")]
    Clock(#[from] std::time::SystemTimeError),
    #[error(
        "change cursor expired; run `sigy changes --json` to restart from earliest retained cursor"
    )]
    CursorExpired,
    #[error(
        "change cursor belongs to another library or restored backup; run `sigy changes --json` to resync"
    )]
    CursorOtherEpoch,
}

impl Error {
    /// Keeps the service failure code with the message the client already shows.
    #[must_use]
    pub fn remote(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Remote {
            code: code.into(),
            message: message.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
