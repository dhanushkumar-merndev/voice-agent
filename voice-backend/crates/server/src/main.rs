//! `voice-server` entry point: loads config, connects to Postgres and object
//! storage, runs migrations and serves HTTP until shutdown.

use std::time::Duration;

use anyhow::Context;
use common::{assets::Assets, storage::Storage, Config};
use mimalloc::MiMalloc;
use server::{app::build_router, bootstrap, observability};
use tokio::net::TcpListener;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

/// How long to wait for the database at startup (container may still be booting).
const DB_STARTUP_WAIT: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Finds the shared ../.env (dotenvy searches parent folders). A missing
    // file is fine: production passes real environment variables.
    let _ = dotenvy::dotenv();
    // Several crates pull in rustls; pick one crypto provider for the process.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let config = Config::from_env()?;
    observability::init_tracing(config.log_format);
    let metrics = observability::install_metrics().context("installing metrics recorder")?;
    observability::install_panic_hook();
    observability::spawn_metrics_upkeep(metrics.clone());

    let assets = Assets::load(&config.paths.prompts_dir, &config.paths.config_dir)
        .context("loading prompts and config assets")?;
    if let Err(e) = server::services::secrets::Vault::new(config.secrets_key.as_ref()) {
        anyhow::bail!(e);
    }

    let db = common::db::connect_with_retry(&config.database, DB_STARTUP_WAIT)
        .await
        .context("connecting to database")?;
    common::db::MIGRATOR
        .run(&db)
        .await
        .context("running database migrations")?;
    server::services::auth::seed_super_admin(&db, &config.admin)
        .await
        .context("creating the first super admin")?;

    let storage = Storage::new(&config.s3);
    if config.is_local() {
        if let Err(e) = storage.ensure_bucket().await {
            tracing::warn!(error = %e, bucket = storage.bucket(), "could not create local bucket");
        }
    }
    if let Err(e) = storage.ping().await {
        tracing::warn!(error = %e, bucket = storage.bucket(), "object storage not reachable yet");
    }

    let grace = Duration::from_secs(config.limits.shutdown_grace_secs);
    let addr = config.bind_addr;
    let state = bootstrap::build_state(config, assets, db, metrics).await;
    check_saved_keys(&state).await?;
    warn_missing_providers(&state);
    bootstrap::spawn_housekeeping(&state);

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    tracing::info!(
        %addr,
        env = ?state.config.app_env,
        providers = ?state.config.provider_mode,
        vad = state.vad.is_some(),
        knowledge_base = state.kb.available(),
        plivo = state.plivo().is_some(),
        public_base_url = %state.config.public_base_url,
        "voice-server listening"
    );

    let shutdown = state.lifecycle.clone().drain_on_signal(grace);
    // With the connection's address, for limits per address.
    let app = build_router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .context("http server")?;

    tracing::info!("shutdown complete");
    Ok(())
}

/// Saved keys that cannot be opened mean SECRETS_KEY changed or is missing.
/// Production refuses to start; elsewhere it is logged.
async fn check_saved_keys(state: &server::state::AppState) -> anyhow::Result<()> {
    let status = server::services::secrets::status(&state.db, &state.vault)
        .await
        .context("reading saved provider keys")?;
    let unreadable: Vec<&str> = status
        .iter()
        .filter(|s| !s.readable)
        .map(|s| s.name.as_str())
        .collect();
    if unreadable.is_empty() {
        return Ok(());
    }
    let msg = format!(
        "saved provider keys cannot be opened ({}); SECRETS_KEY is missing or not the one they were saved with",
        unreadable.join(", ")
    );
    if state.config.app_env == common::config::AppEnv::Production {
        anyhow::bail!(msg);
    }
    tracing::error!("{msg}");
    Ok(())
}

/// Logs which provider features are unavailable because keys are missing.
fn warn_missing_providers(state: &server::state::AppState) {
    let keys = state.live.keys();
    if keys.plivo_id.is_none() || keys.plivo_token.is_none() {
        tracing::warn!("Plivo keys not set (dashboard or .env): real calls disabled");
    }
    if keys.sarvam.is_none() && state.config.provider_mode == common::config::ProviderMode::Sarvam {
        tracing::warn!("Sarvam key not set (dashboard or .env): STT, TTS and LLM disabled");
    }
}
