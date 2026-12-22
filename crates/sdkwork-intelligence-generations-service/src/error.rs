//! Error types for the generations service.

use thiserror::Error;

/// Errors that can occur within the generations bounded context.
#[derive(Debug, Error)]
pub enum GenerationsError {
    /// Requested resource was not found.
    #[error("not found: {0}")]
    NotFound(String),

    /// Persistence layer error.
    #[error("storage error: {0}")]
    Storage(String),

    /// Invalid input from the caller.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// External provider error.
    #[error("provider error: {0}")]
    Provider(String),

    /// Asset catalog integration error.
    #[error("asset error: {0}")]
    Asset(String),

    /// The generation cannot be transitioned to the requested state.
    #[error("conflict: {0}")]
    Conflict(String),

    /// Rate limit or quota exceeded.
    #[error("rate limited: {0}")]
    RateLimited(String),

    /// Credit estimation is not wired on this deployment. The pricing port
    /// lives in the composition host (cloudrouter); a missing implementation
    /// is a deployment misconfiguration, reported as 501.
    #[error("generation pricing estimation is not configured on this deployment")]
    PricingNotConfigured,

    /// The pricing engine rejected an estimation request.
    #[error("pricing error: {0}")]
    Pricing(String),

    /// The delivery-policy resolver is not wired on this deployment.
    #[error("generation delivery policy resolution is not configured on this deployment")]
    DeliveryNotConfigured,

    /// The backend-operations repository is not wired on this deployment.
    #[error("generation operations repository is not configured on this deployment")]
    AdminNotConfigured,

    /// The storage center rejected or failed a delivery-policy resolution.
    #[error("delivery policy error: {0}")]
    Delivery(String),

    /// Unclassified internal error.
    #[error("internal error: {0}")]
    Internal(String),
}

impl GenerationsError {
    /// Machine-readable stage for structured failure logs and the
    /// `failedStage` ProblemDetail extension.
    #[must_use]
    pub fn failed_stage(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::Storage(_) => "storage",
            Self::InvalidInput(_) => "invalid_input",
            Self::Provider(_) => "provider_error",
            Self::Asset(_) => "asset_error",
            Self::Conflict(_) => "conflict",
            Self::RateLimited(_) => "rate_limited",
            Self::PricingNotConfigured => "pricing_not_configured",
            Self::Pricing(_) => "pricing_failed",
            Self::DeliveryNotConfigured => "delivery_not_configured",
            Self::AdminNotConfigured => "admin_not_configured",
            Self::Delivery(_) => "delivery_failed",
            Self::Internal(_) => "internal",
        }
    }

    /// Client-safe ProblemDetail `detail` text.
    ///
    /// Internal and storage failures stay generic on the wire; their full
    /// cause is emitted in the structured server log with the same trace id.
    #[must_use]
    pub fn client_safe_detail(&self) -> String {
        match self {
            Self::Storage(_) | Self::Internal(_) => "An internal error occurred".to_owned(),
            other => other.to_string(),
        }
    }

    /// Client-safe `reason` extension: the actionable sentence a caller can
    /// branch on. `None` for internal failures to avoid leaking implementation
    /// details on the wire.
    #[must_use]
    pub fn client_safe_reason(&self) -> Option<String> {
        match self {
            Self::Storage(_) | Self::Internal(_) => None,
            other => Some(other.to_string()),
        }
    }

    /// Return the HTTP status code appropriate for this error.
    pub fn status_code(&self) -> u16 {
        match self {
            Self::NotFound(_) => 404,
            Self::Storage(_) => 500,
            Self::InvalidInput(_) => 400,
            Self::Provider(_) => 502,
            Self::Asset(_) => 502,
            Self::Conflict(_) => 409,
            Self::RateLimited(_) => 429,
            Self::PricingNotConfigured => 501,
            Self::Pricing(_) => 503,
            Self::DeliveryNotConfigured => 501,
            Self::Delivery(_) => 503,
            Self::AdminNotConfigured => 501,
            Self::Internal(_) => 500,
        }
    }

    /// Return the platform error code for API error envelopes.
    pub fn platform_code(&self) -> i32 {
        match self {
            Self::NotFound(_) => 40401,
            Self::Storage(_) => 50001,
            Self::InvalidInput(_) => 40001,
            Self::Provider(_) => 50201,
            Self::Asset(_) => 50202,
            Self::Conflict(_) => 40901,
            Self::RateLimited(_) => 42901,
            Self::PricingNotConfigured => 50101,
            Self::Pricing(_) => 50301,
            Self::DeliveryNotConfigured => 50102,
            Self::Delivery(_) => 50302,
            Self::AdminNotConfigured => 50103,
            Self::Internal(_) => 50001,
        }
    }
}

impl From<sqlx::Error> for GenerationsError {
    fn from(err: sqlx::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

impl From<serde_json::Error> for GenerationsError {
    fn from(err: serde_json::Error) -> Self {
        Self::Internal(err.to_string())
    }
}
