//! Contacts: add, import with merge, search, history by phone, edit, delete.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use serde_json::json;
use support::{call, start, ROOT};
use uuid::Uuid;

#[tokio::test]
async fn contacts_by_phone() {
    let h = start().await;
    let app = &h.app;

    // One by hand; the number is written the way people type it.
    let (st, priya) = call(
        app,
        "POST",
        "/v1/contacts",
        Some(ROOT),
        &[],
        Some(json!({
            "phone": "98765 43210", "name": "Priya", "tags": ["Wedding"]
        })),
    )
    .await;
    assert_eq!(st, 201, "{priya}");
    assert_eq!(priya["phone"], "+919876543210");
    assert_eq!(priya["calls"], 0);
    let (st, dup) = call(
        app,
        "POST",
        "/v1/contacts",
        Some(ROOT),
        &[],
        Some(json!({ "phone": "+91 98765-43210" })),
    )
    .await;
    assert_eq!(st, 409, "{dup}");
    let (st, bad) = call(
        app,
        "POST",
        "/v1/contacts",
        Some(ROOT),
        &[],
        Some(json!({ "phone": "123" })),
    )
    .await;
    assert_eq!(st, 400, "{bad}");

    // An import: Priya's row fills her empty location and keeps her name;
    // bad and repeated rows are reported by row number.
    let (st, imp) = call(app, "POST", "/v1/contacts/import", Some(ROOT), &[], Some(json!({ "contacts": [
        { "phone": "919876543210", "name": "P. Sharma", "location": "Pune", "tags": ["expo"], "details": { "occasion": "Wedding" } },
        { "phone": "09123456780", "name": "Ravi", "location": "Mumbai", "details": { "guests": "11-20" } },
        { "phone": "not a number", "name": "X" },
        { "phone": "9123456780", "name": "Ravi again" },
    ]}))).await;
    assert_eq!(st, 200, "{imp}");
    assert_eq!(imp["created"], 1);
    assert_eq!(imp["merged"], 1);
    let rows: Vec<u64> = imp["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["row"].as_u64().unwrap())
        .collect();
    assert_eq!(rows, [3, 4], "{imp}");

    // A call to Priya shows up in her history.
    let call_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, status, answered_at, ended_at, \
           duration_secs, extracted_fields) \
         VALUES ($1, $2, '+919876543210', 'Priya', 'p', 'completed', now(), now(), 95, $3)",
    )
    .bind(call_id)
    .bind(common::ids::DEFAULT_TENANT.0)
    .bind(json!({ "interest_level": "high", "summary": "Wedding on 27 Nov for 15 guests.",
                  "custom": { "occasion": "Wedding", "guests": "11-20", "call_outcome": "Qualified" } }))
    .execute(&h.state.db)
    .await
    .unwrap();

    let id = priya["id"].as_str().unwrap();
    let (st, one) = call(
        app,
        "GET",
        &format!("/v1/contacts/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200, "{one}");
    assert_eq!(one["name"], "Priya");
    assert_eq!(one["location"], "Pune");
    assert_eq!(one["tags"], json!(["expo", "wedding"]));
    assert_eq!(one["details"], json!({ "occasion": "Wedding" }));
    assert_eq!(one["calls"], 1);
    assert_eq!(one["last_interest"], "high");
    let h0 = &one["history"][0];
    assert_eq!(h0["call_id"], call_id.to_string());
    assert_eq!(h0["outcome"], "Qualified");
    assert_eq!(h0["fields"]["guests"], "11-20");

    // Search by name, place, phone digits and tag.
    for (query, want) in [
        ("q=priya", 1),
        ("q=mumbai", 1),
        ("q=43210", 1),
        ("q=98765%2043210", 1),
        ("tag=expo", 1),
        ("q=nobody", 0),
        ("", 2),
    ] {
        let (st, list) = call(
            app,
            "GET",
            &format!("/v1/contacts?{query}"),
            Some(ROOT),
            &[],
            None,
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(list["total"], want, "{query}: {list}");
        assert_eq!(
            list["contacts"].as_array().unwrap().len() as i64,
            want,
            "{query}"
        );
    }
    let (_, list) = call(app, "GET", "/v1/contacts", Some(ROOT), &[], None).await;
    assert!(list["tags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["tag"] == "wedding" && t["contacts"] == 1));

    // Edit (moving to a taken number is refused), then delete; the call stays.
    let ravi = list["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Ravi")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st, _) = call(
        app,
        "PUT",
        &format!("/v1/contacts/{ravi}"),
        Some(ROOT),
        &[],
        Some(json!({ "phone": "+919876543210", "name": "Ravi" })),
    )
    .await;
    assert_eq!(st, 409);
    let (st, edited) = call(
        app,
        "PUT",
        &format!("/v1/contacts/{id}"),
        Some(ROOT),
        &[],
        Some(json!({ "phone": "+919876543210", "name": "Priya Sharma", "location": "Pune" })),
    )
    .await;
    assert_eq!(st, 200, "{edited}");
    assert_eq!(edited["name"], "Priya Sharma");
    assert_eq!(edited["tags"], json!([]));
    let (st, _) = call(
        app,
        "DELETE",
        &format!("/v1/contacts/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 204);
    let (st, _) = call(
        app,
        "GET",
        &format!("/v1/contacts/{id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 404);
    let (calls,): (i64,) = sqlx::query_as("SELECT count(*) FROM calls WHERE id = $1")
        .bind(call_id)
        .fetch_one(&h.state.db)
        .await
        .unwrap();
    assert_eq!(calls, 1);
}
