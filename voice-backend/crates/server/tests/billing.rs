//! Billing against a real Postgres: prepaid refusal and top-ups, charging
//! once per call, postpaid credit limits, per-organisation rates, the
//! statement, and organisations never seeing real provider costs.
//! Requires Docker (or TEST_DATABASE_URL).

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::http::StatusCode;
use common::ids::CallId;
use serde_json::json;
use server::services::billing;
use sqlx::PgPool;
use support::{call, call_text, login};
use uuid::Uuid;

/// A finished call `secs` long (unanswered when `None`), ended a moment ago.
async fn finished_call(pool: &PgPool, tenant: &str, secs: Option<i32>) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, status, answered_at, ended_at, \
           duration_secs, cost_inr, telephony_cost_inr) \
         VALUES ($1, $2::uuid, '+919876543210', 'Ravi', 'p', $3, \
           CASE WHEN $4::int IS NULL THEN NULL ELSE now() - make_interval(secs => $4) END, now(), $4, 1.5, 0.5)",
    )
    .bind(id)
    .bind(tenant)
    .bind(if secs.is_some() { "completed" } else { "no_answer" })
    .bind(secs)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn ledger_matches_balance(pool: &PgPool, tenant: &str) {
    let (sum, balance): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE((SELECT sum(amount_paise) FROM billing_ledger WHERE tenant_id = $1::uuid), 0)::int8, \
           (SELECT balance_paise FROM tenants WHERE id = $1::uuid)",
    )
    .bind(tenant)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(sum, balance, "ledger and balance disagree");
}

#[tokio::test]
async fn wallet_charges_and_statements() {
    let h = support::start().await;
    let app = &h.app;
    let pool = &h.pool;
    let (_, body) = login(app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();

    // New organisations are prepaid with nothing in the wallet.
    let (status, body) = call(
        app,
        "POST",
        "/v1/admin/orgs",
        Some(&owner),
        &[],
        Some(json!({
            "name": "Acme", "slug": "acme",
            "admin": { "username": "acme-admin", "display_name": "Asha", "password": "acme-pass-1" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let acme = body["id"].as_str().unwrap().to_owned();
    let (_, body) = login(app, "acme-admin", "acme-pass-1").await;
    let admin = body["token"].as_str().unwrap().to_owned();

    let (status, body) = call(app, "GET", "/v1/billing", Some(&admin), &[], None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "prepaid");
    assert_eq!(body["balance"], 0.0);
    assert_eq!(body["blocked"], true);

    // No balance, no call.
    let place = json!({ "to": "+919876543210", "lead_name": "Ravi", "system_prompt": "Be brief." });
    let (status, body) = call(
        app,
        "POST",
        "/v1/calls",
        Some(&admin),
        &[],
        Some(place.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"]["code"], "insufficient_balance");

    // Only the platform owner adds money.
    let topup = json!({ "kind": "topup", "amount_inr": 100, "note": "UPI 123" });
    let credits = format!("/v1/admin/orgs/{acme}/credits");
    let (status, _) = call(
        app,
        "POST",
        &credits,
        Some(&admin),
        &[],
        Some(topup.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(app, "POST", &credits, Some(&owner), &[], Some(topup)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["balance"], 100.0);
    let (status, _) = call(
        app,
        "POST",
        &credits,
        Some(&owner),
        &[],
        Some(json!({ "kind": "adjustment", "amount_inr": -5 })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an adjustment needs a reason"
    );

    // With money the call gets past billing (and stops at Plivo, not set up here).
    let (status, body) = call(
        app,
        "POST",
        "/v1/calls",
        Some(&admin),
        &[],
        Some(place.clone()),
    )
    .await;
    assert_ne!(status, StatusCode::PAYMENT_REQUIRED, "{body}");

    // A 61 s call that really cost ₹2.00, with the default ₹1/min fee per started
    // minute: ₹2 cost + ₹2 fee = ₹4 + 18% GST = ₹4.72.
    let answered = finished_call(pool, &acme, Some(61)).await;
    assert_eq!(
        billing::try_charge_call(pool, CallId(answered))
            .await
            .unwrap(),
        Some(472)
    );
    // Charging again (hangup webhook, then finalize, then the sweep) does nothing.
    assert_eq!(
        billing::try_charge_call(pool, CallId(answered))
            .await
            .unwrap(),
        None
    );
    billing::charge_call(pool, CallId(answered)).await;
    // Unanswered calls cost nothing and leave no ledger row.
    let missed = finished_call(pool, &acme, None).await;
    assert_eq!(
        billing::try_charge_call(pool, CallId(missed))
            .await
            .unwrap(),
        Some(0)
    );
    let (rows,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM billing_ledger WHERE kind = 'call' AND tenant_id = $1::uuid",
    )
    .bind(&acme)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(rows, 1);
    ledger_matches_balance(pool, &acme).await;

    let (_, body) = call(app, "GET", "/v1/billing", Some(&admin), &[], None).await;
    assert_eq!(body["balance"], 95.28);
    assert_eq!(body["this_month"]["total"], 4.72);
    assert_eq!(body["this_month"]["gst"], 0.72);
    assert_eq!(body["this_month"]["by_kind"][0]["kind"], "ai");
    assert_eq!(body["this_month"]["by_kind"][0]["billed_minutes"], 2.0);
    assert_eq!(body["this_month"]["by_kind"][0]["amount"], 4.0);

    // The organisation sees its charge, never what the call really cost.
    let (status, body) = call(
        app,
        "GET",
        &format!("/v1/calls/{answered}"),
        Some(&admin),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["charge"]["total"], 4.72);
    assert_eq!(body["charge"]["lines"][0]["billed_secs"], 120);
    assert!(
        body.get("cost").is_none() && body.get("usage").is_none(),
        "{body}"
    );
    let (_, body) = call(app, "GET", "/v1/calls", Some(&admin), &[], None).await;
    let row = &body["calls"].as_array().unwrap()[0];
    assert!(
        row.get("charge").is_some() && row.get("cost_excl_gst").is_none(),
        "{row}"
    );
    let (_, body) = call(app, "GET", "/v1/stats?days=7", Some(&admin), &[], None).await;
    assert!(body.get("cost").is_none());
    assert_eq!(body["charges"]["total"], 4.72);
    // The platform owner sees both.
    let org = [("x-org-id", acme.as_str())];
    let (_, body) = call(
        app,
        "GET",
        &format!("/v1/calls/{answered}"),
        Some(&owner),
        &org,
        None,
    )
    .await;
    assert_eq!(body["cost"]["total_excl_gst"], 2.0);
    assert_eq!(body["charge"]["total"], 4.72);

    // Staff do not see the wallet, only whether calls are blocked.
    let (status, _) = call(
        app,
        "POST",
        "/v1/users",
        Some(&admin),
        &[],
        Some(json!({ "username": "acme-staff", "display_name": "Sam", "password": "staff-pass-1", "role": "staff" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, body) = login(app, "acme-staff", "staff-pass-1").await;
    let staff = body["token"].as_str().unwrap().to_owned();
    let (status, _) = call(app, "GET", "/v1/billing", Some(&staff), &[], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, body) = call(app, "GET", "/v1/me", Some(&staff), &[], None).await;
    assert_eq!(body["billing"]["blocked"], false);
    assert!(body["billing"].get("balance").is_none());

    // Postpaid with a credit limit: calls stop once the limit is used up.
    let billing_url = format!("/v1/admin/orgs/{acme}/billing");
    let (status, body) = call(
        app,
        "PUT",
        &billing_url,
        Some(&owner),
        &[],
        Some(json!({ "billing_mode": "postpaid", "credit_limit_inr": 10 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        app,
        "POST",
        &credits,
        Some(&owner),
        &[],
        Some(json!({ "kind": "adjustment", "amount_inr": -105.28, "note": "test usage" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["balance"], -10.0);
    assert_eq!(body["available"], 0.0);
    let (status, body) = call(
        app,
        "POST",
        "/v1/calls",
        Some(&admin),
        &[],
        Some(place.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    let (_, body) = call(
        app,
        "PUT",
        &billing_url,
        Some(&owner),
        &[],
        Some(json!({ "credit_limit_inr": null })),
    )
    .await;
    assert_eq!(body["credit_limit"], serde_json::Value::Null);
    let (status, _) = call(app, "POST", "/v1/calls", Some(&admin), &[], Some(place)).await;
    assert_ne!(status, StatusCode::PAYMENT_REQUIRED);

    // The organisation's own fee: ₹3/min, so a 30 s call that cost ₹2 is
    // ₹2 + ₹3 = ₹5 + GST = ₹5.90.
    let (status, body) = call(
        app,
        "PUT",
        &billing_url,
        Some(&owner),
        &[],
        Some(json!({ "rates": { "ai_per_min": 3 } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rates"]["ai_per_min"], 3.0);
    assert_eq!(body["custom_rates"], json!({ "ai_per_min": 3 }));
    let short = finished_call(pool, &acme, Some(30)).await;
    assert_eq!(
        billing::try_charge_call(pool, CallId(short)).await.unwrap(),
        Some(590)
    );
    let (status, _) = call(
        app,
        "PUT",
        &billing_url,
        Some(&owner),
        &[],
        Some(json!({ "rates": { "pulse_secs": 0 } })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    ledger_matches_balance(pool, &acme).await;

    // Default rate card: validated, and used by organisations without overrides.
    let (status, _) = call(
        app,
        "PUT",
        "/v1/admin/billing/rates",
        Some(&owner),
        &[],
        Some(json!({ "rates": { "ai_per_min": 5, "staff_per_min": 2, "ivr_per_min": 1, "pulse_secs": 0, "number_rental_per_month": 500, "gst_percent": 18 } })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(
        app,
        "GET",
        "/v1/admin/billing/rates",
        Some(&owner),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["rates"]["ai_per_min"], 1.0);

    // The owner's overview: charged vs real cost.
    let (status, body) = call(
        app,
        "GET",
        "/v1/admin/billing/overview",
        Some(&owner),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = body["orgs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["slug"] == "acme")
        .unwrap();
    assert_eq!(row["charged"], 10.62);
    assert_eq!(row["charged_excl_gst"], 9.0);
    assert_eq!(row["real_cost_excl_gst"], 6.0);
    assert_eq!(row["margin_excl_gst"], 3.0);
    let (status, _) = call(
        app,
        "GET",
        "/v1/admin/billing/overview",
        Some(&admin),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The statement: opening, every entry, closing.
    let (status, csv) = call_text(app, "/v1/billing/statement.csv", &admin).await;
    assert_eq!(status, StatusCode::OK);
    let lines: Vec<&str> = csv.lines().collect();
    assert!(lines[0].starts_with("date (IST),type"));
    assert!(lines[1].ends_with(",0.00"), "{csv}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains(",call,AI agent 1m 01s,") && l.contains(",4.00,0.72,-4.72,95.28")),
        "{csv}"
    );
    assert!(lines.last().unwrap().ends_with(",-15.90"), "{csv}");
    let (_, body) = call(
        app,
        "GET",
        "/v1/billing/ledger?kind=topup",
        Some(&admin),
        &[],
        None,
    )
    .await;
    assert_eq!(body["total"], 1);
    assert_eq!(body["entries"][0]["note"], "UPI 123");

    // The original organisation keeps calling without a wallet.
    let (_, body) = call(app, "GET", "/v1/me", Some(support::ROOT), &[], None).await;
    assert_eq!(body["billing"]["mode"], "postpaid");
    assert_eq!(body["billing"]["blocked"], false);
}
