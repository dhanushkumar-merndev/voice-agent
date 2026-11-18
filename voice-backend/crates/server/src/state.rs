//! Shared application state handed to every handler.

use std::sync::Arc;

use common::{assets::Assets, storage::Storage, Config};
use governor::{clock::DefaultClock, state::InMemoryState, state::NotKeyed, RateLimiter};
use kb::KbService;
use metrics_exporter_prometheus::PrometheusHandle;
use pipeline::{vad::VadPool, PipelineSettings};
use providers::{llm::LlmProvider, stt::SttProvider, tts::TtsProvider};
use sqlx::PgPool;
use telephony::PlivoClient;

use crate::{
    lifecycle::Lifecycle,
    services::{auth::SharedAuth, booking::Booking, lines::LineCache, registry::CallRegistry},
};

/// Direct (unkeyed) rate limiter.
pub type Limiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;
/// Rate limiter with one bucket per organisation.
pub type OrgLimiter = governor::DefaultKeyedRateLimiter<common::ids::TenantId>;

/// STT, TTS and LLM implementations chosen by `PROVIDER_MODE`.
#[derive(Clone)]
pub struct Providers {
    /// Speech-to-text.
    pub stt: Arc<dyn SttProvider>,
    /// Text-to-speech.
    pub tts: Arc<dyn TtsProvider>,
    /// Chat completions.
    pub llm: Arc<dyn LlmProvider>,
    /// `false` when credentials are missing (calls are refused).
    pub configured: bool,
}

/// Application state. Cheap to clone: every field is a handle.
#[derive(Clone)]
pub struct AppState {
    /// Loaded configuration.
    pub config: Arc<Config>,
    /// Prompts, fixed lines, voice map and pricing.
    pub assets: Arc<Assets>,
    /// Database pool.
    pub db: PgPool,
    /// Object storage.
    pub storage: Storage,
    /// Renders `/metrics`.
    pub metrics: PrometheusHandle,
    /// Draining flag and active-call accounting.
    pub lifecycle: Lifecycle,
    /// Shared HTTP client (pooled, keep-alive).
    pub http: reqwest::Client,
    /// Provider keys and the clients built from them; they can change
    /// while the server runs (see [`crate::services::live`]).
    pub live: Arc<crate::services::live::Live>,
    /// Seals and opens provider keys saved in the dashboard.
    pub vault: Arc<crate::services::secrets::Vault>,
    /// VAD worker pool, when the model is available.
    pub vad: Option<Arc<VadPool>>,
    /// Knowledge base.
    pub kb: KbService,
    /// Calls in flight.
    pub calls: Arc<CallRegistry>,
    /// Cached audio for greetings and fixed lines.
    pub lines: Arc<LineCache>,
    /// Pipeline tunables.
    pub pipeline: Arc<PipelineSettings>,
    /// Rate limit for placing calls, per organisation.
    pub call_limiter: Arc<OrgLimiter>,
    /// Rate limit, per organisation, for requests that cost the platform
    /// provider money but are not charged to the organisation: spoken
    /// previews, AI prompt edits and manual call reviews.
    pub spend_limiter: Arc<OrgLimiter>,
    /// Request limits per address, per sign-in or key, and per caller.
    pub limits: Arc<crate::services::ratelimit::RateLimits>,
    /// Dashboard statistics, kept for a few seconds per organisation,
    /// range and kind of viewer.
    pub stats_cache: moka::sync::Cache<(common::ids::TenantId, i64, bool), serde_json::Value>,
    /// Sign-in, API keys and organisation lookups.
    pub auth: SharedAuth,
    /// Appointment slots (`config/booking.toml`); `None` if it is invalid.
    pub booking: Option<Arc<Booking>>,
    /// Staff presence and screen offers.
    pub desk: Arc<crate::services::desk::Desk>,
    /// Organisations' recorded lines.
    pub recordings: Arc<crate::services::recordings::Recordings>,
    /// TTS voices offered in the voice picker (file + daily sync).
    pub voices: Arc<crate::services::voice_sync::LiveCatalog>,
}

impl AppState {
    /// STT, TTS and LLM in use now.
    pub fn providers(&self) -> Providers {
        self.live.providers()
    }

    /// The Plivo client, when both Plivo keys are set.
    pub fn plivo(&self) -> Option<PlivoClient> {
        self.live.plivo()
    }

    /// Provider prices in use (pricing.toml with the admin's changes).
    pub fn pricing(&self) -> Arc<common::assets::Pricing> {
        self.live.catalog().pricing.clone()
    }

    /// Prices and models in use.
    pub fn catalog(&self) -> Arc<crate::services::catalog::Catalog> {
        self.live.catalog()
    }

    /// The Sarvam key in use, if any.
    pub fn sarvam_key(&self) -> Option<common::secret::Secret> {
        self.live.keys().sarvam
    }

    /// Reads the saved keys again and swaps in new clients.
    pub async fn reload_keys(&self) -> Result<(), common::AppError> {
        let saved = crate::services::secrets::load(&self.db, &self.vault).await?;
        let keys = crate::services::live::Keys::resolve(&self.config, &saved);
        self.live.apply(&self.config, &self.http, keys);
        Ok(())
    }
}
