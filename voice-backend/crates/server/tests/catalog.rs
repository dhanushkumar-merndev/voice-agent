//! Provider prices and models edited by the platform admin, and the cost
//! estimates built from them. Requires Docker (or TEST_DATABASE_URL).
//! Fake providers; nothing reaches Sarvam or Plivo.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::http::StatusCode;
use serde_json::{json, Value};
use server::services::catalog;
use support::{call, start, ROOT};

fn total(v: &Value, end: &str) -> f64 {
    v[end]["total"].as_f64().unwrap()
}

#[tokio::test]
async fn prices_and_models_change_live_and_drive_estimates() {
    let h = start().await;
    let app = &h.app;
    let root = Some(ROOT);

    // The catalog lists every kind with prices and the defaults.
    let (status, view) = call(app, "GET", "/v1/admin/providers", root, &[], None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let cat = &view["catalog"];
    let models = cat["models"].as_array().unwrap();
    for kind in ["stt", "llm", "tts"] {
        assert!(models.iter().any(|m| m["kind"] == kind), "no {kind} models");
    }
    let llm_default = cat["defaults"]["llm"].as_str().unwrap().to_owned();
    assert!(models
        .iter()
        .any(|m| m["id"] == llm_default.as_str() && m["price"]["output_per_1m"].is_number()));

    // Estimates: low below high, twice the minutes about twice the money.
    let (status, e30) = call(
        app,
        "GET",
        "/v1/admin/providers/estimate?mins=30",
        root,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{e30}");
    assert_eq!(e30["source"], "typical");
    assert!(total(&e30, "low") > 0.0 && total(&e30, "low") < total(&e30, "high"));
    let (_, e60) = call(
        app,
        "GET",
        "/v1/admin/providers/estimate?mins=60",
        root,
        &[],
        None,
    )
    .await;
    assert!((total(&e60, "high") / total(&e30, "high") - 2.0).abs() < 0.01);
    let (status, _) = call(
        app,
        "GET",
        "/v1/admin/providers/estimate?mins=0",
        root,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        app,
        "GET",
        "/v1/admin/providers/estimate?llm=nope",
        root,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A dollar rate out of range is refused; a sensible one applies at once.
    let mut settings = cat["settings"].clone();
    settings["usd_to_inr"] = json!(400.0);
    let (status, _) = call(
        app,
        "PUT",
        "/v1/admin/providers/settings",
        root,
        &[],
        Some(settings.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let hold_before = catalog::ai_hold_paise_per_min();
    settings["usd_to_inr"] = json!(180.0);
    let (status, saved) = call(
        app,
        "PUT",
        "/v1/admin/providers/settings",
        root,
        &[],
        Some(settings.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["catalog"]["rates"]["usd_to_inr"], 180.0);
    let (_, e30b) = call(
        app,
        "GET",
        "/v1/admin/providers/estimate?mins=30",
        root,
        &[],
        None,
    )
    .await;
    assert!(e30b["high"]["phone"].as_f64().unwrap() > e30["high"]["phone"].as_f64().unwrap());
    assert!(
        catalog::ai_hold_paise_per_min() > hold_before,
        "hold rate follows prices"
    );

    // A default model cannot be turned off.
    let mut off = settings.clone();
    off["enabled"] = json!({ format!("llm:{llm_default}"): false });
    let (status, err) = call(
        app,
        "PUT",
        "/v1/admin/providers/settings",
        root,
        &[],
        Some(off),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(err.to_string().contains("must stay on"), "{err}");

    // Turned-off models cannot be picked by agents.
    let mut off = settings.clone();
    off["enabled"] = json!({ "llm:glm5.3-flash": false });
    let (status, _) = call(
        app,
        "PUT",
        "/v1/admin/providers/settings",
        root,
        &[],
        Some(off),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let agent =
        |llm: &str| json!({ "name": "Desk", "prompt": "You answer questions.", "llm_model": llm });
    let (status, err) = call(
        app,
        "POST",
        "/v1/agents",
        root,
        &[],
        Some(agent("glm5.3-flash")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    let (_, opts) = call(app, "GET", "/v1/options", root, &[], None).await;
    assert!(!opts["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "glm5.3-flash"));
    assert!(opts["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "gemma4"));

    // A model in use cannot be turned off; the error names the agent.
    let (status, _) = call(
        app,
        "PUT",
        "/v1/admin/providers/settings",
        root,
        &[],
        Some(settings.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "turned back on");
    let (status, a) = call(
        app,
        "POST",
        "/v1/agents",
        root,
        &[],
        Some(agent("glm5.3-flash")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{a}");
    let mut off = settings.clone();
    off["enabled"] = json!({ "llm:glm5.3-flash": false });
    let (status, err) = call(
        app,
        "PUT",
        "/v1/admin/providers/settings",
        root,
        &[],
        Some(off),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(err.to_string().contains("Desk"), "{err}");

    // The organisation's estimate uses the agent's model and its own rates.
    let id = a["id"].as_str().unwrap();
    let (status, org) = call(
        app,
        "GET",
        &format!("/v1/estimate?mins=10&agent_id={id}"),
        root,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(org["models"]["llm"]["id"], "glm5.3-flash");
    assert_eq!(org["models"]["llm"]["label"], "GLM-5.3 Flash");
    assert!(total(&org, "low") <= total(&org, "high"));
    let (status, _) = call(app, "GET", "/v1/estimate?llm=glm5.3", root, &[], None).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "turned-off models are not estimated for orgs"
    );

    // Saved settings survive a reload of the catalog from the database.
    let reloaded = catalog::load(&h.pool).await.unwrap();
    assert_eq!(reloaded.usd_to_inr, Some(180.0));
    assert!(reloaded.updated_by.is_none(), "root key has no user name");
}
