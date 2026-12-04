//! Provider keys and clients that can change while the server runs.
//!
//! A key saved in the dashboard (`platform_secrets`) wins over the same key
//! in the environment. Saving or removing one rebuilds the Sarvam/Mirai providers
//! and the Plivo client and swaps them in; calls already running keep the
//! clients they started with.

use std::{
    collections::{BTreeMap, HashMap},
    sync::RwLock,
    time::{Duration, Instant},
};

use common::{assets::Voice, secret::Secret, Config};
use serde::Serialize;
use telephony::PlivoClient;

use std::sync::Arc;

use super::catalog::Catalog;
use crate::state::Providers;

/// After the Plivo token changes, webhooks signed with the old one are
/// still accepted this long (calls ringing during the change).
pub const OLD_TOKEN_GRACE: Duration = Duration::from_secs(600);

/// Where a key in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Saved in the dashboard.
    Settings,
    /// The server's environment (`.env`).
    Env,
}

/// The keys in use.
#[derive(Clone, Default)]
pub struct Keys {
    /// Sarvam (STT, TTS and LLM).
    pub sarvam: Option<Secret>,
    /// Mirai (TTS for `mira-tts` voices).
    pub mirai: Option<Secret>,
    /// Plivo Auth ID.
    pub plivo_id: Option<String>,
    /// Plivo Auth Token (also the webhook signing key).
    pub plivo_token: Option<Secret>,
    /// The token in use before the last change, and when it was replaced.
    pub old_plivo_token: Option<(Secret, Instant)>,
    /// Where each key in use came from, by name.
    pub sources: BTreeMap<&'static str, Source>,
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keys")
            .field("sources", &self.sources)
            .finish_non_exhaustive()
    }
}

impl Keys {
    /// Saved values first, then the environment.
    pub fn resolve(config: &Config, saved: &HashMap<String, Secret>) -> Self {
        let mut sources = BTreeMap::new();
        let mut pick = |name: &'static str, env: Option<&str>| -> Option<String> {
            if let Some(v) = saved.get(name) {
                sources.insert(name, Source::Settings);
                return Some(v.expose().to_owned());
            }
            let v = env.filter(|v| !v.is_empty())?;
            sources.insert(name, Source::Env);
            Some(v.to_owned())
        };
        let sarvam = pick(
            "sarvam_api_key",
            config.sarvam.api_key.as_ref().map(Secret::expose),
        );
        let mirai = pick(
            "mirai_api_key",
            config.mirai.api_key.as_ref().map(Secret::expose),
        );
        let plivo_id = pick("plivo_auth_id", config.plivo.auth_id.as_deref());
        let plivo_token = pick(
            "plivo_auth_token",
            config.plivo.auth_token.as_ref().map(Secret::expose),
        );
        Self {
            sarvam: sarvam.map(Secret::new),
            mirai: mirai.map(Secret::new),
            plivo_id,
            plivo_token: plivo_token.map(Secret::new),
            old_plivo_token: None,
            sources,
        }
    }

    /// Tokens a Plivo webhook may be signed with: the current one, and the
    /// previous one for a short while after a change.
    pub fn plivo_tokens(&self) -> Vec<&Secret> {
        let old = self
            .old_plivo_token
            .as_ref()
            .filter(|(_, at)| at.elapsed() < OLD_TOKEN_GRACE)
            .map(|(t, _)| t);
        self.plivo_token.iter().chain(old).collect()
    }
}

struct Inner {
    providers: Providers,
    plivo: Option<PlivoClient>,
    keys: Keys,
    catalog: Arc<Catalog>,
}

/// The swappable part of the state.
pub struct Live {
    inner: RwLock<Inner>,
    /// Sarvam voices that speak when Mirai cannot, by language.
    fallback_voices: HashMap<String, Voice>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live").finish_non_exhaustive()
    }
}

fn plivo_client(config: &Config, http: &reqwest::Client, keys: &Keys) -> Option<PlivoClient> {
    match (&keys.plivo_id, &keys.plivo_token) {
        (Some(id), Some(token)) => Some(PlivoClient::new(
            http.clone(),
            id,
            token.expose(),
            &config.plivo.api_base,
        )),
        _ => None,
    }
}

impl Live {
    /// Builds the clients for `keys`.
    pub fn new(
        config: &Config,
        http: &reqwest::Client,
        keys: Keys,
        catalog: Catalog,
        fallback_voices: HashMap<String, Voice>,
    ) -> Self {
        let providers = crate::bootstrap::providers(config, http, &keys, &fallback_voices);
        let plivo = plivo_client(config, http, &keys);
        catalog.publish_hold_rate();
        Self {
            inner: RwLock::new(Inner {
                providers,
                plivo,
                keys,
                catalog: Arc::new(catalog),
            }),
            fallback_voices,
        }
    }

    /// Prices and models in use.
    pub fn catalog(&self) -> Arc<Catalog> {
        self.read(|i| i.catalog.clone())
    }

    /// Replaces prices and models.
    pub fn set_catalog(&self, catalog: Catalog) {
        catalog.publish_hold_rate();
        match self.inner.write() {
            Ok(mut g) => g.catalog = Arc::new(catalog),
            Err(e) => e.into_inner().catalog = Arc::new(catalog),
        }
    }

    fn read<T>(&self, f: impl FnOnce(&Inner) -> T) -> T {
        match self.inner.read() {
            Ok(g) => f(&g),
            Err(e) => f(&e.into_inner()),
        }
    }

    /// STT, TTS and LLM in use now.
    pub fn providers(&self) -> Providers {
        self.read(|i| i.providers.clone())
    }

    /// The Plivo client, when both Plivo keys are set.
    pub fn plivo(&self) -> Option<PlivoClient> {
        self.read(|i| i.plivo.clone())
    }

    /// The keys in use.
    pub fn keys(&self) -> Keys {
        self.read(|i| i.keys.clone())
    }

    /// Replaces the keys and rebuilds what changed.
    pub fn apply(&self, config: &Config, http: &reqwest::Client, mut keys: Keys) {
        let mut guard = match self.inner.write() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let token_changed = guard.keys.plivo_token.as_ref().map(Secret::expose)
            != keys.plivo_token.as_ref().map(Secret::expose);
        keys.old_plivo_token = if token_changed {
            guard.keys.plivo_token.clone().map(|t| (t, Instant::now()))
        } else {
            guard.keys.old_plivo_token.clone()
        };
        let same = |a: &Option<Secret>, b: &Option<Secret>| {
            a.as_ref().map(Secret::expose) == b.as_ref().map(Secret::expose)
        };
        if !same(&guard.keys.sarvam, &keys.sarvam) || !same(&guard.keys.mirai, &keys.mirai) {
            guard.providers =
                crate::bootstrap::providers(config, http, &keys, &self.fallback_voices);
        }
        if token_changed || guard.keys.plivo_id != keys.plivo_id {
            guard.plivo = plivo_client(config, http, &keys);
        }
        guard.keys = keys;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(extra: &[(&str, &str)]) -> Config {
        let base = [
            ("PUBLIC_BASE_URL", "http://localhost:8080"),
            ("API_KEY", "test-key"),
            ("DATABASE_URL", "postgres://x"),
            ("S3_BUCKET", "b"),
            ("S3_ACCESS_KEY", "a"),
            ("S3_SECRET_KEY", "s"),
            ("APP_ENV", "local"),
            ("PROVIDER_MODE", "fake"),
        ];
        let vars: HashMap<String, String> = base
            .iter()
            .chain(extra)
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(|k| vars.get(k).cloned()).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn saved_keys_win_over_env() {
        let c = config(&[("SARVAM_API_KEY", "env-sarvam"), ("PLIVO_AUTH_ID", "ENVID")]);
        let saved = HashMap::from([("sarvam_api_key".to_owned(), Secret::new("saved-sarvam"))]);
        let k = Keys::resolve(&c, &saved);
        assert_eq!(k.sarvam.as_ref().map(Secret::expose), Some("saved-sarvam"));
        assert_eq!(k.sources.get("sarvam_api_key"), Some(&Source::Settings));
        assert_eq!(k.plivo_id.as_deref(), Some("ENVID"));
        assert_eq!(k.sources.get("plivo_auth_id"), Some(&Source::Env));
        assert!(k.plivo_token.is_none());
        assert!(!k.sources.contains_key("plivo_auth_token"));
    }

    #[test]
    fn old_plivo_token_is_kept_for_a_while() {
        let c = config(&[]);
        let http = reqwest::Client::new();
        let with = |t: &str| {
            let saved = HashMap::from([
                ("plivo_auth_id".to_owned(), Secret::new("MAID")),
                ("plivo_auth_token".to_owned(), Secret::new(t)),
            ]);
            Keys::resolve(&c, &saved)
        };
        let pricing: common::assets::Pricing = toml::from_str(
            &std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/pricing.toml"),
            )
            .unwrap_or_default(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let catalog = Catalog::build(&pricing, &c, Default::default());
        let live = Live::new(&c, &http, with("one"), catalog, HashMap::new());
        assert!(live.plivo().is_some());
        live.apply(&c, &http, with("two"));
        let tokens: Vec<String> = live
            .keys()
            .plivo_tokens()
            .iter()
            .map(|t| t.expose().to_owned())
            .collect();
        assert_eq!(tokens, ["two", "one"]);
        // Saving the same token again keeps the grace window as it was.
        live.apply(&c, &http, with("two"));
        assert_eq!(live.keys().plivo_tokens().len(), 2);
        live.apply(&c, &http, Keys::resolve(&c, &HashMap::new()));
        assert!(live.plivo().is_none(), "client gone with its keys");
    }
}
