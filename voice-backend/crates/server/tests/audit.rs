//! Regression tests for the security and money audit: one organisation
//! cannot reach into another, staff and read-only keys do not see people,
//! platform-only call options stay with the platform, only allowed
//! countries are dialled, the caller ID is always the organisation's own
//! number, and calls running together cannot overdraw a prepaid wallet.
//! Requires Docker (or TEST_DATABASE_URL). No provider or Plivo calls.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::{http::StatusCode, Router};
use common::ids::{CallId, TenantId, DEFAULT_TENANT};
use serde_json::{json, Value};
use server::services::{
    billing::{self, Kind},
    calls::caller_id,
};
use support::{call, login, start, start_with};

/// A new organisation: its id and its admin's token.
async fn org(app: &Router, owner: &str, slug: &str) -> (String, String) {
    let (status, body) = call(
        app,
        "POST",
        "/v1/admin/orgs",
        Some(owner),
        &[],
        Some(json!({
            "name": slug,
            "slug": slug,
            "admin": { "username": format!("{slug}-admin"), "display_name": slug, "password": "org-pass-123" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_owned();
    let (_, body) = login(app, &format!("{slug}-admin"), "org-pass-123").await;
    (id, body["token"].as_str().unwrap().to_owned())
}

async fn top_up(app: &Router, owner: &str, org: &str, inr: u32) {
    let (status, body) = call(
        app,
        "POST",
        &format!("/v1/admin/orgs/{org}/credits"),
        Some(owner),
        &[],
        Some(json!({ "kind": "topup", "amount_inr": inr, "note": "test" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn number(app: &Router, owner: &str, number: &str, org: &str) {
    let (status, body) = call(
        app,
        "POST",
        "/v1/admin/numbers",
        Some(owner),
        &[],
        Some(json!({ "number": number, "label": "test", "org_id": org })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

fn message(body: &Value) -> &str {
    body["error"]["message"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn organisations_and_roles_stay_in_their_lane() {
    let h = start_with(&[("PLIVO_FROM_NUMBER", "+918000000001")]).await;
    assert!(h.state.plivo().is_none(), "nothing may reach Plivo");
    let app = &h.app;
    let (_, body) = login(app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();
    let (acme_id, acme) = org(app, &owner, "acme").await;
    let (beta_id, beta) = org(app, &owner, "beta").await;
    let acme_tenant = TenantId(acme_id.parse().unwrap());

    let (status, ravi) = call(
        app,
        "POST",
        "/v1/users",
        Some(&acme),
        &[],
        Some(json!({
            "username": "ravi", "display_name": "Ravi", "password": "ravi-pass-1",
            "role": "staff", "phone": "+919800000001"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ravi}");
    let ravi_id = ravi["id"].as_str().unwrap().to_owned();
    let (_, body) = login(app, "ravi", "ravi-pass-1").await;
    let ravi = body["token"].as_str().unwrap().to_owned();

    // --- another organisation's admin cannot remove or sign out a person ----
    let person = format!("/v1/users/{ravi_id}");
    let (status, _) = call(app, "DELETE", &person, Some(&beta), &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        app,
        "PUT",
        &person,
        Some(&beta),
        &[],
        Some(json!({ "active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(app, "GET", "/v1/me", Some(&ravi), &[], None).await;
    assert_eq!(status, StatusCode::OK, "still signed in: {body}");

    // --- staff and read-only keys do not see people or keys -----------------
    for path in ["/v1/users", "/v1/api-keys"] {
        let (status, _) = call(app, "GET", path, Some(&ravi), &[], None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path} as staff");
    }
    let (status, key) = call(
        app,
        "POST",
        "/v1/api-keys",
        Some(&acme),
        &[],
        Some(json!({ "name": "reports", "scopes": ["read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{key}");
    let key = key["key"].as_str().unwrap().to_owned();
    let (status, _) = call(app, "GET", "/v1/users", Some(&key), &[], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(app, "GET", "/v1/calls", Some(&ravi), &[], None).await;
    assert_eq!(status, StatusCode::OK, "staff still read calls");
    let (status, _) = call(app, "GET", "/v1/users", Some(&acme), &[], None).await;
    assert_eq!(status, StatusCode::OK, "admins manage people");

    // --- call options that belong to the platform's own organisation --------
    top_up(app, &owner, &acme_id, 100).await;
    let (status, agent) = call(
        app,
        "POST",
        "/v1/agents",
        Some(&acme),
        &[],
        Some(json!({ "name": "Front desk", "prompt": "You answer questions." })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent = agent["id"].as_str().unwrap().to_owned();
    let base = json!({ "to": "+919876543210", "lead_name": "Ravi" });
    let with = |extra: Value| {
        let mut b = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            b[k] = v.clone();
        }
        b
    };
    for (extra, word) in [
        (json!({ "persona": "clinic_sales" }), "persona"),
        (
            json!({ "agent_id": agent, "llm_model": "gemma4" }),
            "llm_model",
        ),
        (json!({ "agent_id": agent, "booking": true }), "booking"),
        (
            json!({ "agent_id": agent, "crm": { "call_id": "00000000-0000-7000-8000-000000000000", "context_token": "a".repeat(64) } }),
            "crm",
        ),
    ] {
        let (status, body) = call(
            app,
            "POST",
            "/v1/calls",
            Some(&acme),
            &[],
            Some(with(extra)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{word}: {body}");
        assert!(message(&body).contains(word), "{word}: {body}");
    }
    assert_eq!(
        h.state.calls.held(acme_tenant),
        0,
        "a refused call holds no money"
    );
    let (status, body) = call(
        app,
        "POST",
        "/v1/agents",
        Some(&acme),
        &[],
        Some(json!({ "name": "Booker", "prompt": "Book.", "booking": true })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (_, options) = call(app, "GET", "/v1/options", Some(&acme), &[], None).await;
    assert_eq!(options["personas"].as_array().map(Vec::len), Some(0));
    assert_eq!(options["booking_available"], false);
    let (_, options) = call(app, "GET", "/v1/options", Some(&owner), &[], None).await;
    assert!(options["personas"]
        .as_array()
        .is_some_and(|p| !p.is_empty()));

    // --- only allowed countries are dialled ---------------------------------
    let (status, body) = call(
        app,
        "POST",
        "/v1/calls",
        Some(&acme),
        &[],
        Some(json!({ "to": "+15551234567", "lead_name": "Ravi", "agent_id": agent })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(message(&body).contains("+91"), "{body}");
    let (status, body) = call(
        app,
        "POST",
        "/v1/users",
        Some(&acme),
        &[],
        Some(json!({
            "username": "abroad", "display_name": "Abroad", "password": "abroad-pass-1",
            "role": "staff", "phone": "+15551234567"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = call(
        app,
        "PUT",
        &person,
        Some(&acme),
        &[],
        Some(json!({ "phone": "+447700900123" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // --- the caller ID is always the organisation's own number --------------
    let none = caller_id(&h.state, acme_tenant, None).await;
    assert!(
        none.is_err(),
        "no number yet, and no borrowing the platform's"
    );
    number(app, &owner, "+918011110001", &acme_id).await;
    number(app, &owner, "+918022220002", &beta_id).await;
    assert_eq!(
        caller_id(&h.state, acme_tenant, None).await.unwrap(),
        "+918011110001"
    );
    assert_eq!(
        caller_id(&h.state, acme_tenant, Some("+918011110001"))
            .await
            .unwrap(),
        "+918011110001"
    );
    for stolen in ["+918022220002", "+918000000001"] {
        assert!(
            caller_id(&h.state, acme_tenant, Some(stolen))
                .await
                .is_err(),
            "{stolen} is not acme's"
        );
    }
    assert_eq!(
        caller_id(&h.state, DEFAULT_TENANT, None).await.unwrap(),
        "+918000000001",
        "the platform's own organisation uses PLIVO_FROM_NUMBER"
    );
    // Once the platform gives that number away, it stops being its default.
    number(app, &owner, "+918000000001", &beta_id).await;
    assert!(caller_id(&h.state, DEFAULT_TENANT, None).await.is_err());
}

#[tokio::test]
async fn calls_in_progress_cannot_overdraw_a_prepaid_wallet() {
    let h = start().await;
    let app = &h.app;
    let (_, body) = login(app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();
    let (acme_id, acme) = org(app, &owner, "acme").await;
    let tenant = TenantId(acme_id.parse().unwrap());
    // An AI minute holds the Rs 1 fee + a busy minute at today's prices, + 18% GST.
    let rates = billing::default_rates(&h.pool).await.unwrap();
    let per = billing::estimate(&rates, Kind::Ai, 60);
    assert!(
        per > 236,
        "busy minute costs more than the old flat Rs 1: {per}"
    );
    // Enough for two and a half calls.
    let wallet = u32::try_from((per * 5 / 2 + 99) / 100).unwrap();
    top_up(app, &owner, &acme_id, wallet).await;

    // Ten calls asked for at the same moment: the wallet pays for two.
    let ids: Vec<CallId> = (0..10).map(|_| CallId::new()).collect();
    let results = futures_util::future::join_all(
        ids.iter()
            .map(|id| billing::can_start_call(&h.state, tenant, Kind::Ai, *id, 60)),
    )
    .await;
    let started: Vec<CallId> = ids
        .iter()
        .zip(&results)
        .filter(|(_, r)| r.is_ok())
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(
        started.len(),
        2,
        "the wallet is two one-minute calls, not ten"
    );
    assert_eq!(h.state.calls.held(tenant), 2 * per);
    let refused = results.iter().find_map(|r| r.as_ref().err()).unwrap();
    assert!(
        refused.public_message().contains("set aside"),
        "{}",
        refused.public_message()
    );
    let (_, body) = call(app, "GET", "/v1/billing", Some(&acme), &[], None).await;
    assert_eq!(body["held"], (2 * per) as f64 / 100.0, "{body}");
    assert_eq!(body["balance"], f64::from(wallet));

    // The same over the API: refused, and nothing more is held.
    let (status, body) = call(
        app,
        "POST",
        "/v1/calls",
        Some(&acme),
        &[],
        Some(json!({ "to": "+919876543210", "lead_name": "Ravi", "system_prompt": "Be brief." })),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(h.state.calls.held(tenant), 2 * per);

    // Asking again for a call that is already running does not count it twice.
    let again = billing::can_start_call(&h.state, tenant, Kind::Ai, started[0], 60).await;
    assert_eq!(again.unwrap(), Some(60));
    assert_eq!(h.state.calls.held(tenant), 2 * per);

    // A call ending frees its share for the next one.
    h.state.calls.remove(started[0]);
    assert_eq!(h.state.calls.held(tenant), per);
    let next = billing::can_start_call(&h.state, tenant, Kind::Ai, CallId::new(), 60).await;
    assert_eq!(next.unwrap(), Some(60));

    // Postpaid with no limit: nothing to hold, nothing to cap.
    let (status, body) = call(
        app,
        "PUT",
        &format!("/v1/admin/orgs/{acme_id}/billing"),
        Some(&owner),
        &[],
        Some(json!({ "billing_mode": "postpaid" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let free = CallId::new();
    let cap = billing::can_start_call(&h.state, tenant, Kind::Ai, free, 600).await;
    assert_eq!(cap.unwrap(), None);
    let before = h.state.calls.held(tenant);
    h.state.calls.remove(free);
    assert_eq!(h.state.calls.held(tenant), before, "it held nothing");
}
