//! Bearer-key authentication middleware.

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::header,
    middleware::Next,
    response::Response,
};
use lighthouse_task_board_sync_core::protocol::{PROTOCOL_HEADER, PROTOCOL_VERSION};

use crate::{
    config::Config,
    error::ApiError,
    state::AppState,
    store::{
        devices::{self, Device},
        now_rfc3339,
    },
};

/// The authenticated device attached to a request's extensions.
#[derive(Clone, Debug)]
pub struct AuthenticatedDevice(pub Device);

/// Requires a valid, unrevoked `Authorization: Bearer lstb_...` key.
///
/// Failed attempts are counted per client IP. A missing header, a malformed
/// key, an unknown device, and a hash mismatch all return the same 401 body,
/// so the response does not reveal whether a device exists.
pub async fn require_auth(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let ip = client_ip(&state.config, &request);
    if let Some(ip) = ip
        && state.auth_failures.is_limited(ip).await
    {
        return Err(ApiError::RateLimited);
    }

    let Some(token) = bearer_token(&request) else {
        record_failure(&state, ip).await;
        return Err(ApiError::Unauthorized);
    };

    let Some(device_id) = devices::parse_key(token) else {
        record_failure(&state, ip).await;
        return Err(ApiError::Unauthorized);
    };

    let mut connection = state.pool.acquire().await.map_err(ApiError::Database)?;
    let device = devices::find(&mut connection, device_id)
        .await
        .map_err(ApiError::Database)?;
    let verified = devices::verify_key(device.as_ref(), token);
    drop(connection);

    let Some(device) = device.filter(|_| verified) else {
        record_failure(&state, ip).await;
        return Err(ApiError::Unauthorized);
    };

    if device.is_revoked() {
        record_failure(&state, ip).await;
        return Err(ApiError::DeviceRevoked);
    }

    if !protocol_matches(&request) {
        return Err(ApiError::ProtocolMismatch);
    }

    request
        .extensions_mut()
        .insert(AuthenticatedDevice(device.clone()));

    let pool = state.pool.clone();
    let seen_at = now_rfc3339();
    tokio::spawn(async move {
        let result = match pool.acquire().await {
            Ok(mut connection) => {
                devices::update_last_seen(&mut connection, device.id, &seen_at).await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            tracing::warn!(%error, device_id = %device.id, "failed to update last_seen_at");
        }
    });

    Ok(next.run(request).await)
}

async fn record_failure(state: &AppState, ip: Option<IpAddr>) {
    if let Some(ip) = ip {
        state.auth_failures.record_failure(ip).await;
    }
}

fn bearer_token(request: &Request) -> Option<&str> {
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = authorization.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

fn protocol_matches(request: &Request) -> bool {
    match request.headers().get(PROTOCOL_HEADER) {
        // The header is optional for simple probes; a present value must match.
        None => true,
        Some(value) => {
            value
                .to_str()
                .ok()
                .and_then(|value| value.trim().parse().ok())
                == Some(PROTOCOL_VERSION)
        }
    }
}

fn client_ip(config: &Config, request: &Request) -> Option<IpAddr> {
    if config.trust_proxy
        && let Some(value) = request
            .headers()
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
        && let Some(first) = value.rsplit(',').next()
        && let Ok(ip) = first.trim().parse()
    {
        return Some(ip);
    }

    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::{body::Body, extract::Request};

    use super::*;

    fn request_with_peer(forwarded_for: Option<&str>) -> Request {
        let mut builder = Request::builder();
        if let Some(value) = forwarded_for {
            builder = builder.header("x-forwarded-for", value);
        }
        let mut request = builder.body(Body::empty()).expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234))));
        request
    }

    #[test]
    fn forwarded_for_is_ignored_without_trust_proxy() {
        let config = Config::new("data").unwrap();
        let request = request_with_peer(Some("203.0.113.5, 10.0.0.1"));
        assert_eq!(
            client_ip(&config, &request),
            Some(IpAddr::from([127, 0, 0, 1]))
        );
    }

    #[test]
    fn forwarded_for_is_used_with_trust_proxy() {
        let mut config = Config::new("data").unwrap();
        config.trust_proxy = true;

        // Proxies append the peer; the rightmost hop is the one we trust. The
        // leftmost value is client-controlled and must not be used.
        let forwarded = request_with_peer(Some("198.51.100.7, 203.0.113.5"));
        assert_eq!(
            client_ip(&config, &forwarded),
            Some(IpAddr::from([203, 0, 113, 5]))
        );

        let invalid = request_with_peer(Some("not-an-ip"));
        assert_eq!(
            client_ip(&config, &invalid),
            Some(IpAddr::from([127, 0, 0, 1]))
        );
    }
}
