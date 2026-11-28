//! Validation and hydration for full-text search.

use std::collections::BTreeMap;

use crate::{
    AppState,
    modules::{
        issues::service::hydrate_issues,
        search::{
            dto::{SearchHit, SearchQuery, SearchResponse},
            repo,
        },
    },
    platform::{error::AppError, tenant::TenantId},
};

const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 100;
const MAX_QUERY_CHARS: usize = 200;

/// Private-use characters the SQL layer wraps matches in.
///
/// The excerpt is HTML-escaped before these become `<mark>` tags, so a title
/// or description that contains markup cannot inject any.
const SNIPPET_START: char = '\u{e000}';
const SNIPPET_END: char = '\u{e001}';

fn field_error(field: &str, code: &str) -> AppError {
    let mut fields = BTreeMap::new();
    fields.insert(field.to_owned(), code.to_owned());
    AppError::Validation { fields }
}

/// Searches the tenant's issues, returning ranked hits with excerpts.
pub async fn search(
    state: &AppState,
    tenant: TenantId,
    query: SearchQuery,
) -> Result<SearchResponse, AppError> {
    let raw = query.q.as_deref().map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return Err(field_error("q", "required"));
    }
    if raw.chars().count() > MAX_QUERY_CHARS {
        return Err(field_error("q", "too_long"));
    }

    let limit = i64::from(query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT));
    let expression = match_expression(raw);
    let hits = repo::search(&state.pool, tenant, &expression, limit).await?;
    if hits.is_empty() {
        return Ok(SearchResponse { items: Vec::new() });
    }

    let (rows, snippets): (Vec<_>, Vec<_>) =
        hits.into_iter().map(|hit| (hit.row, hit.snippet)).unzip();
    let mut conn = state.pool.acquire().await?;
    let issues = hydrate_issues(&mut conn, tenant, rows).await?;

    Ok(SearchResponse {
        items: issues
            .into_iter()
            .zip(snippets)
            .map(|(issue, snippet)| SearchHit {
                issue,
                snippet: render_snippet(&snippet),
            })
            .collect(),
    })
}

/// Turns user input into an FTS5 expression that cannot be read as syntax.
///
/// Every whitespace-separated term becomes a quoted phrase, so characters such
/// as `"`, `*`, `(`, `-`, or `OR` are matched as text instead of changing the
/// query. Terms combine with FTS5's implicit AND.
fn match_expression(raw: &str) -> String {
    raw.split_whitespace()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Escapes HTML and converts the private markers into highlight tags.
fn render_snippet(raw: &str) -> String {
    let escaped = raw
        .chars()
        .fold(String::with_capacity(raw.len()), |mut out, ch| {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&#39;"),
                _ => out.push(ch),
            }
            out
        });

    escaped
        .replace(SNIPPET_START, "<mark>")
        .replace(SNIPPET_END, "</mark>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_expression_quotes_terms_and_escapes_quotes() {
        assert_eq!(match_expression("登录 失败"), "\"登录\" \"失败\"");
        assert_eq!(match_expression("a\"b OR c*"), "\"a\"\"b\" \"OR\" \"c*\"");
    }

    #[test]
    fn render_snippet_escapes_text_but_keeps_highlights() {
        let raw = format!("<b>{SNIPPET_START}login{SNIPPET_END}</b>");
        assert_eq!(
            render_snippet(&raw),
            "&lt;b&gt;<mark>login</mark>&lt;/b&gt;"
        );
    }
}
