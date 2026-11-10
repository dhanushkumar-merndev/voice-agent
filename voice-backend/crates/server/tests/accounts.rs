//! Organisations, sign-in, roles and API keys against a real Postgres:
//! one organisation never sees another's data, roles and key scopes are
//! enforced, and revoking or signing out takes effect at once.
//! Requires Docker (or TEST_DATABASE_URL).

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::{path::Path, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use common::{assets::Assets, config::AdminConfig, secret::Secret, Config};
use serde_json::{json, Value};
use server::{app::build_router, bootstrap, observability, services::auth};
use sqlx::{postgres::PgPoolOptions, PgPool};
use testcontainers::{
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
    ContainerAsync, GenericImage, ImageExt,
};
use tower::ServiceExt;

const ROOT: &str = "root-key-0123456789";

async fn start_postgres() -> (ContainerAsync<GenericImage>, String) {
    let container = GenericImage::new("pgvector/pgvector", "pg16")
        .with_exposed_port(5432.tcp())
        .with_wait_for(WaitFor::message_on_stderr(
            "database system is ready to accept connections",
        ))
        .with_env_var("POSTGRES_USER", "voice")
        .with_env_var("POSTGRES_PASSWORD", "voice")
        .with_env_var("POSTGRES_DB", "voice")
        .start()
        .await
        .expect("start pgvector container (is Docker running?)");
    let port = container.get_host_port_ipv4(5432.tcp()).await.unwrap();
    (
        container,
        format!("postgres://voice:voice@127.0.0.1:{port}/voice"),
    )
}

async fn connect(url: &str) -> PgPool {
    for _ in 0..60 {
        if let Ok(pool) = PgPoolOptions::new().max_connections(4).connect(url).await {
            if sqlx::query("SELECT 1").execute(&pool).await.is_ok() {
                return pool;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("postgres did not become ready");
}

fn test_config(database_url: &str) -> Config {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let prompts = root.join("prompts").display().to_string();
    let config_dir = root.join("config").display().to_string();
    let database_url = database_url.to_owned();
    Config::from_lookup(move |key| {
        let v = match key {
            "PUBLIC_BASE_URL" => "http://localhost:8080",
            "API_KEY" => ROOT,
            "DATABASE_URL" => database_url.as_str(),
            "S3_ENDPOINT" => "http://127.0.0.1:1",
            "S3_BUCKET" => "voice",
            "S3_ACCESS_KEY" => "minio",
            "S3_SECRET_KEY" => "minio123",
            "PROMPTS_DIR" => prompts.as_str(),
            "CONFIG_DIR" => config_dir.as_str(),
            "PROVIDER_MODE" => "fake",
            "MODELS_DIR" => "/nonexistent",
            _ => return None,
        };
        Some(v.to_owned())
    })
    .unwrap()
}

/// One request. `auth` is a root key, API key or sign-in token.
async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(a) = auth {
        req = req.header("authorization", format!("Bearer {a}"));
    }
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
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn login(app: &Router, username: &str, password: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/v1/auth/login",
        None,
        &[],
        Some(json!({ "username": username, "password": password })),
    )
    .await
}

fn kb_ids(body: &Value) -> Vec<String> {
    body["knowledge_bases"]
        .as_array()
        .map(|l| {
            l.iter()
                .map(|k| k["id"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn organisations_roles_and_keys() {
    let (_container, url) = match std::env::var("TEST_DATABASE_URL") {
        Ok(url) => (None, url),
        Err(_) => {
            let (c, url) = start_postgres().await;
            (Some(c), url)
        }
    };
    let pool = connect(&url).await;
    common::db::MIGRATOR
        .run(&pool)
        .await
        .expect("migrations apply");

    // The first super admin comes from ADMIN_USERNAME / ADMIN_PASSWORD, once.
    let admin = AdminConfig {
        username: "owner".into(),
        password: Some(Secret::new("owner-pass-1")),
    };
    auth::seed_super_admin(&pool, &admin).await.unwrap();
    auth::seed_super_admin(&pool, &admin).await.unwrap();
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM users WHERE role = 'super_admin'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);

    let config = test_config(&url);
    let assets = Assets::load(&config.paths.prompts_dir, &config.paths.config_dir).unwrap();
    let state = bootstrap::build_state(
        config,
        assets,
        pool.clone(),
        observability::test_metrics_handle().unwrap(),
    )
    .await;
    let app = build_router(state);

    // --- the platform owner signs in and creates an organisation -----------
    let (status, body) = login(&app, "OWNER", "owner-pass-1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let owner = body["token"].as_str().unwrap().to_owned();
    assert!(owner.starts_with("vs_"));
    assert_eq!(body["user"]["role"], "super_admin");

    let (status, body) = call(
        &app,
        "POST",
        "/v1/admin/orgs",
        Some(&owner),
        &[],
        Some(json!({
            "name": "Acme Homes",
            "slug": "acme",
            "admin": { "username": "acme-admin", "display_name": "Asha", "password": "acme-pass-1" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let acme = body["id"].as_str().unwrap().to_owned();
    assert_eq!(body["admin"]["role"], "org_admin");

    let (status, _) = call(
        &app,
        "POST",
        "/v1/admin/orgs",
        Some(ROOT),
        &[],
        Some(json!({ "name": "Dup", "slug": "acme" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, body) = call(&app, "GET", "/v1/me", Some(&owner), &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["platform"], true);
    assert!(body["orgs"].as_array().is_some_and(|o| o.len() == 2));

    // --- each organisation sees only its own data --------------------------
    let (status, body) = login(&app, "acme-admin", "acme-pass-1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asha = body["token"].as_str().unwrap().to_owned();
    assert_eq!(body["org"]["slug"], "acme");

    let (status, acme_kb) = call(
        &app,
        "POST",
        "/v1/knowledge-bases",
        Some(&asha),
        &[],
        Some(json!({ "name": "Acme projects" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{acme_kb}");
    let acme_kb = acme_kb["id"].as_str().unwrap().to_owned();
    let (status, default_kb) = call(
        &app,
        "POST",
        "/v1/knowledge-bases",
        Some(ROOT),
        &[],
        Some(json!({ "name": "Default projects" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let default_kb = default_kb["id"].as_str().unwrap().to_owned();

    let (_, body) = call(&app, "GET", "/v1/knowledge-bases", Some(&asha), &[], None).await;
    assert_eq!(kb_ids(&body), vec![acme_kb.clone()]);
    let (_, body) = call(&app, "GET", "/v1/knowledge-bases", Some(ROOT), &[], None).await;
    assert_eq!(kb_ids(&body), vec![default_kb.clone()]);
    // The platform owner can step into an organisation.
    let (_, body) = call(
        &app,
        "GET",
        "/v1/knowledge-bases",
        Some(&owner),
        &[("x-org-id", acme.as_str())],
        None,
    )
    .await;
    assert_eq!(kb_ids(&body), vec![acme_kb.clone()]);
    // An organisation member cannot: the header is ignored for them.
    let (_, body) = call(
        &app,
        "GET",
        "/v1/knowledge-bases",
        Some(&asha),
        &[("x-org-id", "00000000-0000-0000-0000-000000000001")],
        None,
    )
    .await;
    assert_eq!(kb_ids(&body), vec![acme_kb.clone()]);
    // Another organisation's records are simply not found.
    for (method, uri) in [
        ("GET", format!("/v1/knowledge-bases/{default_kb}/documents")),
        ("DELETE", format!("/v1/knowledge-bases/{default_kb}")),
        ("GET", format!("/v1/calls/{}", uuid::Uuid::now_v7())),
    ] {
        let (status, body) = call(&app, method, &uri, Some(&asha), &[], None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {body}");
    }
    let (status, _) = call(&app, "GET", "/v1/admin/orgs", Some(&asha), &[], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, "GET", "/v1/costs", Some(&asha), &[], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // --- staff can read and call, not change settings ----------------------
    let (status, body) = call(
        &app,
        "POST",
        "/v1/users",
        Some(&asha),
        &[],
        Some(json!({
            "username": "ravi", "display_name": "Ravi", "password": "ravi-pass-1",
            "role": "staff", "phone": "+91 98765 43210"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["phone"], "+919876543210");
    let ravi_id = body["id"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &app,
        "POST",
        "/v1/users",
        Some(&asha),
        &[],
        Some(json!({ "username": "RAVI", "display_name": "x", "password": "12345678", "role": "staff" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, body) = login(&app, "ravi", "ravi-pass-1").await;
    let ravi = body["token"].as_str().unwrap().to_owned();
    let (status, _) = call(&app, "GET", "/v1/calls", Some(&ravi), &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &app,
        "POST",
        "/v1/knowledge-bases",
        Some(&ravi),
        &[],
        Some(json!({ "name": "nope" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "forbidden");

    // Deactivating someone signs them out at once.
    let (status, _) = call(
        &app,
        "PUT",
        &format!("/v1/users/{ravi_id}"),
        Some(&asha),
        &[],
        Some(json!({ "active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "GET", "/v1/calls", Some(&ravi), &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = login(&app, "ravi", "ravi-pass-1").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // --- API keys: scopes, people-only management, revocation --------------
    let (status, body) = call(
        &app,
        "POST",
        "/v1/api-keys",
        Some(&asha),
        &[],
        Some(json!({ "name": "Reports", "scopes": ["read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let key = body["key"].as_str().unwrap().to_owned();
    let key_id = body["id"].as_str().unwrap().to_owned();
    assert!(key.starts_with("vk_"));
    let (_, body) = call(&app, "GET", "/v1/api-keys", Some(&asha), &[], None).await;
    assert!(body["keys"][0].get("key").is_none(), "secret never listed");

    let (_, body) = call(&app, "GET", "/v1/knowledge-bases", Some(&key), &[], None).await;
    assert_eq!(kb_ids(&body), vec![acme_kb.clone()]);
    let (status, _) = call(
        &app,
        "POST",
        "/v1/calls",
        Some(&key),
        &[],
        Some(json!({ "to": "+919876543210", "lead_name": "x", "system_prompt": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // X-API-Key works the same as a bearer token.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/ping")
                .header("x-api-key", &key)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let (status, body) = call(
        &app,
        "POST",
        "/v1/api-keys",
        Some(&asha),
        &[],
        Some(json!({ "name": "Bad", "scopes": ["manage"] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/v1/api-keys/{key_id}"),
        Some(&asha),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, "GET", "/v1/ping", Some(&key), &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // --- suspension: read-only for the organisation, not for the owner -----
    let (status, _) = call(
        &app,
        "PUT",
        &format!("/v1/admin/orgs/{acme}"),
        Some(ROOT),
        &[],
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &app,
        "POST",
        "/v1/knowledge-bases",
        Some(&asha),
        &[],
        Some(json!({ "name": "while suspended" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _) = call(&app, "GET", "/v1/knowledge-bases", Some(&asha), &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        "PUT",
        &format!("/v1/admin/orgs/{acme}"),
        Some(&owner),
        &[],
        Some(json!({ "status": "active" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // --- passwords and sign-out --------------------------------------------
    let (status, _) = call(
        &app,
        "PUT",
        "/v1/me/password",
        Some(&asha),
        &[],
        Some(json!({ "current_password": "wrong-one", "new_password": "acme-pass-2" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "PUT",
        "/v1/me/password",
        Some(&asha),
        &[],
        Some(json!({ "current_password": "acme-pass-1", "new_password": "acme-pass-2" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, "GET", "/v1/me", Some(&asha), &[], None).await;
    assert_eq!(status, StatusCode::OK, "the session that changed it stays");
    let (status, _) = call(&app, "POST", "/v1/auth/logout", Some(&asha), &[], None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, "GET", "/v1/me", Some(&asha), &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = login(&app, "acme-admin", "acme-pass-2").await;
    assert_eq!(status, StatusCode::OK);

    // --- guessing is slowed down --------------------------------------------
    let mut statuses = Vec::new();
    for _ in 0..7 {
        statuses.push(login(&app, "owner", "not-it-123").await.0);
    }
    assert_eq!(statuses[0], StatusCode::UNAUTHORIZED);
    assert_eq!(statuses.last(), Some(&StatusCode::TOO_MANY_REQUESTS));
}
