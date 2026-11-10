//! Connecting a customer and a staff member through this server.
//!
//! The staff member's mobile is rung from the organisation's number as a
//! second Plivo call ("leg") whose audio stream also comes here; frames are
//! relayed both ways. Because both voices pass through, each side is kept
//! as speech segments for a two-speaker transcript after the call.

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use common::{
    ids::{CallId, TenantId},
    mask::mask_phone,
    AppError, ErrorCode,
};
use pipeline::{
    playout::{Playout, PlayoutEvent},
    MediaIn, MediaOut,
};
use telephony::client::MakeCall;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::{
    ivr::{self, Media},
    postcall,
    registry::{CallPlan, CallSlot, LegMedia, LegPlan},
};
use crate::state::AppState;

/// India ringback (400 Hz, 25 Hz modulated; 0.4 s on, 0.2 off, 0.4 on,
/// 2 s off) as 8 kHz μ-law.
pub fn ringback() -> Bytes {
    let rate = 8000.0_f32;
    let on = |t: f32| (t < 0.4) || (0.6..1.0).contains(&t);
    let samples: Vec<u8> = (0..24_000)
        .map(|i| {
            let t = i as f32 / rate;
            let v = if on(t) {
                let carrier = (t * 400.0 * std::f32::consts::TAU).sin();
                let env = 0.5 + 0.5 * (t * 25.0 * std::f32::consts::TAU).sin();
                carrier * env * 5000.0
            } else {
                0.0
            };
            audio::mulaw::encode(v as i16)
        })
        .collect();
    Bytes::from(samples)
}

/// The organisation's hold sound (music or ringing) on one side while
/// something else happens; also notices that side hanging up.
pub struct Hold {
    playout: Playout,
    events: mpsc::Receiver<PlayoutEvent>,
    tone: Bytes,
    next: u64,
}

impl Hold {
    /// Starts the organisation's hold sound.
    pub async fn start(state: &AppState, tenant: TenantId, media: &Media) -> Self {
        let tone = super::hold_sound::for_tenant(state, tenant).await.clip();
        let (playout, events) = Playout::spawn(media.tx.clone(), state.pipeline.playout_lead);
        let mut hold = Self {
            playout,
            events,
            tone,
            next: 2_000_000,
        };
        hold.replay().await;
        hold
    }

    async fn replay(&mut self) {
        self.next += 1;
        self.playout.play_clip(self.next, self.tone.clone()).await;
    }

    /// Runs `fut` while the tone loops. `None` if this side hung up first.
    pub async fn wait<F: Future>(&mut self, media: &mut Media, fut: F) -> Option<F::Output> {
        tokio::pin!(fut);
        loop {
            tokio::select! {
                out = &mut fut => return Some(out),
                ev = self.events.recv() => {
                    if matches!(ev, Some(PlayoutEvent::Drained)) {
                        self.replay().await;
                    }
                }
                m = media.rx.recv() => {
                    // Audio and keys are ignored while on hold.
                    m.as_ref()?;
                }
            }
        }
    }

    /// Stops the tone.
    pub async fn stop(&self, media: &Media) {
        let _ = self.playout.clear().await;
        let _ = media.tx.send(MediaOut::Clear).await;
    }
}

/// A staff mobile being rung.
pub struct Leg {
    /// Leg ID (also its slot's ID).
    pub id: CallId,
    /// The leg's stream once answered; an error if it ended unanswered.
    pub rx: oneshot::Receiver<LegMedia>,
}

/// Rings `phone` from `from` as a leg of `call`.
#[allow(clippy::too_many_arguments)]
pub async fn dial_staff(
    state: &AppState,
    tenant: TenantId,
    call: CallId,
    user: Uuid,
    phone: &str,
    from: &str,
    ring_secs: u32,
) -> Result<Leg, AppError> {
    let Some(plivo) = state.plivo.clone() else {
        return Err(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "Plivo is not configured",
        ));
    };
    // A staff "mobile" is dialled by the platform like any other number.
    super::util::check_destination(&state.config.limits, phone, "the staff mobile")?;
    let id = CallId::new();
    sqlx::query("INSERT INTO call_legs (id, tenant_id, call_id, user_id, number) VALUES ($1, $2, $3, $4, $5)")
        .bind(id.0)
        .bind(tenant.0)
        .bind(call.0)
        .bind(user)
        .bind(phone)
        .execute(&state.db)
        .await?;
    let (plan, rx) = LegPlan::new(call, true);
    let slot = Arc::new(CallSlot::new(id, tenant, CallPlan::Leg(plan), 3600, false));
    state.calls.insert(slot.clone());
    let base = &state.config.public_base_url;
    let answer = format!("{base}/plivo/leg/answer/{id}");
    let ring = format!("{base}/plivo/leg/ring/{id}");
    let hangup = format!("{base}/plivo/leg/hangup/{id}");
    let placed = plivo
        .make_call(&MakeCall {
            from,
            to: phone,
            answer_url: &answer,
            answer_method: "POST",
            ring_url: &ring,
            ring_method: "POST",
            hangup_url: &hangup,
            hangup_method: "POST",
            time_limit: 3600,
            ring_timeout: ring_secs,
        })
        .await;
    match placed {
        Ok(resp) => {
            slot.set_request_uuid(&resp.request_uuid);
            tracing::info!(%call, leg = %id, to = %mask_phone(phone), "staff mobile rung");
            Ok(Leg { id, rx })
        }
        Err(e) => {
            state.calls.remove(id);
            let _ = sqlx::query(
                "UPDATE call_legs SET status = 'failed', ended_at = now() WHERE id = $1",
            )
            .bind(id.0)
            .execute(&state.db)
            .await;
            tracing::error!(%call, error = %e, "could not ring the staff mobile");
            Err(AppError::new(
                ErrorCode::ProviderError,
                "could not ring the staff member's phone",
            ))
        }
    }
}

/// Hangs up (or cancels, while it rings) any call or leg, and forgets it.
pub async fn hangup_any(state: &AppState, id: CallId, forget: bool) {
    let Some(slot) = state.calls.get(id) else {
        return;
    };
    if let Some(plivo) = &state.plivo {
        let result = match (slot.plivo_uuid(), slot.request_uuid()) {
            (Some(uuid), _) => plivo.hangup(&uuid).await,
            (None, Some(req)) => plivo.cancel_request(&req).await,
            _ => Ok(()),
        };
        if let Err(e) = result {
            tracing::warn!(call = %id, error = %e, "hangup failed");
        }
    }
    if forget {
        state.calls.remove(id);
    }
}

/// One side's speech, cut at pauses, for the transcript.
#[derive(Default)]
pub struct Track {
    /// `(start ms after connect, μ-law)`.
    pub segments: Vec<(u64, Vec<u8>)>,
    current: Option<Segment>,
    /// Bytes kept in `segments`.
    kept: usize,
}

struct Segment {
    start_ms: u64,
    audio: Vec<u8>,
    last_loud: Instant,
    loud_frames: u32,
}

/// Pause that ends a segment.
const SEGMENT_PAUSE: Duration = Duration::from_millis(900);
/// Longest segment (the batch STT takes at most 30 s).
const SEGMENT_MAX_BYTES: usize = 28 * 8000;
/// Shortest speech kept (10 frames = 0.2 s of voice).
const SEGMENT_MIN_LOUD: u32 = 10;
/// Most speech kept per side for the transcript (30 minutes, 14 MB), so a
/// very long call cannot exhaust memory; later speech is not transcribed.
const TRACK_MAX_BYTES: usize = 30 * 60 * 8000;

impl Track {
    fn push(&mut self, began: Instant, frame: &[u8]) {
        if self.kept >= TRACK_MAX_BYTES {
            return;
        }
        let loud = ivr::loud(frame);
        let now = Instant::now();
        match &mut self.current {
            None if loud => {
                self.current = Some(Segment {
                    start_ms: began.elapsed().as_millis() as u64,
                    audio: frame.to_vec(),
                    last_loud: now,
                    loud_frames: 1,
                });
            }
            None => {}
            Some(seg) => {
                seg.audio.extend_from_slice(frame);
                if loud {
                    seg.last_loud = now;
                    seg.loud_frames += 1;
                }
                if now.duration_since(seg.last_loud) > SEGMENT_PAUSE
                    || seg.audio.len() >= SEGMENT_MAX_BYTES
                {
                    self.flush();
                }
            }
        }
    }

    /// Ends the segment in progress.
    pub fn flush(&mut self) {
        if let Some(seg) = self.current.take() {
            if seg.loud_frames >= SEGMENT_MIN_LOUD {
                self.kept += seg.audio.len();
                self.segments.push((seg.start_ms, seg.audio));
            }
        }
    }
}

/// Who hung up first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The customer.
    Customer,
    /// The staff member.
    Staff,
    /// The call reached the longest it may last (the organisation's
    /// balance or the platform's limit).
    TimeUp,
}

/// Relays audio both ways until one side hangs up or `limit` passes.
/// Frames are dropped, never queued, if a side's socket falls behind.
pub async fn relay(
    customer: &mut Media,
    staff: &mut Media,
    tracks: &mut (Track, Track),
    limit: Duration,
) -> Ended {
    let began = Instant::now();
    let time_up = tokio::time::sleep(limit);
    tokio::pin!(time_up);
    let ended = loop {
        tokio::select! {
            () = &mut time_up => break Ended::TimeUp,
            m = customer.rx.recv() => match m {
                None => break Ended::Customer,
                Some(MediaIn::Audio(frame)) => {
                    tracks.0.push(began, &frame);
                    let _ = staff.tx.try_send(MediaOut::Play(frame));
                }
                Some(_) => {}
            },
            m = staff.rx.recv() => match m {
                None => break Ended::Staff,
                Some(MediaIn::Audio(frame)) => {
                    tracks.1.push(began, &frame);
                    let _ = customer.tx.try_send(MediaOut::Play(frame));
                }
                Some(_) => {}
            },
        }
    };
    tracks.0.flush();
    tracks.1.flush();
    ended
}

/// Says `text` to one side and waits until it has played.
pub async fn tell(
    state: &AppState,
    tenant: TenantId,
    language: &str,
    text: &str,
    media: &mut Media,
) {
    let mut tts = 0.0;
    ivr::say_and_wait(state, tenant, language, text, media, &mut tts).await;
    if tts > 0.0 {
        postcall::record_cost("tts", "tts_staff", tts);
    }
}

/// Staff calls: transcribes both sides, stores the turns in time order and
/// writes the summary. Without Sarvam (fake mode) each turn says how long
/// the speech was.
pub async fn transcribe_staff_call(
    state: &AppState,
    call: CallId,
    connected: chrono::DateTime<chrono::Utc>,
    tracks: (Track, Track),
) {
    use futures_util::StreamExt;

    let mut segs: Vec<(u64, &'static str, Vec<u8>)> = tracks
        .0
        .segments
        .into_iter()
        .map(|(t, a)| (t, "user", a))
        .chain(tracks.1.segments.into_iter().map(|(t, a)| (t, "staff", a)))
        .collect();
    segs.sort_by_key(|s| s.0);
    if segs.is_empty() {
        return;
    }
    let real = state.config.provider_mode != common::config::ProviderMode::Fake;
    let config = state
        .config
        .sarvam
        .api_key
        .as_ref()
        .filter(|_| real)
        .map(|key| providers::sarvam::SarvamBatchSttConfig {
            url: state.config.sarvam.stt_rest_url.clone(),
            model: state.config.sarvam.stt_rest_model.clone(),
            api_key: key.expose().to_owned(),
        });
    let clips: Vec<(usize, Vec<u8>)> = segs
        .iter()
        .enumerate()
        .map(|(i, s)| (i, s.2.clone()))
        .collect();
    let results: Vec<(usize, String, Option<String>, f64)> = futures_util::stream::iter(clips)
        .map(|(i, audio)| {
            let config = config.clone();
            let http = state.http.clone();
            async move {
                let secs = audio.len() as f64 / f64::from(audio::SAMPLE_RATE);
                match config {
                    Some(c) => match providers::sarvam::transcribe_wav(
                        &http,
                        &c,
                        audio::wav::mulaw_wav(&audio),
                    )
                    .await
                    {
                        Ok(r) => (i, r.transcript.trim().to_owned(), r.language_code, secs),
                        Err(e) => {
                            tracing::warn!(%call, error = %e, "staff call transcription failed");
                            (i, String::new(), None, 0.0)
                        }
                    },
                    None => (i, format!("(speech, {secs:.1} s)"), None, 0.0),
                }
            }
        })
        .buffer_unordered(4)
        .collect()
        .await;
    let mut billed = 0.0;
    let mut texts: Vec<Option<(String, Option<String>)>> = vec![None; segs.len()];
    for (i, text, lang, secs) in results {
        billed += secs;
        if !text.is_empty() {
            texts[i] = Some((text, lang));
        }
    }
    let mut seq = 0;
    for ((start_ms, role, audio), text) in segs.iter().zip(texts) {
        let Some((text, lang)) = text else { continue };
        let started = connected + chrono::Duration::milliseconds(*start_ms as i64);
        let ended = started + chrono::Duration::milliseconds((audio.len() / 8) as i64);
        let r = sqlx::query(
            "INSERT INTO call_turns (id, tenant_id, call_id, seq, role, text, language, interrupted, started_at, ended_at) \
             SELECT $1, tenant_id, id, $2, $3, $4, $5, false, $6, $7 FROM calls WHERE id = $8 \
             ON CONFLICT (call_id, seq) DO NOTHING",
        )
        .bind(Uuid::now_v7())
        .bind(seq)
        .bind(role)
        .bind(&text)
        .bind(lang)
        .bind(started)
        .bind(ended)
        .bind(call.0)
        .execute(&state.db)
        .await;
        if let Err(e) = r {
            tracing::warn!(%call, error = %e, "could not store a staff call turn");
        }
        seq += 1;
    }
    let cost = state.assets.pricing.stt_cost(billed);
    if cost > 0.0 {
        postcall::record_cost("stt", "stt_staff", cost);
        let _ = postcall::add_cost(state, call, "stt_staff", cost).await;
    }
    tracing::info!(%call, turns = seq, billed_seconds = billed, "staff call transcribed");
    if seq > 0 {
        if let Err(e) = postcall::extract(state, call).await {
            tracing::warn!(%call, error = %e, "staff call summary failed");
        }
    }
}

/// A staff click-to-call in progress.
pub struct ClickCall {
    /// The call (its slot is the customer leg).
    pub slot: Arc<CallSlot>,
    /// The customer's stream once they answer.
    pub customer: oneshot::Receiver<LegMedia>,
    /// Staff member.
    pub user: Uuid,
    /// Their mobile.
    pub phone: String,
    /// Customer number.
    pub to: String,
    /// The organisation's number (caller ID on both legs).
    pub from: String,
    /// Seconds to ring the customer.
    pub ring_secs: u32,
}

/// Click-to-call: rings the staff member's mobile, then the customer, and
/// connects them. Runs until the call ends.
pub async fn click_session(state: AppState, c: ClickCall) {
    let slot = c.slot.clone();
    let call = slot.id;
    let tenant = slot.tenant;
    let user = c.user;
    let fail = |reason: &'static str| {
        let state = state.clone();
        let slot = slot.clone();
        async move {
            let _ = sqlx::query(
                "UPDATE calls SET status = CASE WHEN status IN ('queued', 'ringing') THEN 'failed' ELSE status END, \
                   end_reason = COALESCE(end_reason, $2), ended_at = COALESCE(ended_at, now()) WHERE id = $1",
            )
            .bind(call.0)
            .bind(reason)
            .execute(&state.db)
            .await;
            super::billing::charge_call(&state.db, call).await;
            state.calls.remove(call);
            state.desk.call_done(user, call, false);
            tracing::info!(%call, reason, "click-to-call did not connect");
            let _ = slot;
        }
    };
    state.desk.set_busy(
        user,
        super::desk::Busy::Ringing(call),
        Some(serde_json::json!({ "call_id": call, "state": "ringing_you", "to": c.to })),
    );
    slot.set_stage(super::registry::Stage::now("ringing_staff"));
    let leg = match dial_staff(&state, tenant, call, user, &c.phone, &c.from, 30).await {
        Ok(l) => l,
        Err(_) => return fail("staff_dial_failed").await,
    };
    let leg_id = leg.id;
    let (mut staff, guard) = match tokio::time::timeout(Duration::from_secs(45), leg.rx).await {
        Ok(Ok(m)) => m,
        _ => {
            hangup_any(&state, leg_id, true).await;
            return fail("staff_no_answer").await;
        }
    };
    // Staff on the line: tell them, ring the customer, hold sound meanwhile.
    state.desk.set_busy(
        user,
        super::desk::Busy::OnCall(call),
        Some(serde_json::json!({ "call_id": call, "state": "dialing_customer", "to": c.to })),
    );
    slot.set_stage(super::registry::Stage::now("dialing"));
    tell(&state, tenant, "en-IN", "Connecting your call.", &mut staff).await;
    let mut hold = Hold::start(&state, tenant, &staff).await;
    let dialed = super::calls::dial(&state, &slot, &c.to, Some(&c.from), c.ring_secs).await;
    if dialed.is_err() {
        hold.stop(&staff).await;
        tell(
            &state,
            tenant,
            "en-IN",
            "The call could not be placed.",
            &mut staff,
        )
        .await;
        hangup_any(&state, leg_id, true).await;
        drop(guard);
        return fail("dial_failed").await;
    }
    let wait = Duration::from_secs(u64::from(c.ring_secs) + 20);
    let answered = hold
        .wait(&mut staff, tokio::time::timeout(wait, c.customer))
        .await;
    let (mut customer, customer_guard) = match answered {
        Some(Ok(Ok(m))) => m,
        None => {
            // The staff member hung up while it rang.
            hangup_any(&state, call, false).await;
            state.calls.remove(leg_id);
            drop(guard);
            return fail("staff_hung_up").await;
        }
        Some(_) => {
            hold.stop(&staff).await;
            tell(
                &state,
                tenant,
                "en-IN",
                "The customer did not answer.",
                &mut staff,
            )
            .await;
            hangup_any(&state, call, false).await;
            hangup_any(&state, leg_id, true).await;
            drop(guard);
            return fail("no_answer").await;
        }
    };
    hold.stop(&staff).await;
    let connected = chrono::Utc::now();
    let _ = sqlx::query("UPDATE calls SET connected_at = now(), status = 'in_progress', answered_at = COALESCE(answered_at, now()) WHERE id = $1")
        .bind(call.0)
        .execute(&state.db)
        .await;
    state.desk.set_busy(
        user,
        super::desk::Busy::OnCall(call),
        Some(serde_json::json!({ "call_id": call, "state": "connected", "to": c.to })),
    );
    slot.set_stage(super::registry::Stage::now("talking"));
    let mut tracks = (Track::default(), Track::default());
    let limit = Duration::from_secs(u64::from(slot.max_duration_secs));
    let ended = relay(&mut customer, &mut staff, &mut tracks, limit).await;
    match ended {
        Ended::Customer => hangup_any(&state, leg_id, true).await,
        Ended::Staff => {
            super::calls::hangup_line(&state, &slot).await;
            state.calls.remove(leg_id);
        }
        Ended::TimeUp => {
            super::calls::hangup_line(&state, &slot).await;
            hangup_any(&state, leg_id, true).await;
        }
    }
    drop(guard);
    drop(customer_guard);
    super::inbound::finish(&state, &slot, "completed").await;
    state.desk.call_done(user, call, true);
    transcribe_staff_call(&state, call, connected, tracks).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ringback_has_tone_and_silence() {
        let r = ringback();
        assert_eq!(r.len(), 24_000);
        assert!(ivr::loud(&r[..160]));
        assert!(!ivr::loud(&r[16_000..16_160]));
    }

    #[test]
    fn tracks_cut_speech_at_pauses() {
        let mut t = Track::default();
        let began = Instant::now();
        let loud = ringback().slice(0..160).to_vec();
        let quiet = vec![0xFF_u8; 160];
        for _ in 0..20 {
            t.push(began, &loud);
        }
        t.flush();
        t.push(began, &quiet);
        t.flush();
        assert_eq!(t.segments.len(), 1);
        assert_eq!(t.segments[0].1.len(), 3200);
        // Too short to be speech.
        for _ in 0..3 {
            t.push(began, &loud);
        }
        t.flush();
        assert_eq!(t.segments.len(), 1);
    }
}
