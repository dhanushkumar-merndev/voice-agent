//! Provider prices and the STT / LLM / TTS models agents may use, editable
//! by the platform admin while the server runs.
//!
//! `config/pricing.toml` gives the defaults. The admin's changes live in
//! `platform_settings` under `providers` and win field by field. New prices
//! apply to calls from then on; a call's cost is fixed when it ends.

use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicI64, Ordering},
};

use common::{
    assets::{LlmRate, Pricing, TokenUsage, TtsRate},
    AppError, Config,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

/// Plivo's per-minute rate to Indian mobiles in USD (Plivo's price page).
pub const DEFAULT_PLIVO_USD_PER_MIN: f64 = 0.00475;

/// Real cost of a busy AI minute with the default models, in paise, for
/// holding money before a call starts. Kept in step with the catalog by
/// [`Catalog::publish_hold_rate`].
static AI_HOLD_PAISE_PER_MIN: AtomicI64 = AtomicI64::new(100);

/// The current hold rate for AI minutes (paise per minute).
pub fn ai_hold_paise_per_min() -> i64 {
    AI_HOLD_PAISE_PER_MIN.load(Ordering::Relaxed)
}

/// Fewest real calls before estimates use them instead of typical figures.
pub const MIN_CALLS_FOR_ESTIMATE: usize = 10;

/// The three kinds of model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Speech-to-text.
    Stt,
    /// The AI that writes replies.
    Llm,
    /// Text-to-speech.
    Tts,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Stt => "stt",
            Self::Llm => "llm",
            Self::Tts => "tts",
        }
    }
}

/// Models known to the code: label, a short note, and whether they are on
/// before the admin chooses. Others in `pricing.toml` are on; models the
/// admin adds are on.
struct Seed {
    kind: Kind,
    id: &'static str,
    label: &'static str,
    note: &'static str,
    on: bool,
}

const SEED: &[Seed] = &[
    Seed {
        kind: Kind::Stt,
        id: "saaras:v4",
        label: "Saaras v4",
        note: "Latest; Indian languages and English, code-mixed speech.",
        on: true,
    },
    Seed {
        kind: Kind::Stt,
        id: "saaras:v3",
        label: "Saaras v3",
        note: "Previous version.",
        on: false,
    },
    Seed {
        kind: Kind::Llm,
        id: "sarvam-105b-conversations",
        label: "Sarvam 105B Chat",
        note: "Made for voice agents; 32K context.",
        on: true,
    },
    Seed {
        kind: Kind::Llm,
        id: "sarvam-105b",
        label: "Sarvam 105B",
        note: "128K context, more reasoning; used after calls.",
        on: true,
    },
    Seed {
        kind: Kind::Llm,
        id: "gemma4",
        label: "Gemma 4 31B",
        note: "Open model; the backup when the main one is slow.",
        on: true,
    },
    Seed {
        kind: Kind::Llm,
        id: "glm5.3-flash",
        label: "GLM-5.3 Flash",
        note: "Fast and low cost.",
        on: true,
    },
    Seed {
        kind: Kind::Llm,
        id: "glm5.3",
        label: "GLM-5.3",
        note: "Large model; about 10x the cost.",
        on: false,
    },
    Seed {
        kind: Kind::Llm,
        id: "deepseekv4.1-flash-1017",
        label: "DeepSeek V4.1 Flash",
        note: "Low cost.",
        on: false,
    },
    Seed {
        kind: Kind::Llm,
        id: "deepseekv4.1-flash-1017-interactive",
        label: "DeepSeek V4.1 Flash Interactive",
        note: "Faster replies than Flash.",
        on: false,
    },
    Seed {
        kind: Kind::Tts,
        id: "bulbul:v4-flash",
        label: "Bulbul v4 Flash",
        note: "Default voices; fast and low cost.",
        on: true,
    },
    Seed {
        kind: Kind::Tts,
        id: "bulbul:v3",
        label: "Bulbul v3",
        note: "Every voice speaks every language.",
        on: true,
    },
    Seed {
        kind: Kind::Tts,
        id: "mira-tts",
        label: "Mirai TTS",
        note: "Default voice (neha) for 9 languages; Sarvam speaks if Mirai fails.",
        on: true,
    },
];

/// The admin's changes (`platform_settings` key `providers`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// ₹ per US dollar for Plivo's charges.
    #[serde(default)]
    pub usd_to_inr: Option<f64>,
    /// Plivo's per-minute rate in USD (for estimates only; real charges
    /// come from each call's record).
    #[serde(default)]
    pub plivo_usd_per_min: Option<f64>,
    /// Number rent per number per month, ₹.
    #[serde(default)]
    pub number_rental_inr_per_month: Option<f64>,
    /// GST %, on provider costs.
    #[serde(default)]
    pub gst_percent: Option<f64>,
    /// STT ₹ per minute (all STT models).
    #[serde(default)]
    pub stt_inr_per_minute: Option<f64>,
    /// LLM prices, replacing or adding to the file's.
    #[serde(default)]
    pub llm: BTreeMap<String, LlmRate>,
    /// TTS ₹ per 1,000 characters, replacing the file's.
    #[serde(default)]
    pub tts: BTreeMap<String, f64>,
    /// STT models added by the admin.
    #[serde(default)]
    pub stt_models: Vec<String>,
    /// On/off per model, keyed `kind:id`.
    #[serde(default)]
    pub enabled: BTreeMap<String, bool>,
    /// Defaults: `stt`, `llm`, `llm_fallback`, `llm_extract`.
    #[serde(default)]
    pub defaults: BTreeMap<String, String>,
    /// Who saved last.
    #[serde(default)]
    pub updated_by: Option<String>,
}

/// A model as shown and checked.
#[derive(Debug, Clone, Serialize)]
pub struct Model {
    /// Kind.
    pub kind: Kind,
    /// Provider's model ID.
    pub id: String,
    /// Display name.
    pub label: String,
    /// Short note.
    pub note: String,
    /// Agents may use it.
    pub enabled: bool,
    /// Added by the admin (can be removed).
    pub added: bool,
}

/// Default models.
#[derive(Debug, Clone, Serialize)]
pub struct Defaults {
    /// Live speech-to-text.
    pub stt: String,
    /// Replies during calls.
    pub llm: String,
    /// Backup when the main LLM is slow.
    pub llm_fallback: String,
    /// After-call work: lead details, reviews, prompt edits.
    pub llm_extract: String,
    /// Voices (fixed by `config/voices.toml`; not editable here).
    pub tts: String,
}

/// Prices and models in use.
#[derive(Debug, Clone)]
pub struct Catalog {
    /// Effective prices.
    pub pricing: std::sync::Arc<Pricing>,
    /// Every model, in display order.
    pub models: Vec<Model>,
    /// Defaults.
    pub defaults: Defaults,
    /// Plivo's per-minute rate in USD.
    pub plivo_usd_per_min: f64,
    /// The saved changes.
    pub settings: Settings,
}

fn key(kind: Kind, id: &str) -> String {
    format!("{}:{id}", kind.as_str())
}

impl Catalog {
    /// The file's prices with `settings` applied.
    pub fn build(base: &Pricing, config: &Config, settings: Settings) -> Self {
        let mut pricing = base.clone();
        let t = &mut pricing.telephony;
        if let Some(v) = settings.usd_to_inr {
            t.usd_to_inr = v;
        }
        if let Some(v) = settings.number_rental_inr_per_month {
            t.number_rental_inr_per_month = v;
        }
        if let Some(v) = settings.gst_percent {
            t.gst_percent = v;
        }
        if let Some(v) = settings.stt_inr_per_minute {
            pricing.stt.inr_per_minute = v;
        }
        for (id, rate) in &settings.llm {
            pricing.llm.insert(id.clone(), rate.clone());
        }
        for (id, inr) in &settings.tts {
            pricing.tts.insert(
                id.clone(),
                TtsRate {
                    inr_per_1k_chars: *inr,
                },
            );
        }

        let seed = |kind: Kind, id: &str| SEED.iter().find(|s| s.kind == kind && s.id == id);
        let mut models = Vec::new();
        let mut push = |kind: Kind, id: &str, default_on: bool, added: bool| {
            let s = seed(kind, id);
            models.push(Model {
                kind,
                id: id.to_owned(),
                label: s.map_or_else(|| id.to_owned(), |s| s.label.to_owned()),
                note: s.map_or_else(String::new, |s| s.note.to_owned()),
                enabled: settings
                    .enabled
                    .get(&key(kind, id))
                    .copied()
                    .unwrap_or(default_on),
                added,
            });
        };
        // STT: the code's list, the configured default, the admin's.
        let mut stt: Vec<(String, bool, bool)> = SEED
            .iter()
            .filter(|s| s.kind == Kind::Stt)
            .map(|s| (s.id.to_owned(), s.on, false))
            .collect();
        if !stt.iter().any(|(id, ..)| *id == config.sarvam.stt_model) {
            stt.push((config.sarvam.stt_model.clone(), true, false));
        }
        for id in &settings.stt_models {
            if !stt.iter().any(|(m, ..)| m == id) {
                stt.push((id.clone(), true, true));
            }
        }
        for (id, on, added) in &stt {
            push(Kind::Stt, id, *on, *added);
        }
        // LLM and TTS: everything with a price, seeded ones first.
        for kind in [Kind::Llm, Kind::Tts] {
            let priced: Vec<&String> = match kind {
                Kind::Llm => pricing.llm.keys().collect(),
                _ => pricing.tts.keys().collect(),
            };
            let mut ids: Vec<&str> = SEED
                .iter()
                .filter(|s| s.kind == kind && priced.iter().any(|p| *p == s.id))
                .map(|s| s.id)
                .collect();
            let mut rest: Vec<&str> = priced
                .iter()
                .map(|s| s.as_str())
                .filter(|id| !ids.contains(id))
                .collect();
            rest.sort_unstable();
            ids.extend(rest);
            for id in ids {
                let in_file = match kind {
                    Kind::Llm => base.llm.contains_key(id),
                    _ => base.tts.contains_key(id),
                };
                let on = seed(kind, id).is_none_or(|s| s.on);
                push(kind, id, on, !in_file);
            }
        }

        let pick = |name: &str, fallback: &str| {
            settings
                .defaults
                .get(name)
                .cloned()
                .unwrap_or_else(|| fallback.to_owned())
        };
        let defaults = Defaults {
            stt: pick("stt", &config.sarvam.stt_model),
            llm: pick("llm", &config.llm.model),
            llm_fallback: pick("llm_fallback", &config.llm.fallback_model),
            llm_extract: pick("llm_extract", &config.llm.extract_model),
            tts: config.sarvam.tts_model.clone(),
        };
        Self {
            pricing: std::sync::Arc::new(pricing),
            models,
            defaults,
            plivo_usd_per_min: settings
                .plivo_usd_per_min
                .unwrap_or(DEFAULT_PLIVO_USD_PER_MIN),
            settings,
        }
    }

    /// The model, if known.
    pub fn model(&self, kind: Kind, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.kind == kind && m.id == id)
    }

    /// Whether agents may use `id`.
    pub fn enabled(&self, kind: Kind, id: &str) -> bool {
        self.model(kind, id).is_some_and(|m| m.enabled)
    }

    /// Enabled models of a kind, for error messages.
    pub fn enabled_ids(&self, kind: Kind) -> Vec<&str> {
        self.models
            .iter()
            .filter(|m| m.kind == kind && m.enabled)
            .map(|m| m.id.as_str())
            .collect()
    }

    /// Checks an agent's choice; `None` means the default.
    pub fn check(&self, kind: Kind, id: Option<&str>) -> Result<(), AppError> {
        let Some(id) = id else {
            return Ok(());
        };
        if self.enabled(kind, id) {
            return Ok(());
        }
        let what = match kind {
            Kind::Stt => "speech-to-text",
            Kind::Llm => "AI",
            Kind::Tts => "voice",
        };
        Err(AppError::bad_request(format!(
            "`{id}` is not an available {what} model; available: {}",
            self.enabled_ids(kind).join(", ")
        )))
    }

    /// Stores this catalog's busy-minute AI cost as the hold rate.
    pub fn publish_hold_rate(&self) {
        let d = &self.defaults;
        let rs = (self
            .per_minute(&UsagePerMin::HIGH, &d.stt, &d.llm, &d.tts)
            .total()
            * 100.0)
            .ceil();
        // Never below 50 paise, so a mispriced model cannot make holds free.
        AI_HOLD_PAISE_PER_MIN.store((rs as i64).max(50), Ordering::Relaxed);
    }

    /// A model with its price, for the settings page and pickers.
    pub fn model_json(&self, m: &Model) -> Value {
        let p = &self.pricing;
        let part = |u: &UsagePerMin| {
            let parts = match m.kind {
                Kind::Stt => self.per_minute(u, &m.id, "", ""),
                Kind::Llm => self.per_minute(u, "", &m.id, ""),
                Kind::Tts => self.per_minute(u, "", "", &m.id),
            };
            let v = match m.kind {
                Kind::Stt => parts.stt,
                Kind::Llm => parts.llm,
                Kind::Tts => parts.tts,
            };
            (v * 100.0).round() / 100.0
        };
        let price = match m.kind {
            Kind::Stt => serde_json::json!({ "inr_per_minute": p.stt.inr_per_minute }),
            Kind::Llm => p.llm.get(&m.id).map_or(Value::Null, |r| {
                serde_json::json!({
                    "input_per_1m": r.input_per_1m,
                    "cached_input_per_1m": r.cached_input_per_1m,
                    "output_per_1m": r.output_per_1m,
                })
            }),
            Kind::Tts => p.tts.get(&m.id).map_or(
                Value::Null,
                |r| serde_json::json!({ "inr_per_1k_chars": r.inr_per_1k_chars }),
            ),
        };
        serde_json::json!({
            "kind": m.kind,
            "id": m.id,
            "label": m.label,
            "note": m.note,
            "enabled": m.enabled,
            "added": m.added,
            "price": price,
            "per_min_low": part(&UsagePerMin::LOW),
            "per_min_high": part(&UsagePerMin::HIGH),
        })
    }

    /// Low and high cost per minute for these models: the 25th and 75th
    /// percentile of real calls when there are enough, else typical figures.
    pub fn range(&self, samples: &[UsagePerMin], stt: &str, llm: &str, tts: &str) -> Range {
        if samples.len() < MIN_CALLS_FOR_ESTIMATE {
            return Range {
                low: self.per_minute(&UsagePerMin::LOW, stt, llm, tts),
                high: self.per_minute(&UsagePerMin::HIGH, stt, llm, tts),
                from_calls: 0,
            };
        }
        let mut all: Vec<Parts> = samples
            .iter()
            .map(|u| self.per_minute(u, stt, llm, tts))
            .collect();
        all.sort_by(|a, b| a.total().total_cmp(&b.total()));
        let at = |q: f64| all[((all.len() - 1) as f64 * q).round() as usize];
        Range {
            low: at(0.25),
            high: at(0.75),
            from_calls: samples.len(),
        }
    }

    /// Cost per minute of a call at `usage` per minute, by part.
    pub fn per_minute(&self, u: &UsagePerMin, stt: &str, llm: &str, tts: &str) -> Parts {
        let p = &self.pricing;
        let _ = stt; // every STT model costs the same today
        Parts {
            stt: p.stt_cost(u.stt_secs),
            llm: p
                .llm_cost(
                    llm,
                    TokenUsage {
                        prompt_tokens: (u.input + u.cached) as u64,
                        cached_prompt_tokens: u.cached as u64,
                        completion_tokens: u.output as u64,
                    },
                )
                .unwrap_or(0.0),
            tts: p.tts_cost(tts, u.tts_chars as u64).unwrap_or(0.0),
            phone: p
                .telephony
                .plivo_to_inr(self.plivo_usd_per_min * u.phone_factor),
        }
    }
}

/// Low and high cost per minute.
#[derive(Debug, Clone, Copy)]
pub struct Range {
    /// Quiet call.
    pub low: Parts,
    /// Busy call.
    pub high: Parts,
    /// Real calls behind it (0 = typical figures).
    pub from_calls: usize,
}

/// Use per minute of call.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct UsagePerMin {
    /// Seconds of audio sent to STT.
    pub stt_secs: f64,
    /// TTS characters.
    pub tts_chars: f64,
    /// Uncached LLM input tokens.
    pub input: f64,
    /// Cached LLM input tokens.
    pub cached: f64,
    /// LLM output tokens.
    pub output: f64,
    /// Billed Plivo minutes per minute (rounding up per call).
    pub phone_factor: f64,
}

impl UsagePerMin {
    /// A quiet call (from this platform's calls, 2026-11).
    pub const LOW: Self = Self {
        stt_secs: 15.0,
        tts_chars: 340.0,
        input: 5_000.0,
        cached: 20_000.0,
        output: 200.0,
        phone_factor: 1.0,
    };
    /// A busy one.
    pub const HIGH: Self = Self {
        stt_secs: 25.0,
        tts_chars: 550.0,
        input: 9_000.0,
        cached: 35_000.0,
        output: 400.0,
        phone_factor: 1.15,
    };
}

/// Cost by part, ₹ before GST.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Parts {
    /// Speech-to-text.
    pub stt: f64,
    /// LLM.
    pub llm: f64,
    /// Text-to-speech.
    pub tts: f64,
    /// Plivo.
    pub phone: f64,
}

impl Parts {
    /// Sum of the parts.
    pub fn total(&self) -> f64 {
        self.stt + self.llm + self.tts + self.phone
    }

    /// Every part times `k`.
    pub fn times(&self, k: f64) -> Self {
        Self {
            stt: self.stt * k,
            llm: self.llm * k,
            tts: self.tts * k,
            phone: self.phone * k,
        }
    }
}

/// Use per minute of recent completed AI calls of 30 seconds or more
/// (newest 500 in the last 60 days), for estimates.
pub async fn recent_usage(db: &PgPool) -> Result<Vec<UsagePerMin>, AppError> {
    let rows: Vec<(i32, f64, i32, Value)> = sqlx::query_as(
        "SELECT duration_secs, COALESCE(stt_seconds, 0), COALESCE(tts_chars, 0), llm_usage \
         FROM calls WHERE status = 'completed' AND duration_secs >= 30 \
           AND llm_usage IS NOT NULL AND llm_usage <> '{}'::jsonb \
           AND created_at > now() - interval '60 days' \
         ORDER BY created_at DESC LIMIT 500",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(secs, stt, tts, llm)| usage_per_min(secs, stt, tts, &llm))
        .collect())
}

/// One call's use, per minute of the call.
fn usage_per_min(secs: i32, stt_secs: f64, tts_chars: i32, llm: &Value) -> UsagePerMin {
    let mins = f64::from(secs.max(1)) / 60.0;
    let (mut prompt, mut cached, mut output) = (0.0, 0.0, 0.0);
    if let Some(models) = llm.as_object() {
        for u in models.values() {
            let n = |k: &str| u.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            prompt += n("prompt_tokens");
            cached += n("cached_prompt_tokens");
            output += n("completion_tokens");
        }
    }
    UsagePerMin {
        stt_secs: stt_secs / mins,
        tts_chars: f64::from(tts_chars) / mins,
        input: (prompt - cached).max(0.0) / mins,
        cached: cached / mins,
        output: output / mins,
        // Plivo bills each started minute.
        phone_factor: mins.ceil() / mins,
    }
}

/// Reads the saved changes.
pub async fn load(db: &PgPool) -> Result<Settings, AppError> {
    let row: Option<(Value,)> =
        sqlx::query_as("SELECT value FROM platform_settings WHERE key = 'providers'")
            .fetch_optional(db)
            .await?;
    Ok(match row {
        Some((v,)) => serde_json::from_value(v).unwrap_or_else(|e| {
            tracing::error!(error = %e, "saved provider settings unreadable; using pricing.toml");
            Settings::default()
        }),
        None => Settings::default(),
    })
}

/// Checks settings against the models agents use, then saves them.
/// `in_use` lists `(kind, model, agent name)` for every agent that picked one.
pub fn validate(
    base: &Pricing,
    config: &Config,
    settings: &Settings,
    in_use: &[(Kind, String, String)],
) -> Result<Catalog, AppError> {
    let bad = |m: String| Err(AppError::bad_request(m));
    let money = |v: f64| (0.0..=100_000.0).contains(&v);
    if let Some(v) = settings.usd_to_inr {
        if !(50.0..=200.0).contains(&v) {
            return bad(format!(
                "dollar rate ₹{v} looks wrong; it must be between 50 and 200"
            ));
        }
    }
    if let Some(v) = settings.gst_percent {
        if !(0.0..=50.0).contains(&v) {
            return bad("GST must be between 0 and 50%".to_owned());
        }
    }
    if let Some(v) = settings.plivo_usd_per_min {
        if !(v > 0.0 && v < 1.0) {
            return bad("Plivo rate must be between $0 and $1 a minute".to_owned());
        }
    }
    for v in [
        settings.number_rental_inr_per_month,
        settings.stt_inr_per_minute,
    ]
    .into_iter()
    .flatten()
    .chain(settings.tts.values().copied())
    {
        if !money(v) {
            return bad("prices must be between 0 and 100000".to_owned());
        }
    }
    for (id, r) in &settings.llm {
        if ![r.input_per_1m, r.cached_input_per_1m, r.output_per_1m]
            .into_iter()
            .all(money)
        {
            return bad(format!("{id}: prices must be between 0 and 100000"));
        }
    }
    let ids = settings
        .llm
        .keys()
        .chain(settings.tts.keys())
        .chain(settings.stt_models.iter());
    for id in ids {
        if id.is_empty()
            || id.len() > 64
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        {
            return bad(format!("`{id}` is not a valid model ID"));
        }
    }
    for id in settings.tts.keys() {
        if !base.tts.contains_key(id) {
            return bad(format!(
                "`{id}`: new voice models come with their voice list from Sarvam, not by hand"
            ));
        }
    }
    if settings.models_count() > 60 {
        return bad("too many models".to_owned());
    }

    let catalog = Catalog::build(base, config, settings.clone());
    let d = &catalog.defaults;
    for (kind, name, id) in [
        (Kind::Stt, "speech-to-text default", &d.stt),
        (Kind::Llm, "AI default", &d.llm),
        (Kind::Llm, "backup AI", &d.llm_fallback),
        (Kind::Llm, "after-call AI", &d.llm_extract),
    ] {
        if !catalog.enabled(kind, id) {
            return bad(format!("`{id}` is the {name}; it must stay on"));
        }
    }
    // Voices the platform speaks with by default (config/voices.toml).
    if !catalog.enabled(Kind::Tts, &config.sarvam.tts_model) {
        return bad(format!(
            "`{}` speaks the default voices; it must stay on",
            config.sarvam.tts_model
        ));
    }
    let mut blocked: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (kind, model, agent) in in_use {
        if !catalog.enabled(*kind, model) {
            blocked.entry(model.clone()).or_default().push(agent);
        }
    }
    if let Some((model, agents)) = blocked.into_iter().next() {
        return bad(format!(
            "`{model}` is used by {}; pick another model on {} first",
            agents.join(", "),
            if agents.len() == 1 {
                "that agent"
            } else {
                "those agents"
            }
        ));
    }
    Ok(catalog)
}

impl Settings {
    fn models_count(&self) -> usize {
        self.llm.len() + self.tts.len() + self.stt_models.len()
    }
}

/// Saves settings checked by [`validate`].
pub async fn save(db: &PgPool, settings: &Settings) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO platform_settings (key, value) VALUES ('providers', $1) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(serde_json::to_value(settings).unwrap_or(Value::Null))
    .execute(db)
    .await?;
    Ok(())
}

/// `(kind, model, agent name)` for every agent that picked a model.
pub async fn models_in_use(db: &PgPool) -> Result<Vec<(Kind, String, String)>, AppError> {
    type Row = (String, Option<String>, Option<String>, Option<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.name || ' (' || t.name || ')', a.stt_model, a.llm_model, a.tts_model \
         FROM agents a JOIN tenants t ON t.id = a.tenant_id",
    )
    .fetch_all(db)
    .await?;
    let mut out = Vec::new();
    for (name, stt, llm, tts) in rows {
        for (kind, m) in [(Kind::Stt, stt), (Kind::Llm, llm), (Kind::Tts, tts)] {
            if let Some(m) = m {
                out.push((kind, m, name.clone()));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        let vars: std::collections::HashMap<&str, &str> = [
            ("PUBLIC_BASE_URL", "http://localhost:8080"),
            ("API_KEY", "test-key"),
            ("DATABASE_URL", "postgres://x"),
            ("S3_BUCKET", "b"),
            ("S3_ACCESS_KEY", "a"),
            ("S3_SECRET_KEY", "s"),
        ]
        .into_iter()
        .collect();
        Config::from_lookup(|k| vars.get(k).map(|v| (*v).to_owned()))
            .unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn estimate_range_uses_real_calls_when_there_are_enough() {
        let c = Catalog::build(&base(), &config(), Settings::default());
        let d = c.defaults.clone();
        let typical = c.range(&[], &d.stt, &d.llm, &d.tts);
        assert_eq!(typical.from_calls, 0);
        assert!(typical.low.total() < typical.high.total());
        // 12 calls, each a bit busier than the last.
        let calls: Vec<UsagePerMin> = (1..=12)
            .map(|i| {
                let k = f64::from(i);
                UsagePerMin {
                    stt_secs: 10.0 + k,
                    tts_chars: 200.0 + 20.0 * k,
                    input: 3_000.0 + 500.0 * k,
                    cached: 10_000.0,
                    output: 150.0 + 10.0 * k,
                    phone_factor: 1.0,
                }
            })
            .collect();
        let real = c.range(&calls, &d.stt, &d.llm, &d.tts);
        assert_eq!(real.from_calls, 12);
        assert!(real.low.total() < real.high.total());
        // Fewer than the minimum: typical figures again.
        assert_eq!(c.range(&calls[..9], &d.stt, &d.llm, &d.tts).from_calls, 0);
        // A pricier LLM costs more for the same calls.
        let big = c.range(&calls, &d.stt, "glm5.3", &d.tts);
        assert!(big.high.llm > real.high.llm);
    }

    #[test]
    fn usage_per_minute_from_a_call_record() {
        let llm = serde_json::json!({
            "sarvam-105b-conversations": { "prompt_tokens": 1200, "cached_prompt_tokens": 1000, "completion_tokens": 60 },
            "gemma4": { "prompt_tokens": 300, "completion_tokens": 30 },
        });
        // 90 seconds: 1.5 minutes, billed by Plivo as 2.
        let u = usage_per_min(90, 30.0, 600, &llm);
        assert!((u.stt_secs - 20.0).abs() < 1e-9);
        assert!((u.tts_chars - 400.0).abs() < 1e-9);
        assert!((u.input - 500.0 / 1.5).abs() < 1e-9);
        assert!((u.cached - 1000.0 / 1.5).abs() < 1e-9);
        assert!((u.output - 60.0).abs() < 1e-9);
        assert!((u.phone_factor - 2.0 / 1.5).abs() < 1e-9);
    }

    fn base() -> Pricing {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/pricing.toml");
        toml::from_str(&std::fs::read_to_string(dir).unwrap_or_default())
            .unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn settings_override_the_file_field_by_field() {
        let base = base();
        let c = Catalog::build(
            &base,
            &config(),
            Settings {
                usd_to_inr: Some(88.0),
                tts: [("bulbul:v3".to_owned(), 2.5)].into(),
                ..Settings::default()
            },
        );
        assert_eq!(c.pricing.telephony.usd_to_inr, 88.0);
        assert_eq!(c.pricing.tts["bulbul:v3"].inr_per_1k_chars, 2.5);
        assert_eq!(c.pricing.tts["bulbul:v4-flash"].inr_per_1k_chars, 1.0);
        assert_eq!(c.pricing.telephony.gst_percent, base.telephony.gst_percent);
        // New prices change Plivo's ₹ cost.
        assert!((c.pricing.telephony.plivo_to_inr(1.0) - 88.0).abs() < 1e-9);
    }

    #[test]
    fn models_start_as_seeded_and_defaults_come_from_config() {
        let c = Catalog::build(&base(), &config(), Settings::default());
        assert!(c.enabled(Kind::Llm, "sarvam-105b-conversations"));
        assert!(!c.enabled(Kind::Llm, "glm5.3"), "costly models start off");
        assert!(c.enabled(Kind::Stt, "saaras:v4"));
        assert!(!c.enabled(Kind::Stt, "saaras:v3"));
        assert_eq!(c.defaults.llm, "sarvam-105b-conversations");
        assert!(c.check(Kind::Llm, None).is_ok());
        assert!(c.check(Kind::Llm, Some("glm5.3")).is_err());
        assert!(c.check(Kind::Llm, Some("nope")).is_err());
    }

    #[test]
    fn bad_settings_are_refused() {
        let base = base();
        let cfg = config();
        let ok = |s: Settings| validate(&base, &cfg, &s, &[]).is_ok();
        assert!(ok(Settings::default()));
        assert!(!ok(Settings {
            usd_to_inr: Some(9.14),
            ..Settings::default()
        }));
        assert!(!ok(Settings {
            usd_to_inr: Some(914.0),
            ..Settings::default()
        }));
        assert!(ok(Settings {
            usd_to_inr: Some(88.5),
            ..Settings::default()
        }));
        assert!(!ok(Settings {
            stt_inr_per_minute: Some(-1.0),
            ..Settings::default()
        }));
        // The defaults cannot be turned off.
        let off = |k: &str| Settings {
            enabled: [(k.to_owned(), false)].into(),
            ..Settings::default()
        };
        assert!(!ok(off("llm:sarvam-105b-conversations")));
        assert!(!ok(off("tts:bulbul:v4-flash")));
        assert!(ok(off("llm:glm5.3-flash")));
        // A model an agent uses cannot be turned off.
        let used = [(
            Kind::Llm,
            "glm5.3-flash".to_owned(),
            "Riya (Acme)".to_owned(),
        )];
        let err = validate(&base, &cfg, &off("llm:glm5.3-flash"), &used)
            .err()
            .map(|e| e.public_message())
            .unwrap_or_default();
        assert!(err.contains("Riya (Acme)"), "{err}");
        // Voice models need their voice list.
        assert!(!ok(Settings {
            tts: [("bulbul:v9".to_owned(), 1.0)].into(),
            ..Settings::default()
        }));
        assert!(!ok(Settings {
            stt_models: vec!["bad id!".to_owned()],
            ..Settings::default()
        }));
    }

    #[test]
    fn per_minute_cost_follows_models_and_usage() {
        let c = Catalog::build(&base(), &config(), Settings::default());
        let lo = c.per_minute(
            &UsagePerMin::LOW,
            "saaras:v4",
            "sarvam-105b-conversations",
            "bulbul:v4-flash",
        );
        let hi = c.per_minute(
            &UsagePerMin::HIGH,
            "saaras:v4",
            "sarvam-105b-conversations",
            "bulbul:v4-flash",
        );
        assert!(lo.total() > 0.0 && lo.total() < hi.total());
        let v3 = c.per_minute(
            &UsagePerMin::LOW,
            "saaras:v4",
            "sarvam-105b-conversations",
            "bulbul:v3",
        );
        assert!(
            (v3.tts - lo.tts * 3.0).abs() < 1e-9,
            "v3 costs 3x per character"
        );
        let big = c.per_minute(&UsagePerMin::LOW, "saaras:v4", "glm5.3", "bulbul:v4-flash");
        assert!(big.llm > lo.llm * 5.0);
        // Phone: $0.00475 at ₹80 (₹0.19 per 30 s).
        assert!((lo.phone - 0.00475 * 80.0).abs() < 1e-9);
        assert!((hi.times(30.0).total() - hi.total() * 30.0).abs() < 1e-9);
    }
}
