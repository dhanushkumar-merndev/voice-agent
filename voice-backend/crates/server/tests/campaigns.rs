//! Campaigns end to end with simulated calls: leads from a file and from
//! Contacts, the estimate, the dialer's concurrency, retries, results
//! copied to the lead and its contact, a low balance pausing the campaign,
//! and the campaign finishing. Calls are ended by hand, as Plivo would.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use common::ids::{CallId, DEFAULT_TENANT};
use serde_json::{json, Value};
use server::services::campaign;
use support::{call, start, ROOT};
use uuid::Uuid;

async fn leads(app: &axum::Router, id: &str) -> Vec<Value> {
    let (st, body) = call(
        app,
        "GET",
        &format!("/v1/campaigns/{id}/leads?limit=500"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    body["leads"].as_array().unwrap().clone()
}

fn by_name<'a>(leads: &'a [Value], name: &str) -> &'a Value {
    leads
        .iter()
        .find(|l| l["name"] == name)
        .unwrap_or_else(|| panic!("{name} not in {leads:?}"))
}

/// Ends a lead's current call as Plivo would; `talked` adds what the
/// extractor found.
async fn end_call(h: &support::Harness, call_id: &str, status: &str, talked: Option<Value>) {
    let id = Uuid::parse_str(call_id).unwrap();
    sqlx::query(
        "UPDATE calls SET status = $2, ended_at = now(), answered_at = CASE WHEN $3 THEN now() END, \
           duration_secs = CASE WHEN $3 THEN 75 ELSE 0 END, extracted_fields = $4 WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(talked.is_some())
    .bind(&talked)
    .execute(&h.state.db)
    .await
    .unwrap();
    if talked.is_some() {
        sqlx::query(
            "INSERT INTO call_turns (id, tenant_id, call_id, seq, role, text, started_at) \
             VALUES ($1, $2, $3, 1, 'user', 'Yes, the party is on the 27th.', now())",
        )
        .bind(Uuid::now_v7())
        .bind(DEFAULT_TENANT.0)
        .bind(id)
        .execute(&h.state.db)
        .await
        .unwrap();
    }
    h.state.calls.remove(CallId(id));
}

#[tokio::test]
async fn a_campaign_calls_retries_and_finishes() {
    let h = start().await;
    let app = &h.app;
    let (st, agent) = call(
        app,
        "POST",
        "/v1/agents",
        Some(ROOT),
        &[],
        Some(json!({ "name": "Event qualifier", "prompt": "You qualify party enquiries." })),
    )
    .await;
    assert_eq!(st, 201, "{agent}");
    // A contact who will be picked by tag, without a location yet.
    let (st, _) = call(
        app,
        "POST",
        "/v1/contacts",
        Some(ROOT),
        &[],
        Some(json!({ "phone": "9000000006", "name": "Farah", "tags": ["expo"] })),
    )
    .await;
    assert_eq!(st, 201);

    let (st, c) = call(app, "POST", "/v1/campaigns", Some(ROOT), &[], Some(json!({
        "name": "November enquiries", "agent_id": agent["id"], "concurrency": 2, "simulated": true
    }))).await;
    assert_eq!(st, 201, "{c}");
    let id = c["id"].as_str().unwrap().to_owned();
    assert_eq!(c["status"], "draft");
    assert_eq!(
        (c["max_attempts"].as_i64(), c["retry_gap_mins"].as_i64()),
        (Some(3), Some(120))
    );

    // Starting with no leads is refused.
    let (st, _) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/start"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 400);

    // Five rows from a file (saved to Contacts), two of them bad; then the tag.
    let (st, added) = call(app, "POST", &format!("/v1/campaigns/{id}/leads"), Some(ROOT), &[], Some(json!({
        "save_to_contacts": true,
        "leads": [
            { "phone": "9000000001", "name": "Asha", "location": "Pune", "event_date": "27/11/2026", "occasion": "Birthday Party", "guests": "11-20" },
            { "phone": "9000000002", "name": "Bala" },
            { "phone": "9000000003", "name": "Chitra", "event_date": "31/02/2026" },
            { "phone": "12", "name": "Dev" },
            { "phone": "9000000005", "name": "Esha", "details": { "budget": "50000" } },
        ],
    }))).await;
    assert_eq!(st, 200, "{added}");
    assert_eq!(added["added"], 3);
    assert_eq!(added["saved_to_contacts"], 3);
    let bad: Vec<i64> = added["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["row"].as_i64().unwrap())
        .collect();
    assert_eq!(bad, [3, 4], "{added}");
    let (_, again) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/leads"),
        Some(ROOT),
        &[],
        Some(json!({
            "tag": "expo", "leads": [{ "phone": "+91 90000 00001", "name": "Asha again" }]
        })),
    )
    .await;
    assert_eq!(again["added"], 1, "{again}");
    assert_eq!(again["errors"][0]["error"], "already in this campaign");

    // The estimate is a range, and nothing has been spent.
    let (st, est) = call(
        app,
        "GET",
        &format!("/v1/campaigns/{id}/estimate"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200, "{est}");
    assert_eq!(est["leads"], 4);
    assert!(
        est["low"].as_f64().unwrap() > 0.0 && est["low"].as_f64() < est["high"].as_f64(),
        "{est}"
    );
    assert_eq!(est["from_history"], false);

    let (st, started) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/start"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200, "{started}");
    assert_eq!(started["status"], "running");

    // First pass: two calls at once, never more.
    campaign::run_once(&h.state).await.unwrap();
    campaign::run_once(&h.state).await.unwrap();
    let l = leads(app, &id).await;
    let calling: Vec<&Value> = l.iter().filter(|x| x["status"] == "calling").collect();
    assert_eq!(calling.len(), 2, "{l:?}");
    assert!(calling
        .iter()
        .all(|x| x["last_call_id"].is_string() && x["attempts"] == 1));
    // The agent was told what the import knew.
    let asha = by_name(&l, "Asha");
    let (prompt,): (String,) =
        sqlx::query_as("SELECT system_prompt FROM calls WHERE campaign_lead_id = $1")
            .bind(Uuid::parse_str(asha["id"].as_str().unwrap()).unwrap())
            .fetch_one(&h.state.db)
            .await
            .unwrap();
    assert!(
        prompt.contains("Event date: 27 Nov 2026") && prompt.contains("Occasion: Birthday Party"),
        "{prompt}"
    );

    // Asha talks (hot, qualified); Bala does not pick up.
    end_call(&h, asha["last_call_id"].as_str().unwrap(), "completed", Some(json!({
        "interest_level": "high", "summary": "Birthday on 27 Nov for 15 guests in Baner.", "name": "Asha Rao",
        "custom": { "event_date": "2026-11-27", "occasion": "Birthday Party", "guests": "11-20", "location": "Baner, Pune", "call_outcome": "Qualified" }
    }))).await;
    end_call(
        &h,
        by_name(&l, "Bala")["last_call_id"].as_str().unwrap(),
        "no_answer",
        None,
    )
    .await;
    campaign::run_once(&h.state).await.unwrap();
    let l = leads(app, &id).await;
    let asha = by_name(&l, "Asha");
    assert_eq!(
        (
            asha["status"].as_str(),
            asha["quality"].as_str(),
            asha["outcome"].as_str()
        ),
        (Some("done"), Some("hot"), Some("Qualified"))
    );
    assert_eq!(asha["result"]["guests"], "11-20");
    assert_eq!(asha["result"]["location"], "Baner, Pune");
    let bala = by_name(&l, "Bala");
    assert_eq!(
        (bala["status"].as_str(), bala["outcome"].as_str()),
        (Some("retry"), Some("No answer"))
    );
    let next: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(bala["next_attempt_at"].clone()).unwrap();
    let gap = (next - chrono::Utc::now()).num_minutes();
    assert!((118..=120).contains(&gap), "retry in {gap} min");
    // The two freed slots went to the next leads.
    assert_eq!(l.iter().filter(|x| x["status"] == "calling").count(), 2);

    // Asha's contact is filled in, without overwriting what was typed.
    let (_, list) = call(app, "GET", "/v1/contacts?q=asha", Some(ROOT), &[], None).await;
    let contact = &list["contacts"][0];
    assert_eq!(contact["name"], "Asha");
    assert_eq!(contact["location"], "Pune");
    assert_eq!(contact["details"]["guests"], "11-20");
    let (_, detail) = call(
        app,
        "GET",
        &format!("/v1/contacts/{}", contact["id"].as_str().unwrap()),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(
        detail["campaigns"][0]["campaign_name"], "November enquiries",
        "{detail}"
    );
    assert_eq!(detail["campaigns"][0]["quality"], "hot");

    // Both ongoing calls end unanswered; Bala's retry falls due; the balance runs out.
    for x in l.iter().filter(|x| x["status"] == "calling") {
        end_call(&h, x["last_call_id"].as_str().unwrap(), "busy", None).await;
    }
    sqlx::query("UPDATE campaign_leads SET next_attempt_at = now() - interval '1 minute' WHERE status = 'retry'")
        .execute(&h.state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE tenants SET billing_mode = 'prepaid', balance_paise = 0 WHERE id = $1")
        .bind(DEFAULT_TENANT.0)
        .execute(&h.state.db)
        .await
        .unwrap();
    campaign::run_once(&h.state).await.unwrap();
    let (_, c) = call(
        app,
        "GET",
        &format!("/v1/campaigns/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(c["status"], "paused", "{c}");
    assert!(
        c["pause_reason"].as_str().unwrap().contains("balance"),
        "{c}"
    );
    let l = leads(app, &id).await;
    assert_eq!(
        l.iter().filter(|x| x["status"] == "calling").count(),
        0,
        "nobody left mid-dial: {l:?}"
    );
    assert!(
        l.iter()
            .filter(|x| x["status"] == "retry")
            .all(|x| x["attempts"] == 1),
        "the refused try does not count: {l:?}"
    );
    // Resuming with no money is refused up front.
    let (st, _) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/start"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 402);

    // Money back: the retries are dialled (second try), then nobody answers
    // again until the tries run out.
    sqlx::query("UPDATE tenants SET billing_mode = 'postpaid' WHERE id = $1")
        .bind(DEFAULT_TENANT.0)
        .execute(&h.state.db)
        .await
        .unwrap();
    let (st, _) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/start"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    for round in 0..6 {
        campaign::run_once(&h.state).await.unwrap();
        let l = leads(app, &id).await;
        for x in l.iter().filter(|x| x["status"] == "calling") {
            end_call(&h, x["last_call_id"].as_str().unwrap(), "no_answer", None).await;
        }
        sqlx::query("UPDATE campaign_leads SET next_attempt_at = now() - interval '1 minute' WHERE status = 'retry'")
            .execute(&h.state.db)
            .await
            .unwrap();
        assert!(round < 5, "the campaign should have finished: {l:?}");
        campaign::run_once(&h.state).await.unwrap();
        let (_, c) = call(
            app,
            "GET",
            &format!("/v1/campaigns/{id}"),
            Some(ROOT),
            &[],
            None,
        )
        .await;
        if c["status"] == "done" {
            break;
        }
    }
    let l = leads(app, &id).await;
    for name in ["Bala", "Esha", "Farah"] {
        let x = by_name(&l, name);
        assert_eq!(
            (x["status"].as_str(), x["attempts"].as_i64()),
            (Some("no_answer"), Some(3)),
            "{x}"
        );
    }
    let (_, c) = call(
        app,
        "GET",
        &format!("/v1/campaigns/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(c["counts"]["done"], 1);
    assert_eq!(c["counts"]["no_answer"], 3);
    assert_eq!(c["counts"]["hot"], 1);
    // A finished campaign takes no more leads.
    let (st, _) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/leads"),
        Some(ROOT),
        &[],
        Some(json!({ "leads": [{ "phone": "9000000009", "name": "Late" }] })),
    )
    .await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn cancelling_stops_retries() {
    let h = start().await;
    let app = &h.app;
    let (_, agent) = call(
        app,
        "POST",
        "/v1/agents",
        Some(ROOT),
        &[],
        Some(json!({ "name": "Q", "prompt": "Qualify." })),
    )
    .await;
    let (_, c) = call(
        app,
        "POST",
        "/v1/campaigns",
        Some(ROOT),
        &[],
        Some(json!({ "name": "C", "agent_id": agent["id"], "concurrency": 1, "simulated": true })),
    )
    .await;
    let id = c["id"].as_str().unwrap().to_owned();
    let (_, added) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/leads"),
        Some(ROOT),
        &[],
        Some(json!({ "leads": [
            { "phone": "9000000011", "name": "One" }, { "phone": "9000000012", "name": "Two" }
        ]})),
    )
    .await;
    assert_eq!(added["added"], 2);
    // Not saved to Contacts unless asked.
    let (_, contacts) = call(app, "GET", "/v1/contacts", Some(ROOT), &[], None).await;
    assert_eq!(contacts["total"], 0);
    let (st, _) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/start"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    campaign::run_once(&h.state).await.unwrap();
    let (st, c) = call(
        app,
        "POST",
        &format!("/v1/campaigns/{id}/cancel"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(c["status"], "cancelled");
    let calling = leads(app, &id)
        .await
        .into_iter()
        .find(|l| l["status"] == "calling")
        .unwrap();
    end_call(
        &h,
        calling["last_call_id"].as_str().unwrap(),
        "no_answer",
        None,
    )
    .await;
    campaign::run_once(&h.state).await.unwrap();
    let l = leads(app, &id).await;
    assert!(l.iter().all(|x| x["status"] == "skipped"), "{l:?}");
    let (_, c) = call(
        app,
        "GET",
        &format!("/v1/campaigns/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(c["status"], "cancelled");
    let (st, _) = call(
        app,
        "DELETE",
        &format!("/v1/campaigns/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 204);
}
