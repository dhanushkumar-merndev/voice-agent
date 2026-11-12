//! IVR menus: what a number does when called, and the live menu session
//! that plays prompts on the call's audio stream and reads key presses.
//!
//! The session runs in the same Plivo stream as the AI agent, so moving
//! from the menu to the agent (or to staff) costs no extra Plivo request
//! and no gap in the audio.

use std::time::{Duration, Instant};

use bytes::Bytes;
use common::{ids::TenantId, AppError};
use pipeline::{
    playout::{Playout, PlayoutEvent},
    MediaIn, MediaOut,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::state::AppState;

/// What happens next on an inbound call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Play another menu.
    Menu {
        /// Menu ID.
        id: Uuid,
    },
    /// Hand the call to an AI agent.
    Agent {
        /// Agent ID.
        id: Uuid,
        /// The agent's first words after the disclosure; default: the
        /// language's inbound greeting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        greeting: Option<String>,
    },
    /// Ring a team of staff.
    Team {
        /// Team ID.
        id: Uuid,
    },
    /// Say something, then hang up.
    Message {
        /// What to say.
        text: String,
    },
    /// Take a message (up to 90 seconds).
    Voicemail {
        /// Replaces the default "leave your message" line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    /// Hang up.
    Hangup,
}

impl Action {
    /// Short description for logs and the call record.
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Menu { .. } => "menu",
            Action::Agent { .. } => "agent",
            Action::Team { .. } => "team",
            Action::Message { .. } => "message",
            Action::Voicemail { .. } => "voicemail",
            Action::Hangup => "hangup",
        }
    }
}

/// One key in a menu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuOption {
    /// `0`-`9`, `*` or `#`.
    pub digit: String,
    /// What the option is, e.g. "Sales" (shown on the call record).
    pub label: String,
    /// What pressing it does.
    pub action: Action,
}

/// A stored menu.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Menu {
    /// ID.
    pub id: Uuid,
    /// Name.
    pub name: String,
    /// BCP-47 language of the prompt.
    pub language: String,
    /// Speaker override.
    pub voice: Option<String>,
    /// Everything the caller hears.
    pub prompt: String,
    /// Options as stored.
    pub options: sqlx::types::Json<Vec<MenuOption>>,
    /// After `repeats` plays with no key.
    pub no_input: sqlx::types::Json<Action>,
    /// Said for an unknown key.
    pub invalid_text: String,
    /// Times the prompt plays before `no_input`.
    pub repeats: i32,
    /// Wait for a key after the prompt.
    pub timeout_secs: i32,
}

/// Loads a menu of the organisation.
pub async fn load_menu(state: &AppState, tenant: TenantId, id: Uuid) -> Result<Menu, AppError> {
    sqlx::query_as(
        "SELECT id, name, language, voice, prompt, options, no_input, invalid_text, repeats, timeout_secs \
         FROM ivr_menus WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found("IVR menu not found"))
}

/// Checks an action: referenced menus, agents and teams must belong to the
/// organisation, and texts must be sensible.
pub async fn validate_action(
    state: &AppState,
    tenant: TenantId,
    action: &Action,
) -> Result<(), AppError> {
    let exists = |table: &'static str, id: Uuid| {
        let db = state.db.clone();
        async move {
            let row: Option<(Uuid,)> = sqlx::query_as(&format!(
                "SELECT id FROM {table} WHERE id = $1 AND tenant_id = $2"
            ))
            .bind(id)
            .bind(tenant.0)
            .fetch_optional(&db)
            .await?;
            Ok::<bool, AppError>(row.is_some())
        }
    };
    match action {
        Action::Menu { id } => {
            if !exists("ivr_menus", *id).await? {
                return Err(AppError::bad_request("that menu does not exist"));
            }
        }
        Action::Agent { id, greeting } => {
            if !exists("agents", *id).await? {
                return Err(AppError::bad_request("that agent does not exist"));
            }
            if let Some(g) = greeting {
                super::calls::check_greeting(g)?;
            }
        }
        Action::Team { id } => {
            if !exists("teams", *id).await? {
                return Err(AppError::bad_request("that team does not exist"));
            }
        }
        Action::Message { text } => {
            let n = text.trim().chars().count();
            if n == 0 || n > 500 {
                return Err(AppError::bad_request("a message must be 1-500 characters"));
            }
        }
        Action::Voicemail { prompt } => {
            if prompt.as_ref().is_some_and(|p| p.chars().count() > 300) {
                return Err(AppError::bad_request(
                    "a voicemail prompt must be at most 300 characters",
                ));
            }
        }
        Action::Hangup => {}
    }
    Ok(())
}

/// Checks a menu's options: valid keys, no key twice, sensible labels.
pub fn check_options(options: &[MenuOption]) -> Result<(), AppError> {
    let mut seen = std::collections::HashSet::new();
    for o in options {
        let ok = o.digit.len() == 1
            && o.digit
                .chars()
                .all(|c| c.is_ascii_digit() || c == '*' || c == '#');
        if !ok {
            return Err(AppError::bad_request(format!(
                "`{}` is not a key; use 0-9, * or #",
                o.digit
            )));
        }
        if !seen.insert(o.digit.as_str()) {
            return Err(AppError::bad_request(format!(
                "key {} is used twice",
                o.digit
            )));
        }
        let n = o.label.trim().chars().count();
        if n == 0 || n > 60 {
            return Err(AppError::bad_request(
                "each option needs a label of 1-60 characters",
            ));
        }
    }
    if options.len() > 12 {
        return Err(AppError::bad_request("a menu has at most 12 options"));
    }
    Ok(())
}

/// The call's audio stream, as seen by sessions (IVR, voicemail, queue).
pub struct Media {
    /// Caller audio, key presses, playback marks.
    pub rx: mpsc::Receiver<MediaIn>,
    /// Audio and control to the caller.
    pub tx: mpsc::Sender<MediaOut>,
}

/// What the menus decided.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Do this next (never `Menu`).
    Route(Action),
    /// The caller hung up.
    Gone,
}

/// What the caller did while a clip played or we waited.
#[derive(Debug, PartialEq)]
pub(crate) enum Heard {
    Key(String),
    Done,
    Gone,
}

/// Plays clips on the stream and listens for keys.
pub(crate) struct Speaker {
    playout: Playout,
    events: mpsc::Receiver<PlayoutEvent>,
    next_id: u64,
}

impl Speaker {
    pub(crate) fn new(state: &AppState, media: &Media) -> Self {
        let (playout, events) = Playout::spawn(media.tx.clone(), state.pipeline.playout_lead);
        Self {
            playout,
            events,
            next_id: 1_000_000,
        }
    }

    /// Plays `clip`; a key press stops it. Returns when it has played, a key
    /// was pressed or the caller hung up.
    pub(crate) async fn play(&mut self, media: &mut Media, clip: &Bytes) -> Heard {
        if clip.is_empty() {
            return Heard::Done;
        }
        self.next_id += 1;
        self.playout.play_clip(self.next_id, clip.clone()).await;
        loop {
            tokio::select! {
                ev = self.events.recv() => match ev {
                    Some(PlayoutEvent::Drained) => return Heard::Done,
                    Some(_) => {}
                    None => return Heard::Gone,
                },
                m = media.rx.recv() => match m {
                    None => return Heard::Gone,
                    Some(MediaIn::Dtmf(d)) => {
                        let _ = self.playout.clear().await;
                        let _ = media.tx.send(MediaOut::Clear).await;
                        return Heard::Key(d);
                    }
                    Some(_) => {}
                },
            }
        }
    }

    /// Waits up to `wait` for a key.
    pub(crate) async fn listen(media: &mut Media, wait: Duration) -> Heard {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            match tokio::time::timeout_at(deadline, media.rx.recv()).await {
                Err(_) => return Heard::Done,
                Ok(None) => return Heard::Gone,
                Ok(Some(MediaIn::Dtmf(d))) => return Heard::Key(d),
                Ok(Some(_)) => {}
            }
        }
    }

    /// Stops playback (before another session takes the stream).
    pub(crate) async fn stop(&self, media: &Media) {
        let _ = self.playout.clear().await;
        let _ = media.tx.send(MediaOut::Clear).await;
    }
}

/// The organisation's recording of `text`, else speech for it in
/// `language` (cached after the first time). Returns
/// the audio and what synthesizing it cost (0 when cached).
pub(crate) async fn say(
    state: &AppState,
    tenant: TenantId,
    language: &str,
    voice: Option<&str>,
    text: &str,
) -> (Bytes, f64) {
    // The organisation's own recording of this line wins.
    if let Some(audio) = state.recordings.find(state, tenant, text).await {
        return (audio, 0.0);
    }
    let v = state
        .assets
        .voices
        .resolve(language, &state.config.sarvam.tts_model, voice);
    match state
        .lines
        .get_or_synthesize_billed(tenant, &v, text.trim())
        .await
    {
        Ok(found) => found,
        Err(e) => {
            tracing::warn!(error = %e, "IVR line could not be synthesized");
            (Bytes::new(), 0.0)
        }
    }
}

/// Most menus a call may pass through (menus can link to each other).
const MAX_HOPS: usize = 12;

/// Runs menus from `start` until the caller picks a destination, nothing
/// is pressed, or the caller hangs up. Appends each key press to `path`;
/// `tts_cost` collects synthesis cost of new prompts; `language` ends as the
/// last menu's language (for what is said next).
pub async fn run_menus(
    state: &AppState,
    tenant: TenantId,
    start: Uuid,
    media: &mut Media,
    path: &mut Vec<Value>,
    tts_cost: &mut f64,
    language: &mut String,
) -> Decision {
    let began = Instant::now();
    let mut speaker = Speaker::new(state, media);
    let mut menu_id = start;
    for _ in 0..MAX_HOPS {
        let menu = match load_menu(state, tenant, menu_id).await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(menu = %menu_id, error = %e, "IVR menu missing; hanging up");
                return Decision::Route(Action::Hangup);
            }
        };
        language.clone_from(&menu.language);
        let (prompt, c1) = say(
            state,
            tenant,
            &menu.language,
            menu.voice.as_deref(),
            &menu.prompt,
        )
        .await;
        *tts_cost += c1;
        let mut invalid: Option<Bytes> = None;
        let mut next: Option<Action> = None;
        let mut plays = 0;
        while plays < menu.repeats.max(1) {
            plays += 1;
            let mut heard = speaker.play(media, &prompt).await;
            if heard == Heard::Done {
                heard =
                    Speaker::listen(media, Duration::from_secs(menu.timeout_secs.max(2) as u64))
                        .await;
            }
            match heard {
                Heard::Gone => return Decision::Gone,
                Heard::Done => {}
                Heard::Key(digit) => {
                    let chosen = menu.options.0.iter().find(|o| o.digit == digit);
                    path.push(json!({
                        "menu": menu.name,
                        "digit": digit,
                        "label": chosen.map(|o| o.label.clone()),
                        "at_ms": began.elapsed().as_millis() as u64,
                    }));
                    if let Some(o) = chosen {
                        next = Some(o.action.clone());
                        break;
                    }
                    // Not an option: say so and play the menu again.
                    if invalid.is_none() {
                        let text = if menu.invalid_text.trim().is_empty() {
                            state.assets.lines(&menu.language).invalid_key.clone()
                        } else {
                            menu.invalid_text.clone()
                        };
                        let (clip, c) =
                            say(state, tenant, &menu.language, menu.voice.as_deref(), &text).await;
                        *tts_cost += c;
                        invalid = Some(clip);
                    }
                    if let Some(clip) = &invalid {
                        if speaker.play(media, clip).await == Heard::Gone {
                            return Decision::Gone;
                        }
                    }
                }
            }
        }
        let action = next.unwrap_or_else(|| {
            path.push(json!({
                "menu": menu.name,
                "digit": null,
                "label": "No key pressed",
                "at_ms": began.elapsed().as_millis() as u64,
            }));
            menu.no_input.0.clone()
        });
        match action {
            Action::Menu { id } => menu_id = id,
            other => {
                speaker.stop(media).await;
                return Decision::Route(other);
            }
        }
    }
    tracing::warn!(menu = %start, "IVR menus loop; hanging up");
    Decision::Route(Action::Hangup)
}

/// A short tone before a voicemail, as 8 kHz μ-law.
pub(crate) fn beep() -> Bytes {
    let n = 8000 * 4 / 10;
    let samples: Vec<u8> = (0..n)
        .map(|i| {
            let t = i as f32 / 8000.0;
            let v = (t * 1000.0 * std::f32::consts::TAU).sin() * 8000.0;
            audio::mulaw::encode(v as i16)
        })
        .collect();
    Bytes::from(samples)
}

/// Longest voicemail.
const VOICEMAIL_MAX: Duration = Duration::from_secs(90);
/// Silence that ends a voicemail once the caller has spoken.
const VOICEMAIL_SILENCE: Duration = Duration::from_secs(6);

/// Plays the prompt and a tone, then keeps the caller's audio until they
/// press `#`, stay silent, hang up, or 90 s pass. Returns the μ-law audio.
pub async fn take_voicemail(
    state: &AppState,
    tenant: TenantId,
    language: &str,
    prompt: Option<&str>,
    media: &mut Media,
    tts_cost: &mut f64,
) -> Vec<u8> {
    let mut speaker = Speaker::new(state, media);
    let text = prompt
        .map(str::to_owned)
        .unwrap_or_else(|| state.assets.lines(language).voicemail_prompt.clone());
    let (clip, c) = say(state, tenant, language, None, &text).await;
    *tts_cost += c;
    if speaker.play(media, &clip).await == Heard::Gone {
        return Vec::new();
    }
    if speaker.play(media, &beep()).await == Heard::Gone {
        return Vec::new();
    }
    let mut audio = Vec::with_capacity(8000 * 30);
    let deadline = tokio::time::Instant::now() + VOICEMAIL_MAX;
    let mut spoke = false;
    let mut last_voice = tokio::time::Instant::now();
    loop {
        let wait = if spoke {
            (last_voice + VOICEMAIL_SILENCE).min(deadline)
        } else {
            deadline
        };
        match tokio::time::timeout_at(wait, media.rx.recv()).await {
            Err(_) | Ok(None) => break,
            Ok(Some(MediaIn::Dtmf(d))) if d == "#" => break,
            Ok(Some(MediaIn::Audio(frame))) => {
                if loud(&frame) {
                    spoke = true;
                    last_voice = tokio::time::Instant::now();
                }
                audio.extend_from_slice(&frame);
            }
            Ok(Some(_)) => {}
        }
    }
    audio
}

/// Whether a μ-law frame holds more than background noise.
pub(crate) fn loud(frame: &[u8]) -> bool {
    if frame.is_empty() {
        return false;
    }
    let energy: f64 = frame
        .iter()
        .map(|&b| {
            let s = f64::from(audio::mulaw::decode(b));
            s * s
        })
        .sum::<f64>()
        / frame.len() as f64;
    energy.sqrt() > 600.0
}

/// Plays one clip and waits until it has played (or the caller hung up).
pub async fn say_and_wait(
    state: &AppState,
    tenant: TenantId,
    language: &str,
    text: &str,
    media: &mut Media,
    tts_cost: &mut f64,
) {
    let mut speaker = Speaker::new(state, media);
    let (clip, c) = say(state, tenant, language, None, text).await;
    *tts_cost += c;
    // A key press does not end a closing message: it plays again.
    while let Heard::Key(_) = speaker.play(media, &clip).await {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_round_trip() {
        let id = Uuid::now_v7();
        let a: Action = serde_json::from_value(json!({"type": "agent", "id": id})).unwrap();
        assert_eq!(a, Action::Agent { id, greeting: None });
        assert_eq!(
            serde_json::to_value(&Action::Hangup).unwrap(),
            json!({"type": "hangup"})
        );
        assert!(serde_json::from_value::<Action>(json!({"type": "sms"})).is_err());
        assert!(
            serde_json::from_value::<Action>(json!({"type": "message", "text": "Hi", "x": 1}))
                .is_err()
        );
    }

    #[test]
    fn options_are_checked() {
        let opt = |d: &str| MenuOption {
            digit: d.into(),
            label: "Sales".into(),
            action: Action::Hangup,
        };
        assert!(check_options(&[opt("1"), opt("#")]).is_ok());
        assert!(check_options(&[opt("1"), opt("1")]).is_err());
        assert!(check_options(&[opt("12")]).is_err());
        assert!(check_options(&[opt("a")]).is_err());
    }

    #[test]
    fn beep_is_audible() {
        let b = beep();
        assert_eq!(b.len(), 3200);
        assert!(loud(&b[..160]));
        assert!(!loud(&[0xFF; 160]));
    }
}
