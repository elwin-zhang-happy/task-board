//! The one place the backend reads the wall clock for persisted timestamps.

use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::platform::error::AppError;

/// Formats the current UTC time as an RFC 3339 string.
pub fn now_rfc3339() -> Result<String, AppError> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}
