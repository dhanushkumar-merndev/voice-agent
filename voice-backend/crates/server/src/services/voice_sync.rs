//! The TTS voice list offered in the voice picker, kept current by itself.
//!
//! Sarvam has no API that lists its built-in voices, but its public API
//! reference page (`VOICE_SYNC_URL`, free, no key) carries the speaker enum:
//! every `bulbul:v4-flash` persona ID and the `bulbul:v3` names. It is read
//! at startup and once a day; the result is stored in `tts_voice_sync` and
//! added to `config/tts_voices.toml`, which keeps the labels, sample lines
//! and a seed list for when the page cannot be read.
//!
//! A fetch that fails, or a list much shorter than the last good one (the
//! page format changed), keeps the last good list.

use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, LazyLock, RwLock},
    time::Duration,
};

use chrono::{DateTime, Utc};
use common::{assets::VoiceCatalog, AppError, ErrorCode};
use regex::Regex;
use serde::Serialize;

use crate::state::AppState;

/// A new list must keep at least this share of the last good list's voices.
const MIN_KEPT_SHARE: f64 = 0.7;
/// The page is fetched again once the stored list is this old.
const MAX_AGE: Duration = Duration::from_secs(20 * 3600);
/// How often the age is checked.
const CHECK_EVERY: Duration = Duration::from_secs(3600);
/// Largest page accepted.
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;

/// The voice catalog in use: the file's catalog plus the synced list.
#[derive(Debug)]
pub struct LiveCatalog {
    base: VoiceCatalog,
    current: RwLock<Arc<VoiceCatalog>>,
    last: RwLock<Option<SyncState>>,
}

/// What the last sync brought.
#[derive(Debug, Clone, Serialize)]
pub struct SyncState {
    /// When the stored list was read from the page.
    pub fetched_at: DateTime<Utc>,
    /// Speakers per model in the synced list.
    pub counts: BTreeMap<String, usize>,
}

/// Result of a refresh.
#[derive(Debug, Clone, Serialize)]
pub struct SyncReport {
    /// Speakers per model now offered.
    pub counts: BTreeMap<String, usize>,
    /// Speakers new since the previous list, per model.
    pub added: BTreeMap<String, Vec<String>>,
    /// Speakers gone since the previous list, per model.
    pub removed: BTreeMap<String, Vec<String>>,
}

impl LiveCatalog {
    /// Starts with the file's catalog alone.
    pub fn new(base: VoiceCatalog) -> Self {
        Self {
            current: RwLock::new(Arc::new(base.clone())),
            base,
            last: RwLock::new(None),
        }
    }

    /// The catalog to use now.
    pub fn get(&self) -> Arc<VoiceCatalog> {
        self.current
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    /// The last sync, if any.
    pub fn last_sync(&self) -> Option<SyncState> {
        self.last.read().ok().and_then(|l| l.clone())
    }

    /// Switches to the file's catalog plus `synced`.
    pub fn apply(&self, synced: &BTreeMap<String, Vec<String>>, fetched_at: DateTime<Utc>) {
        let merged = Arc::new(merge(&self.base, synced));
        match self.current.write() {
            Ok(mut c) => *c = merged,
            Err(e) => *e.into_inner() = merged,
        }
        let state = SyncState {
            fetched_at,
            counts: synced.iter().map(|(m, s)| (m.clone(), s.len())).collect(),
        };
        if let Ok(mut l) = self.last.write() {
            *l = Some(state);
        }
    }
}

/// The file's catalog plus the synced speakers. The file's own speakers
/// come first (in its order), then new ones; a file speaker missing from a
/// synced model is listed in `retired` but stays usable.
pub fn merge(base: &VoiceCatalog, synced: &BTreeMap<String, Vec<String>>) -> VoiceCatalog {
    let mut out = base.clone();
    for (name, model) in out.models.iter_mut() {
        let Some(list) = synced.get(name) else {
            continue;
        };
        let have: HashSet<String> = model.speakers.iter().cloned().collect();
        let fresh: HashSet<&String> = list.iter().collect();
        model.retired = model
            .speakers
            .iter()
            .filter(|s| !fresh.contains(s))
            .cloned()
            .collect();
        for s in list {
            if !have.contains(s) {
                model.speakers.push(s.clone());
            }
        }
        if !model.multilingual {
            // A persona for a language the file does not list yet.
            for s in &model.speakers {
                let Some(code) = s.split('_').nth(1) else {
                    continue;
                };
                if code.len() == 2 && code.chars().all(|c| c.is_ascii_lowercase()) {
                    let lang = format!("{code}-IN");
                    if !model.languages.contains(&lang) {
                        model.languages.push(lang);
                    }
                }
            }
        }
    }
    out
}

static PERSONA: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"`([a-z]+_[a-z]+(?:_[a-z]+)+)`").ok());

/// Reads the speaker lists from Sarvam's TTS API reference page:
/// `bulbul:v3` from its compatibility line, `bulbul:v4-flash` personas
/// (`name_lang_style`) from the `Allowed values` enum. `None` when either
/// list is missing or implausibly short (the page changed).
pub fn parse_reference(page: &str) -> Option<BTreeMap<String, Vec<String>>> {
    const V3: &str = "**bulbul:v3:**";
    // The `speaker` parameter's description, then its enum on a later line.
    let mut lines = page
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("- `speaker`"));
    let about = lines.next()?;
    let allowed = lines.find(|l| l.contains("Allowed values:"))?;
    let start = about.find(V3)? + V3.len();
    let rest = &about[start..];
    let end = rest.find("**bulbul:").unwrap_or(rest.len());
    let mut v3: Vec<String> = Vec::new();
    for word in rest[..end].split(|c: char| !c.is_ascii_lowercase()) {
        if word.len() >= 2 && word != "default" && !v3.iter().any(|w| w == word) {
            v3.push(word.to_owned());
        }
    }
    let re = PERSONA.as_ref()?;
    let mut v4: Vec<String> = Vec::new();
    for cap in re.captures_iter(allowed) {
        let id = &cap[1];
        if !v4.iter().any(|w| w == id) {
            v4.push(id.to_owned());
        }
    }
    if v3.len() < 10 || v4.len() < 50 {
        return None;
    }
    Some(BTreeMap::from([
        ("bulbul:v3".to_owned(), v3),
        ("bulbul:v4-flash".to_owned(), v4),
    ]))
}

/// Whether a new list of `new` voices may replace one of `prev`.
pub fn plausible(prev: usize, new: usize) -> bool {
    prev == 0 || new as f64 >= prev as f64 * MIN_KEPT_SHARE
}

/// Loads the stored list (startup), before any fetch.
pub async fn load(state: &AppState) {
    type Row = (String, Vec<String>, DateTime<Utc>);
    let rows: Result<Vec<Row>, _> =
        sqlx::query_as("SELECT model, speakers, fetched_at FROM tts_voice_sync")
            .fetch_all(&state.db)
            .await;
    match rows {
        Ok(rows) if !rows.is_empty() => {
            let fetched_at = rows.iter().map(|r| r.2).min().unwrap_or_else(Utc::now);
            let synced = rows.into_iter().map(|(m, s, _)| (m, s)).collect();
            state.voices.apply(&synced, fetched_at);
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "could not load the synced voice list"),
    }
}

/// Reads the page now and switches to its list if it looks right.
pub async fn refresh(state: &AppState) -> Result<SyncReport, AppError> {
    let failed = |m: String| AppError::new(ErrorCode::ProviderError, m);
    let res = state
        .http
        .get(&state.config.web.voice_sync_url)
        .header(reqwest::header::USER_AGENT, "voice-agents-voice-sync/1.0")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| failed(format!("could not read the voice list page: {e}")))?;
    if !res.status().is_success() {
        return Err(failed(format!(
            "the voice list page answered {}",
            res.status()
        )));
    }
    let body = res
        .bytes()
        .await
        .map_err(|e| failed(format!("could not read the voice list page: {e}")))?;
    if body.len() > MAX_PAGE_BYTES {
        return Err(failed("the voice list page is too large".to_owned()));
    }
    let page = String::from_utf8_lossy(&body);
    let synced = parse_reference(&page).ok_or_else(|| {
        failed("the voice list page has changed; keeping the last good list".to_owned())
    })?;

    let before = state.voices.get();
    let prev_counts = state.voices.last_sync().map(|s| s.counts);
    for (model, list) in &synced {
        let prev = prev_counts
            .as_ref()
            .and_then(|c| c.get(model).copied())
            .or_else(|| before.models.get(model).map(|m| m.speakers.len()))
            .unwrap_or(0);
        if !plausible(prev, list.len()) {
            return Err(failed(format!(
                "{model}: the page lists {} voices, down from {prev}; keeping the last good list",
                list.len()
            )));
        }
    }

    let mut tx = state.db.begin().await?;
    for (model, list) in &synced {
        sqlx::query(
            "INSERT INTO tts_voice_sync (model, speakers, fetched_at) VALUES ($1, $2, now()) \
             ON CONFLICT (model) DO UPDATE SET speakers = EXCLUDED.speakers, fetched_at = now()",
        )
        .bind(model)
        .bind(list)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    state.voices.apply(&synced, Utc::now());

    let after = state.voices.get();
    let mut report = SyncReport {
        counts: BTreeMap::new(),
        added: BTreeMap::new(),
        removed: BTreeMap::new(),
    };
    for (name, model) in &after.models {
        report.counts.insert(name.clone(), model.speakers.len());
        let old: HashSet<&String> = before
            .models
            .get(name)
            .map(|m| m.speakers.iter().collect())
            .unwrap_or_default();
        let added: Vec<String> = model
            .speakers
            .iter()
            .filter(|s| !old.contains(s))
            .cloned()
            .collect();
        if !added.is_empty() {
            report.added.insert(name.clone(), added);
        }
        if !model.retired.is_empty() {
            report.removed.insert(name.clone(), model.retired.clone());
        }
    }
    tracing::info!(counts = ?report.counts, added = ?report.added, "voice list synced");
    Ok(report)
}

/// Loads the stored list, then keeps it fresh (when `VOICE_SYNC` is on).
pub fn spawn(state: &AppState) {
    let s = state.clone();
    tokio::spawn(async move {
        load(&s).await;
        if !s.config.web.voice_sync {
            return;
        }
        let mut tick = tokio::time::interval(CHECK_EVERY);
        loop {
            tick.tick().await;
            let stale = s.voices.last_sync().is_none_or(|l| {
                (Utc::now() - l.fetched_at).to_std().unwrap_or_default() >= MAX_AGE
            });
            if stale {
                if let Err(e) = refresh(&s).await {
                    tracing::warn!(error = %e, "voice list sync failed; keeping the last good list");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::assets::CatalogModel;

    const PAGE: &str = include_str!("../../testdata/sarvam_tts_reference.md");

    fn base() -> VoiceCatalog {
        VoiceCatalog {
            models: BTreeMap::from([
                (
                    "bulbul:v4-flash".to_owned(),
                    CatalogModel {
                        label: "v4".into(),
                        about: String::new(),
                        multilingual: false,
                        languages: vec!["en-IN".into(), "hi-IN".into()],
                        speakers: vec!["simran_en_conversation".into(), "old_hi_voice".into()],
                        retired: vec![],
                    },
                ),
                (
                    "bulbul:v3".to_owned(),
                    CatalogModel {
                        label: "v3".into(),
                        about: String::new(),
                        multilingual: true,
                        languages: vec!["en-IN".into()],
                        speakers: vec!["priya".into()],
                        retired: vec![],
                    },
                ),
            ]),
            samples: Default::default(),
        }
    }

    #[test]
    fn parses_the_saved_reference_page() {
        let lists = parse_reference(PAGE).expect("lists");
        let v3 = &lists["bulbul:v3"];
        let v4 = &lists["bulbul:v4-flash"];
        assert_eq!(v3.len(), 37, "{v3:?}");
        assert_eq!(v3.first().map(String::as_str), Some("shubh"));
        assert!(v3.contains(&"rupali".to_owned()));
        // v2 names are on the same line but not in the v3 slice.
        assert!(!v3.contains(&"anushka".to_owned()));
        assert_eq!(v4.len(), 222);
        assert!(v4.contains(&"shubh_enhi_ads".to_owned()));
        assert!(v4.contains(&"tarun_te_narration".to_owned()));
        assert!(v4.iter().all(|s| s.split('_').count() >= 3));
    }

    #[test]
    fn a_changed_page_gives_nothing() {
        assert!(parse_reference("# Text to speech\nno lists here").is_none());
        let only_v3 = "- `speaker` (enum) * **bulbul:v3:** * shubh, aditya, ritu, priya, neha, rahul, pooja, rohan, simran, kavya, amit * **bulbul:v4-flash:** *\n  - Allowed values: `shubh`";
        assert!(parse_reference(only_v3).is_none());
    }

    #[test]
    fn a_much_shorter_list_is_refused() {
        assert!(plausible(0, 5));
        assert!(plausible(222, 230));
        assert!(plausible(222, 156));
        assert!(!plausible(222, 150));
    }

    #[test]
    fn merge_adds_new_voices_and_marks_retired_ones() {
        let synced = BTreeMap::from([(
            "bulbul:v4-flash".to_owned(),
            vec![
                "simran_en_conversation".to_owned(),
                "new_hi_sales".to_owned(),
                "meera_ml_conversation".to_owned(),
            ],
        )]);
        let m = merge(&base(), &synced);
        let v4 = &m.models["bulbul:v4-flash"];
        assert_eq!(
            v4.speakers,
            [
                "simran_en_conversation",
                "old_hi_voice",
                "new_hi_sales",
                "meera_ml_conversation"
            ]
        );
        assert_eq!(v4.retired, ["old_hi_voice"]);
        // A new language shows up with its first persona.
        assert!(v4.languages.contains(&"ml-IN".to_owned()));
        // A model the sync did not cover is unchanged.
        assert_eq!(m.models["bulbul:v3"].speakers, ["priya"]);
        assert!(m.models["bulbul:v3"].retired.is_empty());
    }

    #[test]
    fn live_catalog_switches_on_apply() {
        let live = LiveCatalog::new(base());
        assert_eq!(live.get().models["bulbul:v3"].speakers.len(), 1);
        assert!(live.last_sync().is_none());
        let synced = BTreeMap::from([(
            "bulbul:v3".to_owned(),
            vec!["priya".to_owned(), "shubh".to_owned()],
        )]);
        live.apply(&synced, Utc::now());
        assert_eq!(live.get().models["bulbul:v3"].speakers, ["priya", "shubh"]);
        assert_eq!(live.last_sync().map(|s| s.counts["bulbul:v3"]), Some(2));
    }
}
