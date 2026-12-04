//! The voice picker: the voice list in /v1/options, an agent's voice and
//! model, preview checks, and the daily sync from Sarvam's docs page (served
//! here by a local copy). Fake providers only: nothing reaches Sarvam.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::{routing::get, Router};
use serde_json::{json, Value};
use support::{call, start_with, ROOT};

const PAGE: &str = include_str!("../testdata/sarvam_tts_reference.md");

/// Serves `body` at `/convert.md` on a free local port.
async fn docs_server(body: String) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route("/convert.md", get(move || async move { body }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/convert.md")
}

async fn create_agent(app: &Router, extra: Value) -> (axum::http::StatusCode, Value) {
    let mut body = json!({ "name": "Voice test", "prompt": "You are a polite assistant." });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    call(app, "POST", "/v1/agents", Some(ROOT), &[], Some(body)).await
}

#[tokio::test]
async fn voice_picker_and_daily_sync() {
    // A docs page with one extra v4 persona Sarvam "released" today.
    let page = PAGE.replace(
        "`tarun_te_narration`",
        "`tarun_te_narration`, `meera_te_support`",
    );
    let url = docs_server(page).await;
    let h = start_with(&[("VOICE_SYNC_URL", url.as_str()), ("VOICE_SYNC", "false")]).await;

    // Options list both models with voices and a sample line per language.
    let (status, opts) = call(&h.app, "GET", "/v1/options", Some(ROOT), &[], None).await;
    assert_eq!(status, 200, "{opts}");
    let cat = opts["tts_catalog"].as_array().unwrap();
    let models: Vec<&str> = cat.iter().map(|m| m["model"].as_str().unwrap()).collect();
    assert_eq!(models, ["mira-tts", "bulbul:v4-flash", "bulbul:v3"]);
    let v4 = &cat[1];
    // Mirai's voices speak every language it supports, with neha first.
    assert_eq!(cat[0]["voices"][0]["id"], "neha");
    let zarina = v4["voices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "zarina_en_conversation")
        .unwrap();
    assert_eq!(zarina["name"], "Zarina");
    assert_eq!(zarina["languages"], json!(["en-IN"]));
    assert!(opts["voice_samples"]["ta-IN"].as_str().unwrap().len() > 10);

    // An agent's voice: the model is looked up when left out.
    let (status, a) = create_agent(
        &h.app,
        json!({ "language": "hi-IN", "voice": "aparna_hi_customer" }),
    )
    .await;
    assert_eq!(status, 201, "{a}");
    assert_eq!(a["tts_model"], "bulbul:v4-flash");
    // A v3 voice speaks every language, so it fits Auto.
    let (status, a) = create_agent(&h.app, json!({ "language": "auto", "voice": "priya" })).await;
    assert_eq!(status, 201, "{a}");
    assert_eq!(a["tts_model"], "bulbul:v3");
    // No voice: each language's own voice, no model stored.
    let (status, a) = create_agent(&h.app, json!({})).await;
    assert_eq!(status, 201, "{a}");
    assert_eq!(a["tts_model"], Value::Null);
    // Refusals: a Hindi persona for Tamil, a voice of another model, an
    // unknown voice, a model with no voice.
    for (extra, needle) in [
        (
            json!({ "language": "ta-IN", "voice": "aparna_hi_customer" }),
            "does not speak ta-IN",
        ),
        (
            json!({ "voice": "priya", "tts_model": "bulbul:v4-flash" }),
            "not a bulbul:v4-flash voice",
        ),
        (json!({ "voice": "nobody_xx" }), "unknown `voice`"),
        (json!({ "tts_model": "bulbul:v3" }), "needs `voice`"),
    ] {
        let (status, body) = create_agent(&h.app, extra.clone()).await;
        assert_eq!(status, 400, "{extra} → {body}");
        let msg = body["error"]["message"].as_str().unwrap_or_default();
        assert!(msg.contains(needle), "{extra} → {msg}");
    }

    // Preview checks the voice and language before any speech is made.
    for (body, needle) in [
        (
            json!({ "model": "bulbul:v4-flash", "voice": "aparna_hi_customer", "language": "ta-IN" }),
            "does not speak",
        ),
        (
            json!({ "model": "bulbul:v2", "voice": "anushka", "language": "hi-IN" }),
            "unknown `model`",
        ),
        (
            json!({ "model": "bulbul:v3", "voice": "priya", "language": "hi-IN", "text": "x".repeat(201) }),
            "at most 200",
        ),
    ] {
        let (status, resp) = call(
            &h.app,
            "POST",
            "/v1/voices/preview",
            Some(ROOT),
            &[],
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, 400, "{body} → {resp}");
        assert!(
            resp["error"]["message"].as_str().unwrap().contains(needle),
            "{resp}"
        );
    }

    // The new persona is unknown until the sync runs…
    let (status, _) = create_agent(&h.app, json!({ "voice": "meera_te_support" })).await;
    assert_eq!(status, 400);
    let (status, report) = call(&h.app, "POST", "/v1/admin/voices", Some(ROOT), &[], None).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(
        report["added"]["bulbul:v4-flash"],
        json!(["meera_te_support"])
    );
    assert_eq!(report["counts"]["bulbul:v3"], 37);
    // …and usable right after, without a restart.
    let (status, a) = create_agent(
        &h.app,
        json!({ "language": "te-IN", "voice": "meera_te_support" }),
    )
    .await;
    assert_eq!(status, 201, "{a}");
    assert_eq!(a["tts_model"], "bulbul:v4-flash");
    let (_, st) = call(&h.app, "GET", "/v1/admin/voices", Some(ROOT), &[], None).await;
    assert_eq!(st["last_sync"]["counts"]["bulbul:v4-flash"], 223);

    // Stored: a restart (a fresh load) offers the new voice too.
    let rows: (i64,) = sqlx::query_as("SELECT count(*) FROM tts_voice_sync")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(rows.0, 2);
}

#[tokio::test]
async fn a_broken_docs_page_keeps_the_last_good_list() {
    // Sarvam's page loses most voices (format change): refused.
    let short: String = PAGE
        .lines()
        .map(|l| {
            if l.contains("Allowed values:") {
                // Keep 60 personas of 222.
                let keep: Vec<&str> = l.split(", ").take(104).collect();
                keep.join(", ")
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let url = docs_server(short).await;
    let h = start_with(&[("VOICE_SYNC_URL", url.as_str()), ("VOICE_SYNC", "false")]).await;
    let (status, body) = call(&h.app, "POST", "/v1/admin/voices", Some(ROOT), &[], None).await;
    assert_eq!(status, 502, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("keeping the last good list"));
    let (_, opts) = call(&h.app, "GET", "/v1/options", Some(ROOT), &[], None).await;
    assert_eq!(
        opts["tts_catalog"][1]["voices"].as_array().unwrap().len(),
        222
    );
}
