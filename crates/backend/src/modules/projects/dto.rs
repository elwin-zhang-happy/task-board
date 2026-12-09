//! Request and response shapes for the Project API.

use serde::{Deserialize, Deserializer, Serialize};

/// Deserializer that distinguishes an absent field from an explicit `null`.
///
/// Mirrors the issue and label DTOs: project fields are not nullable, so an
/// explicit `null` is rejected instead of treated as "leave unchanged".
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Body accepted by `POST /api/projects`.
///
/// Both fields are optional so a missing value reaches service validation and
/// becomes a `422` field error instead of a serde `400`. `color` defaults to
/// the next palette color.
#[derive(Debug, Default, Deserialize)]
pub struct CreateProject {
    /// Project name; trimmed, required, at most 60 characters.
    #[serde(default)]
    pub name: Option<String>,
    /// Hex color in `#RRGGBB` form; defaults to a palette color.
    #[serde(default)]
    pub color: Option<String>,
}

/// Body accepted by `PATCH /api/projects/{id}`.
///
/// Absent fields are left unchanged; an explicit `null` is rejected for both,
/// because a project must always keep a name and a color.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateProject {
    /// New name; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub name: Option<Option<String>>,
    /// New color; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub color: Option<Option<String>>,
}

/// Full project representation returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Project {
    /// UUID of the project.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Display name, unique per tenant.
    pub name: String,
    /// Hex color in `#RRGGBB` form.
    pub color: String,
    /// Whether new cards without an explicit project land here.
    pub is_default: bool,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
}

/// Project list response.
#[derive(Debug, Serialize)]
pub struct ProjectList {
    /// Projects for the tenant, default first.
    pub items: Vec<Project>,
    /// Number of projects in `items`.
    pub total: i64,
}
