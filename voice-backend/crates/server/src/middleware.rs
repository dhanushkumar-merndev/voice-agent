//! Request middleware: authentication, permissions and HTTP metrics.

use std::time::Instant;

use axum::{
    extract::{MatchedPath, Request, State},
    http::Method,
    middleware::Next,
    response::Response,
};
use common::{metric_names, AppError, ErrorCode};

use crate::{
    error::ApiError,
    services::{auth, ratelimit::Client},
    state::AppState,
};

/// Header carrying an API key (root or organisation key).
pub const API_KEY_HEADER: &str = "x-api-key";

/// Authenticates `/v1` requests and checks the route's permission.
///
/// Accepts `X-API-Key: <key>` or `Authorization: Bearer <token or key>`.
/// The resolved [`Principal`] is stored in the request extensions, where
/// handlers take it as an extractor. Suspended organisations can still
/// read their data but cannot change anything.
pub async fn authenticate(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let headers = req.headers();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let credential = header(API_KEY_HEADER)
        .or_else(|| {
            header("authorization").and_then(|v| {
                v.strip_prefix("Bearer ")
                    .or_else(|| v.strip_prefix("bearer "))
            })
        })
        .unwrap_or_default()
        .trim()
        .to_owned();
    let org = header(auth::ORG_HEADER).map(str::to_owned);
    let client = Client::of(req.headers(), req.extensions());
    let principal = auth::resolve(&state, &credential, org.as_deref(), client.ip).await?;
    // One sign-in or key cannot take the server from everyone else.
    match &principal.actor {
        auth::Actor::Root => state.limits.request("root")?,
        auth::Actor::User { session, .. } => state.limits.request(&session.to_string())?,
        auth::Actor::ApiKey { id, .. } => state.limits.request(&id.to_string())?,
    }

    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| req.uri().path().to_owned(), |p| p.as_str().to_owned());
    principal.require(auth::required_perm(req.method(), &route))?;
    if req.method() != Method::GET && !principal.is_platform() && route != "/v1/auth/logout" {
        let org = auth::org_info(&state, principal.tenant).await?;
        if org.status != "active" {
            return Err(ApiError(AppError::new(
                ErrorCode::Forbidden,
                "this organisation is suspended; contact the platform admin",
            )));
        }
    }
    req.extensions_mut().insert(principal);
    Ok(next.run(req).await)
}

/// Records request count and latency per matched route.
pub async fn track_http(req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().as_str().to_owned();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |p| p.as_str().to_owned());

    let response = next.run(req).await;

    let code = response.status().as_u16();
    let elapsed = start.elapsed();
    crate::services::sysmon::HTTP_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::services::sysmon::HTTP_MICROS.fetch_add(
        u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
        std::sync::atomic::Ordering::Relaxed,
    );
    if code >= 500 {
        crate::services::sysmon::HTTP_5XX.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let status = code.to_string();
    metrics::counter!(
        metric_names::HTTP_REQUESTS_TOTAL,
        "method" => method.clone(),
        "route" => route.clone(),
        "status" => status
    )
    .increment(1);
    metrics::histogram!(
        metric_names::HTTP_REQUEST_DURATION_MS,
        "method" => method,
        "route" => route
    )
    .record(elapsed.as_secs_f64() * 1000.0);
    response
}
