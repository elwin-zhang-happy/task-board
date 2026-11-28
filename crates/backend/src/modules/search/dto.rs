//! Search requests and responses.

use serde::{Deserialize, Serialize};

use crate::modules::issues::dto::Issue;

/// Query string accepted by `GET /api/search`.
#[derive(Debug, Default, Deserialize)]
pub struct SearchQuery {
    /// Keyword matched by the full-text index; required.
    pub q: Option<String>,
    /// Maximum number of hits; defaults to 20 and is capped at 100.
    pub limit: Option<u32>,
}

/// One search result: the issue plus the matched excerpt.
#[derive(Debug, Serialize)]
pub struct SearchHit {
    /// Full issue representation, identical to the list endpoint's shape.
    pub issue: Issue,
    /// Excerpt with `&lt;mark&gt;` around the matched terms.
    pub snippet: String,
}

/// Response body for `GET /api/search`.
#[derive(Debug, Serialize)]
pub struct SearchResponse {
    /// Ranked hits, best match first.
    pub items: Vec<SearchHit>,
}
