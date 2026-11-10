//! Shared harness for the integration tests: a Postgres container (or
//! TEST_DATABASE_URL), the app with fake providers, and request helpers.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs, dead_code)]

use std::{path::Path, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use common::{assets::Assets, config::AdminConfig, secret::Secret, Config};
use serde_json::{json, Value};
use server::{app::build_router, bootstrap, observability, services::auth, state::AppState};
use sqlx::{postgres::PgPoolOptions, PgPool};
use testcontainers::{
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
    ContainerAsync, GenericImage, ImageExt,
};
use tower::ServiceExt;

pub const ROOT: &str = "root-key-0123456789";

pub async fn start_postgres() -> (ContainerAsync<GenericImage>, String) {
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

pub async fn connect(url: &str) -> PgPool {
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

pub fn test_config(database_url: &str) -> Config {
    test_config_with(database_url, &[])
}

/// [`test_config`] plus extra variables (they win).
pub fn test_config_with(database_url: &str, extra: &[(&str, &str)]) -> Config {
    let extra: Vec<(String, String)> = extra
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let prompts = root.join("prompts").display().to_string();
    let config_dir = root.join("config").display().to_string();
    let database_url = database_url.to_owned();
    Config::from_lookup(move |key| {
        if let Some((_, v)) = extra.iter().find(|(k, _)| k == key) {
            return Some(v.clone());
        }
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
pub async fn call(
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

pub async fn login(app: &Router, username: &str, password: &str) -> (StatusCode, Value) {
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

/// Like [`call`], returning the body as text (CSV downloads).
pub async fn call_text(app: &Router, uri: &str, auth: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .uri(uri)
        .header("authorization", format!("Bearer {auth}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// A running app on a migrated database with the super admin `owner`
/// (password `owner-pass-1`). Keep the container alive for the test.
pub struct Harness {
    pub container: Option<ContainerAsync<GenericImage>>,
    pub pool: PgPool,
    pub state: AppState,
    pub app: Router,
}

pub async fn start() -> Harness {
    start_with(&[]).await
}

/// [`start`] with extra configuration variables.
pub async fn start_with(extra: &[(&str, &str)]) -> Harness {
    let (container, url) = match std::env::var("TEST_DATABASE_URL") {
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
    auth::seed_super_admin(&pool, &owner_config())
        .await
        .unwrap();
    let config = test_config_with(&url, extra);
    let assets = Assets::load(&config.paths.prompts_dir, &config.paths.config_dir).unwrap();
    let state = bootstrap::build_state(
        config,
        assets,
        pool.clone(),
        observability::test_metrics_handle().unwrap(),
    )
    .await;
    let app = build_router(state.clone());
    Harness {
        container,
        pool,
        state,
        app,
    }
}

pub fn owner_config() -> AdminConfig {
    AdminConfig {
        username: "owner".into(),
        password: Some(Secret::new("owner-pass-1")),
    }
}
