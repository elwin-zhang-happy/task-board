//! HTTP routes for system metadata.

use axum::Router;

use crate::AppState;

/// Returns the metadata routes.
///
/// The `/api/meta` handler is implemented with the Issue API in M0-04; this
/// module is introduced here so all protected business routes share the
/// tenant layer established by M0-02.
pub fn routes() -> Router<AppState> {
    Router::new()
}
