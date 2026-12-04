//! Typed configuration loaded once from environment variables at startup.
//!
//! Every environment variable is read here and nowhere else. Missing or
//! malformed values are collected and reported together, so a bad `.env`
//! fails fast with one readable message. Provider credentials (Plivo,
//! Sarvam) are optional at startup so the server can boot for local work;
//! features that need them return a `provider_not_configured` error.

use std::{fmt, net::SocketAddr, path::PathBuf, str::FromStr};

use chrono_tz::Tz;

use crate::secret::Secret;

/// Deployment environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEnv {
    /// Developer machine: dev-only routes enabled, relaxed checks.
    Local,
    /// Any deployed environment (the VPS).
    Production,
}

impl FromStr for AppEnv {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "local" | "dev" | "development" => Ok(Self::Local),
            "production" | "prod" | "staging" => Ok(Self::Production),
            other => Err(format!(
                "unknown value `{other}` (expected local or production)"
            )),
        }
    }
}

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// One JSON object per line (default; for log shipping).
    Json,
    /// Human-readable, for a local terminal.
    Pretty,
}

impl FromStr for LogFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "pretty" | "text" => Ok(Self::Pretty),
            other => Err(format!("unknown value `{other}` (expected json or pretty)")),
        }
    }
}

/// Which provider implementations to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderMode {
    /// Sarvam STT, TTS and LLM (production).
    Sarvam,
    /// Deterministic fakes (local pipeline testing without API keys).
    Fake,
}

impl FromStr for ProviderMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "sarvam" => Ok(Self::Sarvam),
            "fake" => Ok(Self::Fake),
            other => Err(format!("unknown value `{other}` (expected sarvam or fake)")),
        }
    }
}

/// Audio codec requested from the TTS WebSocket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsCodec {
    /// 8 kHz WAV (PCM); we strip the header and μ-law-encode locally.
    Wav,
    /// μ-law straight from the provider (no local encoding).
    Mulaw,
}

impl TtsCodec {
    /// The provider's wire value for this codec.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Mulaw => "mulaw",
        }
    }
}

impl FromStr for TtsCodec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "wav" => Ok(Self::Wav),
            "mulaw" | "ulaw" => Ok(Self::Mulaw),
            other => Err(format!("unknown value `{other}` (expected wav or mulaw)")),
        }
    }
}

/// Which calls get their caller turns re-transcribed after the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retranscribe {
    /// Never.
    Off,
    /// Calls where the caller spoke or asked for a language other than
    /// English. Live STT handles English well; Indian languages and
    /// code-mixed speech are where it loses names and dates.
    NonEnglish,
    /// Every call.
    All,
}

impl FromStr for Retranscribe {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "off" | "false" | "0" | "no" => Ok(Self::Off),
            "non_english" | "non-english" => Ok(Self::NonEnglish),
            "all" | "true" | "1" | "yes" => Ok(Self::All),
            other => Err(format!(
                "unknown value `{other}` (expected non_english, all or off)"
            )),
        }
    }
}

/// Full application configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// `APP_ENV`.
    pub app_env: AppEnv,
    /// `BIND_ADDR`, the socket the HTTP server listens on.
    pub bind_addr: SocketAddr,
    /// `PUBLIC_BASE_URL`, the externally reachable base URL Plivo calls back.
    pub public_base_url: String,
    /// `API_KEY`, the static key required in `X-API-Key`.
    pub api_key: Secret,
    /// `SECRETS_KEY`: 32 random bytes, base64, that encrypt the provider
    /// keys saved in the dashboard. Without it keys can only come from env.
    pub secrets_key: Option<Secret>,
    /// `LOG_FORMAT`.
    pub log_format: LogFormat,
    /// `PROVIDER_MODE` (`fake` is allowed only with `APP_ENV=local`).
    pub provider_mode: ProviderMode,
    /// Database settings.
    pub database: DatabaseConfig,
    /// Object storage settings.
    pub s3: S3Config,
    /// Plivo credentials.
    pub plivo: PlivoConfig,
    /// The first super admin, created at startup when none exists.
    pub admin: AdminConfig,
    /// The CRM that places calls and receives their results.
    pub crm: CrmConfig,
    /// Sarvam STT/TTS settings.
    pub sarvam: SarvamConfig,
    /// Mirai Voice Infra TTS (the `mira-tts` model).
    pub mirai: MiraiConfig,
    /// LLM settings (Sarvam OpenAI-compatible API).
    pub llm: LlmConfig,
    /// Real-time pipeline tuning and guardrails.
    pub pipeline: PipelineConfig,
    /// Allowed calling window.
    pub call_hours: CallHoursConfig,
    /// Rate limits and shutdown timing.
    pub limits: LimitsConfig,
    /// Locations of on-disk assets.
    pub paths: PathsConfig,
    /// Delays of the fake providers (`PROVIDER_MODE=fake`).
    pub fake: FakeConfig,
    /// Fetching from the web: the daily voice list sync and website imports.
    pub web: WebConfig,
}

/// Fetching from the web.
#[derive(Debug, Clone)]
pub struct WebConfig {
    /// `VOICE_SYNC`: refresh the TTS voice list from Sarvam's public docs
    /// at startup and every day (free, no key). Off in offline setups.
    pub voice_sync: bool,
    /// `VOICE_SYNC_URL`: the page holding Sarvam's speaker list.
    pub voice_sync_url: String,
    /// `CRAWL_ALLOW_PRIVATE`: let website imports fetch private and
    /// loopback addresses. Honoured only with `APP_ENV=local` (tests).
    pub crawl_allow_private: bool,
}

/// PostgreSQL settings.
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    /// `DATABASE_URL` (contains a password, hence secret).
    pub url: Secret,
    /// `DATABASE_MAX_CONNECTIONS`.
    pub max_connections: u32,
}

/// S3-compatible storage settings (MinIO locally, Tigris or AWS S3 on the VPS).
#[derive(Debug, Clone)]
pub struct S3Config {
    /// `S3_ENDPOINT`; `None` means the AWS default endpoint for the region.
    pub endpoint: Option<String>,
    /// `S3_BUCKET`.
    pub bucket: String,
    /// `S3_ACCESS_KEY`.
    pub access_key: Secret,
    /// `S3_SECRET_KEY`.
    pub secret_key: Secret,
    /// `S3_REGION`.
    pub region: String,
    /// `S3_FORCE_PATH_STYLE` (needed for MinIO).
    pub force_path_style: bool,
}

/// Plivo credentials. All optional so the server boots without them.
#[derive(Debug, Clone)]
pub struct PlivoConfig {
    /// `PLIVO_AUTH_ID`.
    pub auth_id: Option<String>,
    /// `PLIVO_AUTH_TOKEN`, also the key for webhook signatures.
    pub auth_token: Option<Secret>,
    /// `PLIVO_FROM_NUMBER`, the caller ID for outbound calls.
    pub from_number: Option<String>,
    /// `PLIVO_API_BASE`, normally `https://api.plivo.com` (tests point it
    /// at a local fake).
    pub api_base: String,
}

/// The platform owner's first sign-in. Used only while no super admin exists.
#[derive(Debug, Clone)]
pub struct AdminConfig {
    /// `ADMIN_USERNAME` (default `admin`).
    pub username: String,
    /// `ADMIN_PASSWORD`, else `DASHBOARD_PASSWORD`. Without either, no super
    /// admin is created and only the root `API_KEY` can manage the platform.
    pub password: Option<Secret>,
}

/// The CRM's Edge Functions. Optional: without them calls run standalone.
#[derive(Debug, Clone)]
pub struct CrmConfig {
    /// `CRM_EDGE_BASE_URL`, e.g. `https://<ref>.supabase.co/functions/v1`.
    pub edge_base_url: Option<String>,
    /// `CRM_SERVICE_SECRET`, the CRM's `AI_AGENT_SERVICE_SECRET`.
    pub service_secret: Option<Secret>,
}

/// Sarvam speech settings. The same key is also used by the LLM client.
#[derive(Debug, Clone)]
pub struct SarvamConfig {
    /// `SARVAM_API_KEY`.
    pub api_key: Option<Secret>,
    /// `SARVAM_STT_URL`, the realtime streaming STT WebSocket.
    pub stt_url: String,
    /// `SARVAM_STT_MODEL`.
    pub stt_model: String,
    /// `SARVAM_TTS_URL`, the streaming TTS WebSocket.
    pub tts_url: String,
    /// `SARVAM_TTS_MODEL`, the default TTS model (overridable per language).
    pub tts_model: String,
    /// `SARVAM_TTS_CODEC`.
    pub tts_codec: TtsCodec,
    /// `RETRANSCRIBE_CALLER_TURNS` (`non_english`, `all` or `off`): after the
    /// call, re-transcribe each caller turn with the more accurate batch STT
    /// and store that as the transcript.
    pub retranscribe_caller_turns: Retranscribe,
    /// `SARVAM_STT_REST_URL`, the batch speech-to-text endpoint.
    pub stt_rest_url: String,
    /// `SARVAM_STT_REST_MODEL`, the batch STT model used for re-transcription.
    pub stt_rest_model: String,
}

/// Mirai Voice Infra settings (TTS only, model `mira-tts`).
#[derive(Debug, Clone)]
pub struct MiraiConfig {
    /// `MIRAIMINDS_API_KEYS` (the first of a comma-separated list) or `MIRAI_API_KEY`.
    pub api_key: Option<Secret>,
    /// `MIRAI_TTS_URL`, the API base (sandbox until the account goes live).
    pub base_url: String,
}

/// LLM settings.
#[derive(Debug, Clone)]
pub struct LlmConfig {
    /// `LLM_BASE_URL`, e.g. `https://api.sarvam.ai/v1`.
    pub base_url: String,
    /// `LLM_MODEL`, used on live turns.
    pub model: String,
    /// `LLM_FALLBACK_MODEL`, used when the primary misses its deadline or errors.
    pub fallback_model: String,
    /// `LLM_FALLBACK_PATH`, absolute path on the same host as `LLM_BASE_URL`.
    pub fallback_path: String,
    /// `LLM_FIRST_TOKEN_TIMEOUT_MS`.
    pub first_token_timeout_ms: u64,
    /// `LLM_HEDGE_MS`: with no first token after this long, send the same
    /// request again and use whichever answers first (cuts slow outliers);
    /// 0 disables it.
    pub hedge_ms: u64,
    /// `LLM_MAX_TOKENS_LIVE`.
    pub max_tokens_live: u32,
    /// `EXTRACT_LLM_MODEL`, used for post-call extraction and review.
    pub extract_model: String,
    /// `REVIEW_CALLS`: after each call, score it and suggest lessons for
    /// the agent's training notes.
    pub review_calls: bool,
}

impl LlmConfig {
    /// Chat completions URL for the primary model.
    pub fn primary_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    /// Chat completions URL for `model`: Sarvam's own models are on
    /// `base_url` (`/v1`), the open-weight ones (`gemma4`, `mimo-…`) on the
    /// fallback path (`/v2`).
    pub fn url_for(&self, model: &str) -> String {
        if model.starts_with("sarvam-") {
            self.primary_url()
        } else {
            self.fallback_url()
        }
    }

    /// Chat completions URL for the fallback model: `fallback_path` on the
    /// same scheme and host as `base_url`.
    pub fn fallback_url(&self) -> String {
        format!("{}{}", url_origin(&self.base_url), self.fallback_path)
    }
}

/// Real-time pipeline tuning and response-length guardrails.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// `DEFAULT_LANGUAGE`: `auto` or a BCP-47 code.
    pub default_language: String,
    /// `VAD_SILENCE_MS`: silence that ends a caller turn.
    pub vad_silence_ms: u32,
    /// `VAD_THRESHOLD`: speech probability threshold (0..1).
    pub vad_threshold: f32,
    /// `BARGE_IN_MIN_MS`: caller speech needed to interrupt the agent.
    pub barge_in_min_ms: u32,
    /// `INPUT_AGC`: raise a quiet caller's voice (up to 2x) before voice
    /// detection and speech-to-text. On by default.
    pub input_agc: bool,
    /// `BARGE_IN_VAD_THRESHOLD`: speech probability that counts towards an
    /// interruption, stricter than `VAD_THRESHOLD` so background voices and
    /// line noise don't stop the agent.
    pub barge_in_vad_threshold: f32,
    /// `BARGE_IN_TALK_MS`: clear caller speech that interrupts the agent
    /// (a "wait" or "no" interrupts after `BARGE_IN_MIN_MS`).
    pub barge_in_talk_ms: u32,
    /// `EAGER_LLM`: start the LLM on a stable partial transcript.
    pub eager_llm: bool,
    /// `SILENCE_REPROMPT_SECS`: caller silence before a re-prompt.
    pub silence_reprompt_secs: u32,
    /// `ACK_WAIT_MS`: extra silence to wait for when the caller said only
    /// "yes", "so" or "hmm", which often comes before the real answer
    /// (0 = answer at once).
    pub ack_wait_ms: u32,
    /// `LATE_REPLY_MS`: when the reply has not started this long after the
    /// caller stopped talking, a short cached "one sec" plays so the line is
    /// never silent for long (0 = off).
    pub late_reply_ms: u32,
    /// `DEFAULT_MAX_DURATION_SECS`: call length cap when the request omits it.
    pub default_max_duration_secs: u32,
    /// `MAX_SPOKEN_CHARS_PER_TURN`.
    pub max_spoken_chars_per_turn: u32,
    /// `TELEPHONY_BILLING_PULSE_SECS`: Plivo bills calls in blocks of this
    /// many seconds (30 observed); the agent wraps up inside paid blocks.
    /// 0 disables billing-aware ending.
    pub billing_pulse_secs: u32,
    /// `PULSE_WRAP_UP_SECS`: seconds kept free at the end of a block for
    /// the goodbye.
    pub pulse_wrap_up_secs: u32,
    /// `MAX_SENTENCES_PER_TURN`: sentences per reply before it is cut
    /// (1–2 word acknowledgements don't count); 0 disables the limit.
    pub max_sentences_per_turn: u32,
    /// `MAX_TTS_CHARS_PER_CALL`.
    pub max_tts_chars_per_call: u32,
    /// `PLAYOUT_LEAD_MS`: audio sent ahead of real time to Plivo. More
    /// absorbs network jitter (choppy voice); barge-in still clears it.
    pub playout_lead_ms: u32,
}

/// Window in which outbound calls may be placed.
#[derive(Debug, Clone)]
pub struct CallHoursConfig {
    /// `CALL_HOURS_ENFORCED`.
    pub enforced: bool,
    /// `CALL_HOURS_START`, first allowed hour (inclusive, 0-23).
    pub start_hour: u32,
    /// `CALL_HOURS_END`, end hour (exclusive, 1-24).
    pub end_hour: u32,
    /// `CALL_HOURS_TZ`.
    pub timezone: Tz,
}

/// Rate limits and shutdown timing.
#[derive(Debug, Clone)]
pub struct LimitsConfig {
    /// `CALLS_RATE_LIMIT_PER_MIN`: `POST /v1/calls` requests per minute.
    pub calls_per_minute: u32,
    /// `API_RATE_LIMIT_PER_MIN`: requests per minute for one sign-in or
    /// API key (a third of it may come in one burst). 0 = no limit.
    pub api_per_minute: u32,
    /// `MAX_ACTIVE_CALLS`: calls in flight on the whole platform before new
    /// ones are refused, so a full server keeps its live calls clear.
    /// 0 = no cap.
    pub max_active_calls: u32,
    /// `SHUTDOWN_GRACE_SECS`: how long active calls may run after SIGTERM.
    pub shutdown_grace_secs: u64,
    /// `CALL_ALLOWED_PREFIXES`: number prefixes the platform dials
    /// (customers and staff mobiles), e.g. `+91`. `*` allows every country.
    /// Organisations pay a flat rate per minute, so a destination outside
    /// this list would cost the platform more than it charges.
    pub allowed_prefixes: Vec<String>,
}

impl LimitsConfig {
    /// Whether `number` (E.164) may be dialled.
    pub fn may_dial(&self, number: &str) -> bool {
        self.allowed_prefixes
            .iter()
            .any(|p| p == "*" || number.starts_with(p.as_str()))
    }
}

/// Locations of on-disk assets.
#[derive(Debug, Clone)]
pub struct PathsConfig {
    /// `PROMPTS_DIR`: holds `speaking_rules.txt` and `lines/*.toml`.
    pub prompts_dir: PathBuf,
    /// `CONFIG_DIR`: holds `voices.toml` and `pricing.toml`.
    pub config_dir: PathBuf,
    /// `MODELS_DIR`: ONNX models.
    pub models_dir: PathBuf,
    /// `VAD_THREADS`: VAD worker threads.
    pub vad_threads: usize,
    /// `EMBED_THREADS`: ONNX intra-op threads for embeddings.
    pub embed_threads: usize,
}

/// How slowly the fake providers answer, so a load test with
/// `PROVIDER_MODE=fake` holds each call open as long as the real services
/// would. All zero by default (tests want fast fakes).
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeConfig {
    /// `FAKE_STT_FINAL_MS`: end of speech to final transcript.
    pub stt_final_ms: u64,
    /// `FAKE_LLM_FIRST_TOKEN_MS`: request to first token.
    pub llm_first_token_ms: u64,
    /// `FAKE_TTS_FIRST_BYTE_MS`: text to first audio.
    pub tts_first_byte_ms: u64,
    /// `FAKE_TTS_MS_PER_CHAR`: audio length per character (0 = 5 ms; real speech is about 60).
    pub tts_ms_per_char: u64,
}

/// All configuration problems found while loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub Vec<String>);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "invalid configuration:")?;
        for problem in &self.0 {
            writeln!(f, "  - {problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Loads configuration from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Loads configuration from an arbitrary key lookup (used by tests).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut env = Env {
            lookup: &lookup,
            errors: Vec::new(),
        };

        let config = Self {
            app_env: env.parse_or("APP_ENV", AppEnv::Local),
            bind_addr: env.parse_or("BIND_ADDR", SocketAddr::from(([0, 0, 0, 0], 8080))),
            public_base_url: env
                .required("PUBLIC_BASE_URL")
                .trim_end_matches('/')
                .to_owned(),
            api_key: Secret::new(env.required("API_KEY")),
            secrets_key: env.optional("SECRETS_KEY").map(Secret::new),
            log_format: env.parse_or("LOG_FORMAT", LogFormat::Json),
            provider_mode: env.parse_or("PROVIDER_MODE", ProviderMode::Sarvam),
            database: DatabaseConfig {
                url: Secret::new(env.required("DATABASE_URL")),
                max_connections: env.parse_or("DATABASE_MAX_CONNECTIONS", 20),
            },
            s3: S3Config {
                endpoint: env.optional("S3_ENDPOINT"),
                bucket: env.required("S3_BUCKET"),
                access_key: Secret::new(env.required("S3_ACCESS_KEY")),
                secret_key: Secret::new(env.required("S3_SECRET_KEY")),
                region: env.string_or("S3_REGION", "ap-south-1"),
                force_path_style: env.flag_or("S3_FORCE_PATH_STYLE", true),
            },
            plivo: PlivoConfig {
                auth_id: env.optional("PLIVO_AUTH_ID"),
                auth_token: env.optional("PLIVO_AUTH_TOKEN").map(Secret::new),
                from_number: env.optional("PLIVO_FROM_NUMBER"),
                api_base: env.string_or("PLIVO_API_BASE", "https://api.plivo.com"),
            },
            admin: AdminConfig {
                username: env
                    .string_or("ADMIN_USERNAME", "admin")
                    .to_ascii_lowercase(),
                // The dashboard's old shared password works for the first sign-in.
                password: env
                    .optional("ADMIN_PASSWORD")
                    .or_else(|| env.optional("DASHBOARD_PASSWORD"))
                    .map(Secret::new),
            },
            crm: CrmConfig {
                edge_base_url: env
                    .optional("CRM_EDGE_BASE_URL")
                    .map(|url| url.trim_end_matches('/').to_owned()),
                service_secret: env.optional("CRM_SERVICE_SECRET").map(Secret::new),
            },
            sarvam: SarvamConfig {
                api_key: env.optional("SARVAM_API_KEY").map(Secret::new),
                stt_url: env.string_or(
                    "SARVAM_STT_URL",
                    "wss://api.sarvam.ai/speech-to-text-realtime/ws",
                ),
                stt_model: env.string_or("SARVAM_STT_MODEL", "saaras:v4"),
                tts_url: env.string_or("SARVAM_TTS_URL", "wss://api.sarvam.ai/text-to-speech/ws"),
                tts_model: env.string_or("SARVAM_TTS_MODEL", "bulbul:v4-flash"),
                tts_codec: env.parse_or("SARVAM_TTS_CODEC", TtsCodec::Wav),
                retranscribe_caller_turns: env
                    .parse_or("RETRANSCRIBE_CALLER_TURNS", Retranscribe::NonEnglish),
                stt_rest_url: env.string_or(
                    "SARVAM_STT_REST_URL",
                    "https://api.sarvam.ai/speech-to-text",
                ),
                stt_rest_model: env.string_or("SARVAM_STT_REST_MODEL", "saaras:v4"),
            },
            mirai: MiraiConfig {
                api_key: env
                    .optional("MIRAIMINDS_API_KEYS")
                    .and_then(|v| {
                        v.split(',')
                            .map(str::trim)
                            .find(|k| !k.is_empty())
                            .map(str::to_owned)
                    })
                    .or_else(|| env.optional("MIRAI_API_KEY"))
                    .map(Secret::new),
                base_url: env
                    .string_or("MIRAI_TTS_URL", "https://sandbox.voice.miraiminds.co")
                    .trim_end_matches('/')
                    .to_owned(),
            },
            llm: LlmConfig {
                base_url: env
                    .string_or("LLM_BASE_URL", "https://api.sarvam.ai/v1")
                    .trim_end_matches('/')
                    .to_owned(),
                model: env.string_or("LLM_MODEL", "sarvam-105b-conversations"),
                fallback_model: env.string_or("LLM_FALLBACK_MODEL", "gemma4"),
                fallback_path: env.string_or("LLM_FALLBACK_PATH", "/v2/chat/completions"),
                first_token_timeout_ms: env.parse_or("LLM_FIRST_TOKEN_TIMEOUT_MS", 1500),
                hedge_ms: env.parse_or("LLM_HEDGE_MS", 600),
                max_tokens_live: env.parse_or("LLM_MAX_TOKENS_LIVE", 200),
                extract_model: env.string_or("EXTRACT_LLM_MODEL", "sarvam-105b"),
                review_calls: env.parse_or("REVIEW_CALLS", true),
            },
            pipeline: PipelineConfig {
                default_language: env.string_or("DEFAULT_LANGUAGE", "auto"),
                vad_silence_ms: env.parse_or("VAD_SILENCE_MS", 450),
                vad_threshold: env.parse_or("VAD_THRESHOLD", 0.5),
                barge_in_min_ms: env.parse_or("BARGE_IN_MIN_MS", 500),
                barge_in_vad_threshold: env.parse_or("BARGE_IN_VAD_THRESHOLD", 0.7),
                barge_in_talk_ms: env.parse_or("BARGE_IN_TALK_MS", 2000),
                eager_llm: env.flag_or("EAGER_LLM", false),
                input_agc: env.flag_or("INPUT_AGC", true),
                silence_reprompt_secs: env.parse_or("SILENCE_REPROMPT_SECS", 5),
                ack_wait_ms: env.parse_or("ACK_WAIT_MS", 800),
                late_reply_ms: env.parse_or("LATE_REPLY_MS", 2000),
                default_max_duration_secs: env.parse_or("DEFAULT_MAX_DURATION_SECS", 300),
                max_spoken_chars_per_turn: env.parse_or("MAX_SPOKEN_CHARS_PER_TURN", 220),
                max_sentences_per_turn: env.parse_or("MAX_SENTENCES_PER_TURN", 3),
                billing_pulse_secs: env.parse_or("TELEPHONY_BILLING_PULSE_SECS", 30),
                pulse_wrap_up_secs: env.parse_or("PULSE_WRAP_UP_SECS", 5),
                playout_lead_ms: env.parse_or("PLAYOUT_LEAD_MS", 400),
                max_tts_chars_per_call: env.parse_or("MAX_TTS_CHARS_PER_CALL", 4000),
            },
            call_hours: CallHoursConfig {
                enforced: env.flag_or("CALL_HOURS_ENFORCED", true),
                start_hour: env.parse_or("CALL_HOURS_START", 9),
                end_hour: env.parse_or("CALL_HOURS_END", 21),
                timezone: env.parse_or("CALL_HOURS_TZ", chrono_tz::Asia::Kolkata),
            },
            limits: LimitsConfig {
                calls_per_minute: env.parse_or("CALLS_RATE_LIMIT_PER_MIN", 30),
                api_per_minute: env.parse_or("API_RATE_LIMIT_PER_MIN", 900),
                max_active_calls: env.parse_or("MAX_ACTIVE_CALLS", 0),
                shutdown_grace_secs: env.parse_or("SHUTDOWN_GRACE_SECS", 120),
                allowed_prefixes: env
                    .string_or("CALL_ALLOWED_PREFIXES", "+91")
                    .split(',')
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .collect(),
            },
            paths: PathsConfig {
                prompts_dir: PathBuf::from(env.string_or("PROMPTS_DIR", "prompts")),
                config_dir: PathBuf::from(env.string_or("CONFIG_DIR", "config")),
                models_dir: PathBuf::from(env.string_or("MODELS_DIR", "models")),
                // One VAD worker per core: the stress test showed 4 workers capping
                // a 16-core server at about 2,000 calls with CPU to spare.
                vad_threads: env.parse_or("VAD_THREADS", default_threads(32)),
                embed_threads: env.parse_or("EMBED_THREADS", default_threads(2)),
            },
            web: WebConfig {
                voice_sync: env.flag_or("VOICE_SYNC", true),
                voice_sync_url: env.string_or(
                    "VOICE_SYNC_URL",
                    "https://docs.sarvam.ai/api-reference-docs/text-to-speech/convert.md",
                ),
                crawl_allow_private: env.flag_or("CRAWL_ALLOW_PRIVATE", false),
            },
            fake: FakeConfig {
                stt_final_ms: env.parse_or("FAKE_STT_FINAL_MS", 0),
                llm_first_token_ms: env.parse_or("FAKE_LLM_FIRST_TOKEN_MS", 0),
                tts_first_byte_ms: env.parse_or("FAKE_TTS_FIRST_BYTE_MS", 0),
                tts_ms_per_char: env.parse_or("FAKE_TTS_MS_PER_CHAR", 0),
            },
        };

        let mut errors = env.errors;
        errors.extend(config.validate());
        if errors.is_empty() {
            Ok(config)
        } else {
            Err(ConfigError(errors))
        }
    }

    /// `true` when running on a developer machine.
    pub fn is_local(&self) -> bool {
        self.app_env == AppEnv::Local
    }

    /// Whether website imports may fetch private addresses (local only).
    pub fn crawl_private_ok(&self) -> bool {
        self.is_local() && self.web.crawl_allow_private
    }

    /// WebSocket base URL derived from `PUBLIC_BASE_URL` (`https` → `wss`).
    pub fn public_ws_base_url(&self) -> String {
        if let Some(rest) = self.public_base_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.public_base_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.public_base_url.clone()
        }
    }

    /// Cross-field and range checks. Returns a list of problems.
    fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let p = &self.pipeline;

        if !(self.public_base_url.starts_with("http://")
            || self.public_base_url.starts_with("https://"))
        {
            problems.push("PUBLIC_BASE_URL must start with http:// or https://".to_owned());
        }
        if p.vad_threshold.is_nan() || p.vad_threshold <= 0.0 || p.vad_threshold >= 1.0 {
            problems.push("VAD_THRESHOLD must be between 0 and 1 (exclusive)".to_owned());
        }
        if p.barge_in_vad_threshold.is_nan()
            || p.barge_in_vad_threshold <= 0.0
            || p.barge_in_vad_threshold >= 1.0
        {
            problems.push("BARGE_IN_VAD_THRESHOLD must be between 0 and 1 (exclusive)".to_owned());
        }
        if !(100..=3000).contains(&p.vad_silence_ms) {
            problems.push("VAD_SILENCE_MS must be between 100 and 3000".to_owned());
        }
        if p.ack_wait_ms > 6000 {
            problems.push("ACK_WAIT_MS must be at most 6000".to_owned());
        }
        if p.late_reply_ms > 10_000 {
            problems.push("LATE_REPLY_MS must be at most 10000".to_owned());
        }
        if !(40..=2000).contains(&p.playout_lead_ms) {
            problems.push("PLAYOUT_LEAD_MS must be between 40 and 2000".to_owned());
        }
        if p.default_language != "auto" && !looks_like_bcp47(&p.default_language) {
            problems.push("DEFAULT_LANGUAGE must be `auto` or a BCP-47 code like hi-IN".to_owned());
        }
        if p.max_spoken_chars_per_turn == 0 || p.max_tts_chars_per_call == 0 {
            problems.push(
                "MAX_SPOKEN_CHARS_PER_TURN and MAX_TTS_CHARS_PER_CALL must be > 0".to_owned(),
            );
        }
        if !(10..=3600).contains(&p.default_max_duration_secs) {
            problems.push("DEFAULT_MAX_DURATION_SECS must be between 10 and 3600".to_owned());
        }
        let h = &self.call_hours;
        if h.start_hour > 23 || h.end_hour > 24 || h.start_hour >= h.end_hour {
            problems.push("CALL_HOURS_START/END must satisfy 0 <= start < end <= 24".to_owned());
        }
        if !self.llm.fallback_path.starts_with('/') {
            problems.push("LLM_FALLBACK_PATH must start with `/`".to_owned());
        }
        if self.llm.max_tokens_live == 0 {
            problems.push("LLM_MAX_TOKENS_LIVE must be > 0".to_owned());
        }
        if self.limits.calls_per_minute == 0 {
            problems.push("CALLS_RATE_LIMIT_PER_MIN must be > 0".to_owned());
        }
        let prefix_ok = |p: &String| {
            p == "*"
                || (p.len() >= 2
                    && p.starts_with('+')
                    && p[1..].chars().all(|c| c.is_ascii_digit()))
        };
        if self.limits.allowed_prefixes.is_empty()
            || !self.limits.allowed_prefixes.iter().all(prefix_ok)
        {
            problems.push(
                "CALL_ALLOWED_PREFIXES must list prefixes like +91 (comma separated), or *"
                    .to_owned(),
            );
        }
        if self.app_env == AppEnv::Production {
            if self.api_key.expose() == "change-me" || self.api_key.expose().len() < 16 {
                problems.push(
                    "API_KEY must be at least 16 characters and not `change-me` in production"
                        .to_owned(),
                );
            }
            if !self.public_base_url.starts_with("https://") {
                problems.push("PUBLIC_BASE_URL must use https:// in production".to_owned());
            }
            if self.provider_mode == ProviderMode::Fake {
                problems.push("PROVIDER_MODE=fake is only allowed with APP_ENV=local".to_owned());
            }
        }
        problems
    }
}

fn default_threads(max: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, max)
}

/// Returns `scheme://host[:port]` of a URL (everything before the path).
fn url_origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    match url[after_scheme..].find('/') {
        Some(slash) => &url[..after_scheme + slash],
        None => url,
    }
}

/// Loose shape check for codes like `hi-IN` or `kok-IN`.
fn looks_like_bcp47(code: &str) -> bool {
    let mut parts = code.split('-');
    let lang_ok = parts
        .next()
        .is_some_and(|l| (2..=3).contains(&l.len()) && l.chars().all(|c| c.is_ascii_lowercase()));
    let region_ok = parts
        .next()
        .is_some_and(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase()));
    lang_ok && region_ok && parts.next().is_none()
}

/// Reads variables through a lookup and records problems instead of failing
/// on the first one.
struct Env<'a> {
    lookup: &'a dyn Fn(&str) -> Option<String>,
    errors: Vec<String>,
}

impl Env<'_> {
    fn optional(&self, key: &str) -> Option<String> {
        (self.lookup)(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    fn required(&mut self, key: &str) -> String {
        match self.optional(key) {
            Some(v) => v,
            None => {
                self.errors.push(format!("{key} is required"));
                String::new()
            }
        }
    }

    fn string_or(&self, key: &str, default: &str) -> String {
        self.optional(key).unwrap_or_else(|| default.to_owned())
    }

    fn parse_or<T>(&mut self, key: &str, default: T) -> T
    where
        T: FromStr,
        T::Err: fmt::Display,
    {
        match self.optional(key) {
            None => default,
            Some(raw) => match raw.parse::<T>() {
                Ok(v) => v,
                Err(e) => {
                    self.errors
                        .push(format!("{key}: invalid value `{raw}`: {e}"));
                    default
                }
            },
        }
    }

    fn flag_or(&mut self, key: &str, default: bool) -> bool {
        match self.optional(key).map(|v| v.to_ascii_lowercase()) {
            None => default,
            Some(v) => match v.as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => {
                    self.errors
                        .push(format!("{key}: expected true or false, got `{v}`"));
                    default
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn base_env() -> HashMap<&'static str, &'static str> {
        HashMap::from([
            ("PUBLIC_BASE_URL", "https://voice.example.com/"),
            ("API_KEY", "change-me"),
            (
                "DATABASE_URL",
                "postgres://voice:voice@localhost:5432/voice",
            ),
            ("S3_BUCKET", "voice"),
            ("S3_ACCESS_KEY", "minio"),
            ("S3_SECRET_KEY", "minio123"),
        ])
    }

    fn load(env: &HashMap<&'static str, &'static str>) -> Result<Config, ConfigError> {
        Config::from_lookup(|k| env.get(k).map(|v| (*v).to_owned()))
    }

    #[test]
    fn defaults_apply() {
        let cfg = load(&base_env()).unwrap();
        assert_eq!(cfg.app_env, AppEnv::Local);
        assert_eq!(cfg.public_base_url, "https://voice.example.com");
        assert_eq!(cfg.pipeline.vad_silence_ms, 450);
        assert_eq!(cfg.pipeline.playout_lead_ms, 400);
        assert_eq!(cfg.llm.hedge_ms, 600);
        assert_eq!(cfg.llm.max_tokens_live, 200);
        assert_eq!(cfg.pipeline.max_spoken_chars_per_turn, 220);
        assert_eq!(cfg.pipeline.barge_in_talk_ms, 2000);
        assert_eq!(cfg.pipeline.ack_wait_ms, 800);
        assert_eq!(cfg.pipeline.late_reply_ms, 2000);
        assert_eq!(cfg.pipeline.max_sentences_per_turn, 3);
        assert_eq!(cfg.sarvam.stt_model, "saaras:v4");
        assert_eq!(cfg.sarvam.tts_codec, TtsCodec::Wav);
        assert_eq!(
            cfg.sarvam.retranscribe_caller_turns,
            Retranscribe::NonEnglish
        );
        assert_eq!(cfg.sarvam.stt_rest_model, "saaras:v4");
        assert_eq!(cfg.call_hours.timezone, chrono_tz::Asia::Kolkata);
        assert!(cfg.plivo.auth_token.is_none());
    }

    #[test]
    fn missing_required_values_are_all_reported() {
        let err = load(&HashMap::new()).unwrap_err();
        for key in ["PUBLIC_BASE_URL", "API_KEY", "DATABASE_URL", "S3_BUCKET"] {
            assert!(
                err.0.iter().any(|e| e.contains(key)),
                "missing {key} in {err}"
            );
        }
    }

    #[test]
    fn invalid_values_are_reported_without_echoing_secrets() {
        let mut env = base_env();
        env.insert("VAD_THRESHOLD", "1.5");
        env.insert("EAGER_LLM", "maybe");
        env.insert("VAD_SILENCE_MS", "fast");
        let err = load(&env).unwrap_err().to_string();
        assert!(err.contains("VAD_THRESHOLD"));
        assert!(err.contains("EAGER_LLM"));
        assert!(err.contains("VAD_SILENCE_MS"));
        assert!(!err.contains("minio123"));
    }

    #[test]
    fn production_rejects_default_api_key_and_http() {
        let mut env = base_env();
        env.insert("APP_ENV", "production");
        env.insert("PUBLIC_BASE_URL", "http://voice.example.com");
        let err = load(&env).unwrap_err().to_string();
        assert!(err.contains("API_KEY"));
        assert!(err.contains("https://"));
    }

    #[test]
    fn llm_urls() {
        let cfg = load(&base_env()).unwrap();
        assert_eq!(
            cfg.llm.primary_url(),
            "https://api.sarvam.ai/v1/chat/completions"
        );
        assert_eq!(
            cfg.llm.fallback_url(),
            "https://api.sarvam.ai/v2/chat/completions"
        );
    }

    #[test]
    fn ws_base_url() {
        let cfg = load(&base_env()).unwrap();
        assert_eq!(cfg.public_ws_base_url(), "wss://voice.example.com");
    }

    #[test]
    fn origin_and_bcp47_helpers() {
        assert_eq!(
            url_origin("https://api.sarvam.ai/v1"),
            "https://api.sarvam.ai"
        );
        assert_eq!(url_origin("http://localhost:8080"), "http://localhost:8080");
        assert!(looks_like_bcp47("hi-IN"));
        assert!(looks_like_bcp47("kok-IN"));
        assert!(!looks_like_bcp47("hindi"));
        assert!(!looks_like_bcp47("hi-in"));
    }
}
