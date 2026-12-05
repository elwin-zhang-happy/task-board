//! Field-level validation errors shared by every write module.
//!
//! The 422 body shape (`{"fields": {"<field>": "<code>"}}`) is a contract with
//! the client, so it lives here rather than in each module.

use std::collections::BTreeMap;

use crate::platform::error::AppError;

/// Accumulates field-level validation errors into a single 422 response.
#[derive(Default)]
pub struct FieldErrors(BTreeMap<String, String>);

impl FieldErrors {
    /// Records the first error code reported for a field.
    pub fn add(&mut self, field: &str, code: &str) {
        self.0
            .entry(field.to_owned())
            .or_insert_with(|| code.to_owned());
    }

    /// Returns `Ok(())` when nothing was recorded, or the accumulated 422.
    pub fn finish(self) -> Result<(), AppError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(AppError::Validation { fields: self.0 })
        }
    }
}

/// Reports a validation failure for a single field.
pub fn field_error(field: &str, code: &str) -> AppError {
    let mut fields = BTreeMap::new();
    fields.insert(field.to_owned(), code.to_owned());
    AppError::Validation { fields }
}

/// Signals a bug: a field passed validation but was missing afterwards.
pub fn missing_field(field: &str) -> AppError {
    AppError::Unexpected(anyhow::anyhow!(
        "validated field `{field}` was unexpectedly missing"
    ))
}
