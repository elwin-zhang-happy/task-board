//! HTTP routes for full-text search.

use axum::{
    Json, Router,
    extract::{Extension, State},
    routing::get,
};

use crate::{
    AppState,
    modules::search::{
        dto::{SearchQuery, SearchResponse},
        service,
    },
    platform::{error::AppError, extract::ApiQuery, tenant::TenantId},
};

/// Returns the search routes.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/search", get(search))
}

async fn search(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiQuery(query): ApiQuery<SearchQuery>,
) -> Result<Json<SearchResponse>, AppError> {
    Ok(Json(service::search(&state, tenant, query).await?))
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        http::{Method, StatusCode},
    };
    use serde_json::{Value, json};
    use sqlx::{query::query, query_scalar::query_scalar};
    use uuid::Uuid;

    use crate::{
        AppState,
        platform::tenant::{LOCAL_TENANT_ID, TenantId},
        test_support::{request, send, state},
    };

    const TENANT2: TenantId = TenantId(Uuid::from_u128(2));

    /// Percent-encodes a query value without pulling in another dependency.
    fn encode(value: &str) -> String {
        value
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (byte as char).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect()
    }

    async fn add_tenant(state: &AppState, tenant: TenantId) {
        query(
            "INSERT OR IGNORE INTO tenant (id, name, created_at) \
             VALUES (?, 'Other', '2026-11-27T00:00:00Z')",
        )
        .bind(tenant.to_string())
        .execute(&state.pool)
        .await
        .expect("tenant should be inserted");
    }

    async fn create_issue(
        app: &Router,
        tenant: TenantId,
        title: &str,
        description: &str,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                "/api/issues",
                tenant,
                Some(json!({ "title": title, "description": description })),
            ),
        )
        .await
    }

    async fn search(app: &Router, tenant: TenantId, query: &str) -> (StatusCode, Value) {
        let uri = format!("/api/search?{query}");
        send(app.clone(), request(Method::GET, &uri, tenant, None)).await
    }

    async fn search_q(app: &Router, tenant: TenantId, q: &str) -> (StatusCode, Value) {
        search(app, tenant, &format!("q={}", encode(q))).await
    }

    fn titles(payload: &Value) -> Vec<&str> {
        payload["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .map(|item| {
                item["issue"]["title"]
                    .as_str()
                    .expect("title should be a string")
            })
            .collect()
    }

    #[tokio::test]
    async fn search_matches_title_and_description_and_highlights_the_term() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create_issue(
            &app,
            LOCAL_TENANT_ID,
            "login fails",
            "the login page loops forever",
        )
        .await;
        create_issue(&app, LOCAL_TENANT_ID, "checkout", "payment timeout").await;

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "login").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(titles(&payload), ["login fails"]);
        let snippet = payload["items"][0]["snippet"]
            .as_str()
            .expect("snippet should be a string");
        assert!(snippet.contains("<mark>login</mark>"), "{snippet}");

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "timeout").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(titles(&payload), ["checkout"]);

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "log").await;
        assert_eq!(status, StatusCode::OK);
        assert!(titles(&payload).is_empty());
    }

    #[tokio::test]
    async fn search_matches_a_chinese_token() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create_issue(&app, LOCAL_TENANT_ID, "登录失败", "刷新后仍然失败").await;

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "登录失败").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(titles(&payload), ["登录失败"]);
    }

    #[tokio::test]
    async fn search_excludes_archived_issues() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create_issue(&app, LOCAL_TENANT_ID, "billing", "").await;
        let id = created["id"].as_str().expect("id should be a string");

        let (status, _) = send(
            app.clone(),
            request(
                Method::DELETE,
                &format!("/api/issues/{id}"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "billing").await;
        assert_eq!(status, StatusCode::OK);
        assert!(titles(&payload).is_empty());
    }

    #[tokio::test]
    async fn search_never_returns_another_tenants_issue() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        create_issue(&app, TENANT2, "billing incident", "").await;

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "billing").await;
        assert_eq!(status, StatusCode::OK);
        assert!(titles(&payload).is_empty());

        let (status, payload) = search_q(&app, TENANT2, "billing").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(titles(&payload), ["billing incident"]);
    }

    #[tokio::test]
    async fn search_validates_the_query_and_caps_the_limit() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, payload) = search(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["q"], "required");

        let (status, payload) = search(&app, LOCAL_TENANT_ID, "q=%20%20").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["q"], "required");

        let long = "a".repeat(201);
        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, &long).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["q"], "too_long");

        for title in ["alpha one", "alpha two", "alpha three"] {
            create_issue(&app, LOCAL_TENANT_ID, title, "").await;
        }

        let (status, payload) = search(&app, LOCAL_TENANT_ID, "q=alpha&limit=2").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["items"].as_array().unwrap().len(), 2);

        // Zero is clamped up to one instead of returning an empty page.
        let (status, payload) = search(&app, LOCAL_TENANT_ID, "q=alpha&limit=0").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["items"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn search_treats_fts_syntax_characters_as_text() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        create_issue(&app, LOCAL_TENANT_ID, "alpha beta", "").await;

        for q in [
            "\"",
            "*",
            "(",
            ")",
            "-",
            "OR",
            "NOT",
            "alpha OR beta",
            "NEAR(",
            "col:alpha",
        ] {
            let (status, _) = search_q(&app, LOCAL_TENANT_ID, q).await;
            assert_eq!(status, StatusCode::OK, "query {q:?} should not be syntax");
        }
    }

    #[tokio::test]
    async fn fts_triggers_track_insert_update_and_delete() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let (_, created) = create_issue(&app, LOCAL_TENANT_ID, "billing", "old words").await;
        let id = created["id"]
            .as_str()
            .expect("id should be a string")
            .to_owned();

        let (_, payload) = search_q(&app, LOCAL_TENANT_ID, "billing").await;
        assert_eq!(titles(&payload), ["billing"]);

        let (status, _) = send(
            app.clone(),
            request(
                Method::PATCH,
                &format!("/api/issues/{id}"),
                LOCAL_TENANT_ID,
                Some(json!({ "title": "invoices", "description": "new words" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (_, payload) = search_q(&app, LOCAL_TENANT_ID, "billing").await;
        assert!(titles(&payload).is_empty());
        let (_, payload) = search_q(&app, LOCAL_TENANT_ID, "invoices").await;
        assert_eq!(titles(&payload), ["invoices"]);

        query_scalar::<_, i64>("DELETE FROM issue WHERE tenant_id = ? AND id = ? RETURNING 1")
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(&id)
            .fetch_one(&state.pool)
            .await
            .expect("issue should be deleted");

        let remaining =
            query_scalar::<_, i64>("SELECT COUNT(*) FROM issue_fts WHERE issue_fts MATCH ?")
                .bind("\"invoices\"")
                .fetch_one(&state.pool)
                .await
                .expect("index should be readable");
        assert_eq!(remaining, 0);
    }

    #[tokio::test]
    async fn rebuild_backfills_rows_that_predate_the_index() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        create_issue(&app, LOCAL_TENANT_ID, "legacy billing", "").await;

        // Simulate rows that existed before migration 0003 created the index.
        query("INSERT INTO issue_fts(issue_fts) VALUES('delete-all')")
            .execute(&state.pool)
            .await
            .expect("index should be cleared");
        let (_, payload) = search_q(&app, LOCAL_TENANT_ID, "billing").await;
        assert!(titles(&payload).is_empty());

        // The migration's backfill statement rebuilds from the content table.
        query("INSERT INTO issue_fts(issue_fts) VALUES('rebuild')")
            .execute(&state.pool)
            .await
            .expect("index should rebuild");
        let (_, payload) = search_q(&app, LOCAL_TENANT_ID, "billing").await;
        assert_eq!(titles(&payload), ["legacy billing"]);
    }

    #[tokio::test]
    async fn snippet_escapes_markup_in_the_issue_text() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create_issue(
            &app,
            LOCAL_TENANT_ID,
            "<b>login</b> banner",
            "<script>alert(1)</script>",
        )
        .await;

        let (status, payload) = search_q(&app, LOCAL_TENANT_ID, "login").await;
        assert_eq!(status, StatusCode::OK);
        let snippet = payload["items"][0]["snippet"]
            .as_str()
            .expect("snippet should be a string");
        assert!(snippet.contains("<mark>login</mark>"), "{snippet}");
        assert!(!snippet.contains("<b>"), "{snippet}");
        assert!(snippet.contains("&lt;b&gt;"), "{snippet}");
    }
}
