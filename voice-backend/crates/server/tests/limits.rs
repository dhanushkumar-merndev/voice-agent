//! Production limits and the fixes of the November audit: sign-in and wrong
//! keys per address, requests per credential, password tries, inbound calls
//! per caller, the platform's call cap, the metrics page, team membership,
//! review spend, the live-call count and staff-leg phone costs.
//! Fake providers only: nothing reaches Plivo or Sarvam.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use std::sync::Arc;

use axum::{
    body::{to_bytes, Body},
    http::{HeaderMap, Request, StatusCode},
    Router,
};
use common::ids::{CallId, TenantId, DEFAULT_TENANT};
use serde_json::{json, Value};
use server::services::{
    postcall,
    registry::{CallPlan, CallSlot, LegPlan},
};
use support::{call, login, start, start_with, ROOT};
use telephony::signature;
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "plivo-test-token";
const NUMBER: &str = "+918012345678";

/// One request, returning the response headers too.
async fn raw(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn retry_after(headers: &HeaderMap) -> Option<u64> {
    headers.get("retry-after")?.to_str().ok()?.parse().ok()
}

/// A call that is live in the registry (no phone, no provider).
fn live_call(h: &support::Harness, tenant: TenantId) -> CallId {
    let id = CallId::new();
    let (leg, _rx) = LegPlan::new(CallId::new(), false);
    h.state.calls.insert(Arc::new(CallSlot::new(
        id,
        tenant,
        CallPlan::Leg(leg),
        60,
        false,
    )));
    id
}

/// A finished call row; `handled_by` is `ai` or `staff`.
async fn finished_call(pool: &sqlx::PgPool, tenant: TenantId, handled_by: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, language, max_duration_secs, \
           status, started_at, answered_at, ended_at, duration_secs, direction, handled_by) \
         VALUES ($1, $2, '+919000000009', '', '', 'auto', 600, 'completed', now(), now(), now(), 60, 'outbound', $3)",
    )
    .bind(id)
    .bind(tenant.0)
    .bind(handled_by)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn addresses_keys_and_passwords_are_limited() {
    let h = start().await;
    let app = &h.app;

    // --- Sign-in: ten tries a minute from one address, whatever the username.
    let from_a = [("x-forwarded-for", "198.51.100.1")];
    for i in 0..10 {
        let (status, _, body) = raw(
            app,
            "POST",
            "/v1/auth/login",
            &from_a,
            Some(json!({ "username": format!("nobody{i}"), "password": "wrong-pass-1" })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "try {i}: {body}");
    }
    let (status, headers, body) = raw(
        app,
        "POST",
        "/v1/auth/login",
        &from_a,
        Some(json!({ "username": "owner", "password": "owner-pass-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert!(
        retry_after(&headers).is_some_and(|s| (1..=60).contains(&s)),
        "{headers:?}"
    );
    // Another address is not held up.
    let from_b = [("x-forwarded-for", "198.51.100.2")];
    let (status, _, body) = raw(
        app,
        "POST",
        "/v1/auth/login",
        &from_b,
        Some(json!({ "username": "owner", "password": "owner-pass-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let owner = body["token"].as_str().unwrap().to_owned();

    // --- Wrong keys: an address that keeps sending them is refused before
    // the database is asked; a person already signed in on it carries on.
    let from_c = [("x-forwarded-for", "198.51.100.3")];
    let (status, body) = call(app, "GET", "/v1/ping", Some(&owner), &from_c, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for i in 0..61 {
        let key = format!("vk_made-up-{i}");
        let (status, body) = call(app, "GET", "/v1/ping", Some(&key), &from_c, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "wrong key {i}: {body}");
    }
    let (status, headers, body) = raw(
        app,
        "GET",
        "/v1/ping",
        &[
            ("x-forwarded-for", "198.51.100.3"),
            ("authorization", "Bearer vk_made-up-again"),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(retry_after(&headers), Some(60));
    let (status, body) = call(app, "GET", "/v1/ping", Some(&owner), &from_c, None).await;
    assert_eq!(status, StatusCode::OK, "signed-in person refused: {body}");
    // Other addresses still get the plain answer.
    let (status, _) = call(app, "GET", "/v1/ping", Some("vk_made-up"), &from_b, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // --- The metrics page answers this machine only.
    let (status, _, _) = raw(app, "GET", "/metrics", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    for header in ["x-forwarded-for", "cf-connecting-ip"] {
        let (status, _, _) = raw(app, "GET", "/metrics", &[(header, "203.0.113.5")], None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "through a proxy ({header})");
    }

    // --- An open session is not a way to guess the password.
    for i in 0..5 {
        let (status, body) = call(
            app,
            "PUT",
            "/v1/me/password",
            Some(&owner),
            &[],
            Some(json!({ "current_password": format!("guess-{i}-000"), "new_password": "new-pass-123" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "guess {i}: {body}");
    }
    let (status, body) = call(
        app,
        "PUT",
        "/v1/me/password",
        Some(&owner),
        &[],
        Some(json!({ "current_password": "owner-pass-1", "new_password": "new-pass-123" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the right password after five guesses must wait too: {body}"
    );
    // The password did not change.
    let (status, _, _) = raw(
        app,
        "POST",
        "/v1/auth/login",
        &from_b,
        Some(json!({ "username": "owner", "password": "owner-pass-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn one_key_and_the_whole_platform_are_capped() {
    // Six requests a minute per credential (two at once); one call at once.
    let h = start_with(&[("API_RATE_LIMIT_PER_MIN", "6"), ("MAX_ACTIVE_CALLS", "1")]).await;
    let app = &h.app;
    let (_, body) = login(app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();

    for i in 0..2 {
        let (status, body) = call(app, "GET", "/v1/ping", Some(ROOT), &[], None).await;
        assert_eq!(status, StatusCode::OK, "request {i}: {body}");
    }
    let (status, headers, body) = raw(
        app,
        "GET",
        "/v1/ping",
        &[("authorization", &format!("Bearer {ROOT}"))],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert!(
        retry_after(&headers).is_some_and(|s| (1..=60).contains(&s)),
        "{headers:?}"
    );
    // Someone else's sign-in has its own allowance.
    let (status, body) = call(app, "GET", "/v1/ping", Some(&owner), &[], None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The platform is full with one live call: the next waits.
    let live = live_call(&h, DEFAULT_TENANT);
    let new_call =
        json!({ "to": "+919876543210", "lead_name": "Ravi", "system_prompt": "Be brief." });
    let (status, headers, body) = raw(
        app,
        "POST",
        "/v1/calls",
        &[("authorization", &format!("Bearer {owner}"))],
        Some(new_call.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("as many calls as it can"),
        "{body}"
    );
    assert_eq!(retry_after(&headers), Some(60));
    let rows: (i64,) = sqlx::query_as("SELECT count(*) FROM calls")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(rows.0, 0, "a refused call leaves no row");
    h.state.calls.remove(live);
    assert_eq!(h.state.calls.count_calls(), 0);
}

#[tokio::test]
async fn money_people_and_counts_stay_right() {
    let h = start().await;
    let app = &h.app;
    let (_, body) = login(app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();
    let (_, me) = call(app, "GET", "/v1/me", Some(&owner), &[], None).await;
    let owner_id = me["user"]["id"].as_str().unwrap().to_owned();

    let (status, body) = call(
        app,
        "POST",
        "/v1/admin/orgs",
        Some(&owner),
        &[],
        Some(json!({
            "name": "acme", "slug": "acme",
            "admin": { "username": "acme-admin", "display_name": "Acme", "password": "org-pass-123" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let acme_id = body["id"].as_str().unwrap().to_owned();
    let acme = login(app, "acme-admin", "org-pass-123").await.1["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let in_acme = [("x-org-id", acme_id.as_str())];

    // --- Only the platform admin can put the platform admin in a team.
    let team = |members: Value| json!({ "name": "Sales", "member_ids": members, "fallback": {"type": "hangup"} });
    let (status, body) = call(
        app,
        "POST",
        "/v1/teams",
        Some(&acme),
        &[],
        Some(team(json!([owner_id]))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = call(
        app,
        "POST",
        "/v1/teams",
        Some(&owner),
        &in_acme,
        Some(team(json!([owner_id]))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let team_id = body["id"].as_str().unwrap().to_owned();
    // Once there, the organisation can edit the team without losing them...
    let (status, body) = call(
        app,
        "PUT",
        &format!("/v1/teams/{team_id}"),
        Some(&acme),
        &[],
        Some(team(json!([owner_id]))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["members"].as_array().unwrap().len(), 1, "{body}");
    // ...but cannot add them to another team.
    let (status, _) = call(
        app,
        "POST",
        "/v1/teams",
        Some(&acme),
        &[],
        Some(team(json!([owner_id]))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // --- "Live now" counts this organisation's calls only.
    let live = live_call(&h, DEFAULT_TENANT);
    let (_, stats) = call(app, "GET", "/v1/stats?days=7", Some(&owner), &[], None).await;
    assert_eq!(stats["totals"]["active_calls"], 1, "{stats}");
    let (_, stats) = call(app, "GET", "/v1/stats?days=7", Some(&acme), &[], None).await;
    assert_eq!(
        stats["totals"]["active_calls"], 0,
        "another organisation's call shows: {stats}"
    );
    assert!(
        stats.get("cost").is_none(),
        "real cost shown to an organisation"
    );
    // The sums are kept for a few seconds, the live count is not.
    h.state.calls.remove(live);
    let (_, stats) = call(app, "GET", "/v1/stats?days=7", Some(&owner), &[], None).await;
    assert_eq!(stats["totals"]["active_calls"], 0, "{stats}");
    assert!(
        stats.get("cost").is_some(),
        "the platform admin sees real cost"
    );

    // --- A thumbs-down starts a review (the platform pays): twenty a
    // minute, after which the rating is still saved.
    let rated = finished_call(&h.pool, DEFAULT_TENANT, "ai").await;
    for i in 0..20 {
        let (status, body) = call(
            app,
            "POST",
            &format!("/v1/calls/{rated}/feedback"),
            Some(&owner),
            &[],
            Some(json!({ "rating": -1 })),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["reviewing"], true, "rating {i}: {body}");
    }
    let (status, body) = call(
        app,
        "POST",
        &format!("/v1/calls/{rated}/feedback"),
        Some(&owner),
        &[],
        Some(json!({ "rating": -1, "note": "too fast" })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], "saved");
    assert_eq!(body["reviewing"], false, "{body}");

    // --- A staff call's phone cost is the customer's leg plus each staff
    // leg, however often and in whatever order Plivo's figures arrive.
    let phone_cost = |call: Uuid| {
        let pool = h.pool.clone();
        async move {
            let (cost,): (Option<f64>,) =
                sqlx::query_as("SELECT telephony_cost_inr FROM calls WHERE id = $1")
                    .bind(call)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            (cost.unwrap_or(0.0) * 10_000.0).round() / 10_000.0
        }
    };
    let staff_call = finished_call(&h.pool, DEFAULT_TENANT, "staff").await;
    let leg = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO call_legs (id, tenant_id, call_id, number, status, plivo_call_uuid, duration_secs, ended_at) \
         VALUES ($1, $2, $3, '+919800000001', 'completed', 'leg-uuid-1', 60, now() - interval '5 minutes')",
    )
    .bind(leg)
    .bind(DEFAULT_TENANT.0)
    .bind(staff_call)
    .execute(&h.pool)
    .await
    .unwrap();
    // Late leg figure: the retry job finds it.
    let missing = postcall::legs_missing_cost(&h.pool).await.unwrap();
    assert_eq!(missing, vec![(leg, staff_call, "leg-uuid-1".to_owned())]);

    let (call_id, leg_id) = (CallId(staff_call), CallId(leg));
    assert!(postcall::store_leg_cost(&h.pool, leg_id, call_id, 0.43)
        .await
        .unwrap());
    assert_eq!(phone_cost(staff_call).await, 0.43);
    // Plivo's hang-up arriving twice adds nothing.
    assert!(!postcall::store_leg_cost(&h.pool, leg_id, call_id, 0.43)
        .await
        .unwrap());
    assert_eq!(phone_cost(staff_call).await, 0.43);
    // The customer's leg, also twice.
    for _ in 0..2 {
        postcall::store_call_cost(&h.pool, call_id, 0.65, Some(90), Some(0.43))
            .await
            .unwrap();
        assert_eq!(phone_cost(staff_call).await, 1.08);
    }
    assert!(postcall::legs_missing_cost(&h.pool)
        .await
        .unwrap()
        .is_empty());
    // A leg cannot be booked to someone else's call.
    let other = finished_call(&h.pool, DEFAULT_TENANT, "staff").await;
    assert!(
        !postcall::store_leg_cost(&h.pool, leg_id, CallId(other), 0.43)
            .await
            .unwrap()
    );
    assert_eq!(phone_cost(other).await, 0.0);

    // Both figures at the same moment: neither is lost.
    let racing = finished_call(&h.pool, DEFAULT_TENANT, "staff").await;
    let racing_leg = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO call_legs (id, tenant_id, call_id, number, status, duration_secs) \
         VALUES ($1, $2, $3, '+919800000001', 'completed', 30)",
    )
    .bind(racing_leg)
    .bind(DEFAULT_TENANT.0)
    .bind(racing)
    .execute(&h.pool)
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        postcall::store_call_cost(&h.pool, CallId(racing), 0.22, Some(30), Some(0.43)),
        postcall::store_leg_cost(&h.pool, CallId(racing_leg), CallId(racing), 0.21),
    );
    a.unwrap();
    assert!(b.unwrap());
    assert_eq!(phone_cost(racing).await, 0.43);
}

/// Posts a Plivo-signed form webhook; returns the body text.
async fn webhook(app: &Router, path: &str, params: &[(&str, &str)]) -> String {
    let params: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter())
        .finish();
    let nonce = "12345";
    let sig = signature::sign_post(
        TOKEN,
        &format!("http://localhost:8080{path}"),
        &params,
        nonce,
    );
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .header(signature::SIGNATURE_HEADER, sig)
        .header(signature::NONCE_HEADER, nonce)
        .body(Body::from(body))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn one_caller_cannot_ring_without_end() {
    let h = start_with(&[("PLIVO_AUTH_TOKEN", TOKEN)]).await;
    assert!(h.state.plivo().is_none(), "nothing may reach Plivo");
    let app = &h.app;

    // A number that plays a message, in an organisation with no cap of its
    // own on calls at once (so only the caller limit can refuse).
    sqlx::query("UPDATE tenants SET max_concurrent_calls = 0 WHERE id = $1")
        .bind(DEFAULT_TENANT.0)
        .execute(&h.pool)
        .await
        .unwrap();
    h.state.auth.forget_org(DEFAULT_TENANT);
    let (status, menu) = call(
        app,
        "POST",
        "/v1/ivr-menus",
        Some(ROOT),
        &[],
        Some(json!({
            "name": "Main",
            "prompt": "Press 1 for our hours.",
            "options": [{"digit": "1", "label": "Hours", "action": {"type": "message", "text": "Nine to five."}}],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{menu}");
    let (status, number) = call(
        app,
        "POST",
        "/v1/admin/numbers",
        Some(ROOT),
        &[],
        Some(json!({"number": NUMBER, "label": "Main line", "org_id": DEFAULT_TENANT.0})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{number}");
    let (status, body) = call(
        app,
        "PUT",
        &format!("/v1/numbers/{}", number["id"].as_str().unwrap()),
        Some(ROOT),
        &[],
        Some(json!({"route": {"type": "menu", "id": menu["id"]}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let ring = |from: &'static str, uuid: String| async move {
        webhook(
            app,
            "/plivo/inbound",
            &[("To", "918012345678"), ("From", from), ("CallUUID", &uuid)],
        )
        .await
    };
    for i in 0..10 {
        let xml = ring("919876543210", format!("caller-a-{i}")).await;
        assert!(xml.contains("<Stream"), "call {i} not taken: {xml}");
    }
    // Plivo asking again about a call already taken is not a new call.
    let xml = ring("919876543210", "caller-a-0".into()).await;
    assert!(xml.contains("<Stream"), "{xml}");
    // The eleventh in a minute is refused unanswered: no row, no charge.
    let xml = ring("919876543210", "caller-a-10".into()).await;
    assert!(xml.contains("<Hangup"), "{xml}");
    let rows: (i64,) =
        sqlx::query_as("SELECT count(*) FROM calls WHERE plivo_call_uuid = 'caller-a-10'")
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!(rows.0, 0);
    // Other callers get through, and so do callers who hide their number.
    let xml = ring("919876500000", "caller-b-0".into()).await;
    assert!(xml.contains("<Stream"), "{xml}");
    for i in 0..12 {
        let xml = ring("", format!("hidden-{i}")).await;
        assert!(xml.contains("<Stream"), "hidden caller {i}: {xml}");
    }
}
