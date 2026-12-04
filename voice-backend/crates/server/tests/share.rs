//! Recording links for shared lead PDFs: made only for calls with a
//! recording, refused when the organisation turned links off, and checked
//! again on every download (bad signature, setting shortened or off).
//! Requires Docker (or TEST_DATABASE_URL). No provider calls.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::http::StatusCode;
use serde_json::{json, Value};
use support::{call, start, ROOT};
use uuid::Uuid;

#[tokio::test]
async fn recording_links_expire_and_follow_the_setting() {
    let h = start().await;
    let app = &h.app;
    let (with, without) = (Uuid::now_v7(), Uuid::now_v7());
    for (id, key) in [(with, Some("tenants/x/rec.mp3")), (without, None)] {
        sqlx::query(
            "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, status, answered_at, ended_at, \
               duration_secs, recording_key) \
             VALUES ($1, $2, '+919876543210', 'Priya', 'p', 'completed', now(), now(), 95, $3)",
        )
        .bind(id)
        .bind(common::ids::DEFAULT_TENANT.0)
        .bind(key)
        .execute(&h.pool)
        .await
        .unwrap();
    }

    // Default: links last a day.
    let (st, s) = call(app, "GET", "/v1/settings/sharing", Some(ROOT), &[], None).await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["recording_link_hours"], 24);

    let (st, _) = call(
        app,
        "POST",
        &format!("/v1/calls/{without}/recording-link"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "no recording, no link");
    let (st, link) = call(
        app,
        "POST",
        &format!("/v1/calls/{with}/recording-link"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{link}");
    assert_eq!(link["hours"], 24);
    let url = link["url"].as_str().unwrap();
    assert!(
        url.starts_with("http://localhost:8080/share/recordings/"),
        "{url}"
    );
    let path = url.trim_start_matches("http://localhost:8080");

    // The link gets past every check (the test storage is offline, so the
    // last step answers 503, not 410 or 404).
    let (st, _) = call(app, "GET", path, None, &[], None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // A changed token is refused.
    let mut bad = path.to_owned();
    let last = bad.pop().unwrap();
    bad.push(if last == 'A' { 'B' } else { 'A' });
    let (st, _) = call(app, "GET", &bad, None, &[], None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Shortening the lifetime does not end a link still inside it...
    let put = |hours: i64| json!({ "recording_link_hours": hours });
    let (st, _) = call(
        app,
        "PUT",
        "/v1/settings/sharing",
        Some(ROOT),
        &[],
        Some(put(6)),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(app, "GET", path, None, &[], None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    // ...but turning links off ends every one at once, and no new ones are made.
    call(
        app,
        "PUT",
        "/v1/settings/sharing",
        Some(ROOT),
        &[],
        Some(put(0)),
    )
    .await;
    let (st, _) = call(app, "GET", path, None, &[], None).await;
    assert_eq!(st, StatusCode::GONE);
    let (st, body) = call(
        app,
        "POST",
        &format!("/v1/calls/{with}/recording-link"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");

    // A link made a day ago (signed the same way) has expired.
    call(
        app,
        "PUT",
        "/v1/settings/sharing",
        Some(ROOT),
        &[],
        Some(put(24)),
    )
    .await;
    let old = server::services::share::Link {
        call: common::ids::CallId(with),
        issued: chrono::Utc::now().timestamp() - 25 * 3600,
        expires: chrono::Utc::now().timestamp() - 3600,
    };
    let token = server::services::share::token(ROOT, &old);
    let (st, _) = call(
        app,
        "GET",
        &format!("/share/recordings/{token}"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::GONE);

    // Out-of-range settings are refused.
    let (st, _): (StatusCode, Value) = call(
        app,
        "PUT",
        "/v1/settings/sharing",
        Some(ROOT),
        &[],
        Some(put(721)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
