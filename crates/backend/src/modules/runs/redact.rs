//! Redaction for run logs and events.
//!
//! Run output can contain API keys, authorization headers, or other secrets
//! echoed by the CLI. Everything written to disk or handed to an event sink
//! goes through these helpers first.

use serde_json::Value;

/// Keys whose values are always replaced.
const SENSITIVE_KEY_MARKERS: [&str; 10] = [
    "authorization",
    "api_key",
    "apikey",
    "api-key",
    "access_token",
    "auth_token",
    "refresh_token",
    "secret",
    "password",
    "private_key",
];

/// Text markers that make a whole log line sensitive.
const SENSITIVE_LINE_MARKERS: [&str; 9] = [
    "authorization",
    "api_key",
    "apikey",
    "api-key",
    "access_token",
    "auth_token",
    "secret",
    "password",
    "private_key",
];

/// Returns whether an object key holds a credential.
pub(crate) fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.ends_with("_token")
        || lower.ends_with("_key")
        || SENSITIVE_KEY_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
}

/// Redacts credentials in a JSON value in place.
pub(crate) fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if is_sensitive_key(key) {
                    *item = Value::String("[redacted]".to_owned());
                } else {
                    redact_value(item);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item);
            }
        }
        Value::String(text) => *text = redact_secret_patterns(text),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Redacts one line of raw stderr or stdout.
pub(crate) fn redact_text_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if SENSITIVE_LINE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return "[redacted line]".to_owned();
    }

    redact_secret_patterns(line)
}

/// Replaces bearer tokens and `sk-…` style keys inside free-form text.
pub(crate) fn redact_secret_patterns(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut index = 0;

    while index < text.len() {
        let rest = &text[index..];
        let prefix = if starts_with_ignore_case(rest, "bearer ") {
            Some(7)
        } else if starts_with_ignore_case(rest, "sk-") {
            Some(3)
        } else {
            None
        };

        if let Some(prefix_len) = prefix {
            let token_start = index + prefix_len;
            let token_len = rest[prefix_len..]
                .chars()
                .take_while(|character| {
                    character.is_ascii_alphanumeric() || *character == '-' || *character == '_'
                })
                .map(char::len_utf8)
                .sum::<usize>();
            // Short matches are ordinary words (`sk-1`), not credentials.
            if token_len >= 8 {
                output.push_str("[redacted]");
                index = token_start + token_len;
                continue;
            }
        }

        let character = rest
            .chars()
            .next()
            .expect("index always points at a character boundary");
        output.push(character);
        index += character.len_utf8();
    }

    output
}

fn starts_with_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack.len() >= needle.len()
        && haystack.as_bytes()[..needle.len()].eq_ignore_ascii_case(needle.as_bytes())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn redacts_sensitive_object_keys() {
        let mut value = json!({
            "type": "assistant",
            "authorization": "Bearer abc",
            "usage": { "input_tokens": 12, "api_key": "sk-ant-1234567890" },
            "nested": [{ "secret": "hunter2" }],
        });

        redact_value(&mut value);

        assert_eq!(value["authorization"], json!("[redacted]"));
        assert_eq!(value["usage"]["api_key"], json!("[redacted]"));
        assert_eq!(value["usage"]["input_tokens"], json!(12));
        assert_eq!(value["nested"][0]["secret"], json!("[redacted]"));
    }

    #[test]
    fn redacts_secret_patterns_in_free_text() {
        let text = "using sk-ant-abcdef123456 and Bearer abcdefgh12345 now";

        let redacted = redact_secret_patterns(text);

        assert!(!redacted.contains("abcdef123456"));
        assert!(!redacted.contains("abcdefgh12345"));
        assert!(redacted.contains("[redacted]"));
    }

    #[test]
    fn redacts_whole_lines_that_name_credentials() {
        assert_eq!(
            redact_text_line("ANTHROPIC_API_KEY=sk-ant-abcdef123456"),
            "[redacted line]"
        );
        assert_eq!(
            redact_text_line("Authorization: Bearer abcdefgh123456"),
            "[redacted line]"
        );
        assert_eq!(
            redact_text_line("compiled 12 files in 3.2s"),
            "compiled 12 files in 3.2s"
        );
    }

    #[test]
    fn leaves_ordinary_dashed_words_alone() {
        assert_eq!(redact_secret_patterns("sk-1"), "sk-1");
        assert_eq!(
            redact_secret_patterns("lighthouse-task-board"),
            "lighthouse-task-board"
        );
    }
}
