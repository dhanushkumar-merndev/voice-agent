//! Provider keys entered in the dashboard: encrypted at rest, never
//! returned, used at once without a restart, checked for free against
//! local stand-ins for Sarvam and Plivo. Requires Docker (or
//! TEST_DATABASE_URL). Nothing reaches the real Sarvam or Plivo.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::{
    extract::Path,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use support::{call, login, start_with};

const SARVAM_KEY: &str = "sk_test_saved_key_0001";
const PLIVO_TOKEN: &str = "plivo-token-good-0001";

/// Stand-in for Sarvam's chat API and Plivo's account API on a local port.
async fn fake_providers() -> String {
    async fn chat(headers: HeaderMap) -> (StatusCode, Json<Value>) {
        let key = headers
            .get("api-subscription-key")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if key == SARVAM_KEY {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "messages empty" })),
            )
        } else {
            (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "invalid key" })),
            )
        }
    }
    async fn account(Path(id): Path<String>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
        use base64::Engine as _;
        let good = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{id}:{PLIVO_TOKEN}"))
        );
        if headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(good.as_str()) {
            (
                StatusCode::OK,
                Json(
                    json!({ "name": "Test Co", "account_type": "standard", "cash_credits": "12.50" }),
                ),
            )
        } else {
            (StatusCode::UNAUTHORIZED, Json(json!({ "error": "auth" })))
        }
    }
    let app = Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/Account/{id}/", get(account));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn key<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == name)
        .unwrap()
}

#[tokio::test]
async fn keys_are_saved_encrypted_used_at_once_and_tested_for_free() {
    use base64::Engine as _;
    let base = fake_providers().await;
    let master = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
    let llm = format!("{base}/v1");
    let h = start_with(&[
        ("SECRETS_KEY", master.as_str()),
        ("LLM_BASE_URL", llm.as_str()),
        ("PLIVO_API_BASE", base.as_str()),
        ("SARVAM_API_KEY", "sk_test_from_env_00009"),
    ])
    .await;
    let (_, body) = login(&h.app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();
    let owner = Some(owner.as_str());

    // Before: Sarvam from .env, Plivo not set.
    let (status, view) = call(&h.app, "GET", "/v1/admin/providers", owner, &[], None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["can_save"], true);
    assert_eq!(key(&view, "sarvam_api_key")["source"], "env");
    assert_eq!(key(&view, "plivo_auth_token")["set"], false);
    assert!(h.state.plivo().is_none());

    // Testing typed values before saving: a wrong key is refused, a good one works.
    let (_, r) = call(
        &h.app,
        "POST",
        "/v1/admin/providers/test",
        owner,
        &[],
        Some(json!({ "provider": "sarvam", "sarvam_api_key": "sk_wrong_key_000000" })),
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    let (_, r) = call(
        &h.app,
        "POST",
        "/v1/admin/providers/test",
        owner,
        &[],
        Some(json!({ "provider": "sarvam", "sarvam_api_key": SARVAM_KEY })),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let (_, r) = call(&h.app, "POST", "/v1/admin/providers/test", owner, &[],
        Some(json!({ "provider": "plivo", "plivo_auth_id": "MATEST", "plivo_auth_token": "nope-nope-nope" }))).await;
    assert_eq!(r["ok"], false, "{r}");
    let (_, r) = call(&h.app, "POST", "/v1/admin/providers/test", owner, &[],
        Some(json!({ "provider": "plivo", "plivo_auth_id": "MATEST", "plivo_auth_token": PLIVO_TOKEN }))).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["account"]["credit"], "12.50");

    // Save: in use at once, never returned, not stored in the clear.
    let (status, view) = call(&h.app, "PUT", "/v1/admin/providers/keys", owner, &[],
        Some(json!({ "sarvam_api_key": SARVAM_KEY, "plivo_auth_id": "MATEST", "plivo_auth_token": PLIVO_TOKEN }))).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let text = view.to_string();
    assert!(
        !text.contains(SARVAM_KEY) && !text.contains(PLIVO_TOKEN),
        "a value leaked: {text}"
    );
    assert_eq!(key(&view, "sarvam_api_key")["source"], "settings");
    assert_eq!(key(&view, "sarvam_api_key")["last4"], "0001");
    assert_eq!(key(&view, "sarvam_api_key")["updated_by"], "owner");
    assert_eq!(h.state.sarvam_key().unwrap().expose(), SARVAM_KEY);
    assert!(h.state.plivo().is_some(), "Plivo works without a restart");
    let stored: Vec<(Vec<u8>,)> = sqlx::query_as("SELECT ciphertext FROM platform_secrets")
        .fetch_all(&h.pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 3);
    for (ct,) in &stored {
        let s = String::from_utf8_lossy(ct);
        assert!(
            !s.contains("saved_key") && !s.contains("token-good"),
            "stored in the clear"
        );
    }
    // The saved key is tested when none is typed.
    let (_, r) = call(
        &h.app,
        "POST",
        "/v1/admin/providers/test",
        owner,
        &[],
        Some(json!({ "provider": "sarvam" })),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");

    // Bad values are refused before anything is saved.
    let (status, _) = call(
        &h.app,
        "PUT",
        "/v1/admin/providers/keys",
        owner,
        &[],
        Some(json!({ "sarvam_api_key": "sk_new_key_000000000", "plivo_auth_token": "has space" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(h.state.sarvam_key().unwrap().expose(), SARVAM_KEY);

    // Removing the saved Sarvam key falls back to .env; Plivo goes away.
    let (status, view) = call(
        &h.app,
        "DELETE",
        "/v1/admin/providers/keys/sarvam_api_key",
        owner,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(key(&view, "sarvam_api_key")["source"], "env");
    assert_eq!(
        h.state.sarvam_key().unwrap().expose(),
        "sk_test_from_env_00009"
    );
    call(
        &h.app,
        "DELETE",
        "/v1/admin/providers/keys/plivo_auth_token",
        owner,
        &[],
        None,
    )
    .await;
    assert!(h.state.plivo().is_none());

    // Moving the .env key into settings.
    let (_, view) = call(
        &h.app,
        "POST",
        "/v1/admin/providers/keys/from-env",
        owner,
        &[],
        None,
    )
    .await;
    assert_eq!(view["moved"], json!(["sarvam_api_key"]));
    assert_eq!(key(&view, "sarvam_api_key")["source"], "settings");

    // An organisation admin cannot see or change any of it.
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/admin/orgs",
        owner,
        &[],
        Some(json!({
            "name": "Acme", "slug": "acme",
            "admin": { "username": "acme-admin", "display_name": "A", "password": "org-pass-123" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, body) = login(&h.app, "acme-admin", "org-pass-123").await;
    let org = body["token"].as_str().unwrap().to_owned();
    for (method, uri, body) in [
        ("GET", "/v1/admin/providers", None),
        (
            "PUT",
            "/v1/admin/providers/keys",
            Some(json!({ "sarvam_api_key": "sk_evil_key_0000000" })),
        ),
        (
            "POST",
            "/v1/admin/providers/test",
            Some(json!({ "provider": "sarvam" })),
        ),
    ] {
        let (status, _) = call(&h.app, method, uri, Some(&org), &[], body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
}
