//! Request and response shapes for the Label API.

use serde::{Deserialize, Deserializer, Serialize};

/// Deserializer that distinguishes an absent field from an explicit `null`.
///
/// Mirrors the issue DTO: label fields are not nullable, so an explicit `null`
/// is rejected rather than treated as "leave unchanged".
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Body accepted by `POST /api/labels`.
///
/// Both fields are optional so a missing value reaches service validation and
/// becomes a `422` field error instead of a serde `400`.
#[derive(Debug, Default, Deserialize)]
pub struct CreateLabel {
    /// Label name; trimmed, required, at most 40 characters.
    #[serde(default)]
    pub name: Option<String>,
    /// Hex color in `#RRGGBB` form.
    #[serde(default)]
    pub color: Option<String>,
}

/// Body accepted by `PATCH /api/labels/{id}`.
///
/// Absent fields are left unchanged; an explicit `null` is rejected for both,
/// because a label must always keep a name and a color.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateLabel {
    /// New name; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub name: Option<Option<String>>,
    /// New color; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub color: Option<Option<String>>,
}

/// Full label representation returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Label {
    /// UUID of the label.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Display name, unique per tenant.
    pub name: String,
    /// Hex color in `#RRGGBB` form.
    pub color: String,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
}

/// Label list response.
#[derive(Debug, Serialize)]
pub struct LabelList {
    /// Labels for the tenant, ordered by name.
    pub items: Vec<Label>,
    /// Number of labels in `items`.
    pub total: i64,
}
