//! Mirai Voice Infra TTS (`mira-tts`) over HTTP, with a per-clause fallback.
//!
//! Protocol (docs.miraiminds.co, checked 2026-12-03): `POST {base}/v1/audio/speech`,
//! header `Authorization: Bearer <key>`, JSON `{model, voice, input,
//! response_format, speed, language}`. `response_format: "ulaw_8000"` returns
//! headerless μ-law 8 kHz, streamed as it is made: exactly what Plivo plays.
//!
//! HTTP, not Mirai's WebSocket: the socket is billed per minute it is open
//! (₹0.90/min), and the pipeline keeps two TTS sessions open for the whole
//! call. Over HTTP a session costs nothing while idle and each clause is
//! billed per character (₹1.80 per 1,000), never for audio cut short.
//!
//! A session keeps up to [`MAX_IN_FLIGHT`] clauses synthesizing at once and
//! hands their audio out in clause order. `Close` (barge-in) drops the
//! requests in flight. A clause Mirai cannot speak (error, timeout, no key)
//! is spoken by the fallback provider with the language's fallback voice,
//! so the caller never hears silence because of Mirai.

use std::{collections::HashMap, collections::VecDeque, sync::Arc, time::Duration};

use async_trait::async_trait;
use bytes::Bytes;
use common::assets::{Voice, MIRAI_MODEL};
use futures_util::StreamExt;
use serde_json::json;
use tokio::{sync::mpsc, task::JoinHandle};

use crate::{
    tts::{synthesize, TtsCommand, TtsEvent, TtsProvider, TtsSession},
    ProviderError,
};

/// Clauses synthesizing at once per session (the next one is ready when
/// the current one ends, so there is no gap between clauses).
pub const MAX_IN_FLIGHT: usize = 2;
/// Time allowed until the response headers arrive.
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(5);
/// No answer from Mirai after this long: send the same request again.
/// Mirai usually answers in about 0.15 s.
const HEDGE_AFTER: Duration = Duration::from_millis(700);
/// Time allowed between two pieces of a clause's audio.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(5);
/// Time allowed for a whole clause from the fallback provider.
const FALLBACK_TIMEOUT: Duration = Duration::from_secs(10);
/// Mirai refuses longer input.
const MAX_INPUT_CHARS: usize = 2000;

/// Settings for [`MiraiTts`].
#[derive(Debug, Clone)]
pub struct MiraiTtsConfig {
    /// API base, e.g. `https://sandbox.voice.miraiminds.co`.
    pub base_url: String,
    /// API key; `None` sends every clause to the fallback.
    pub api_key: Option<String>,
}

/// Where a clause goes when Mirai cannot speak it.
#[derive(Clone)]
pub struct Fallback {
    /// The other provider (Sarvam).
    pub provider: Arc<dyn TtsProvider>,
    /// The voice to use there, by language.
    pub voices: HashMap<String, Voice>,
}

impl std::fmt::Debug for Fallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fallback")
            .field("provider", &self.provider.name())
            .field("languages", &self.voices.len())
            .finish()
    }
}

/// Mirai TTS provider.
#[derive(Debug, Clone)]
pub struct MiraiTts {
    http: reqwest::Client,
    config: Arc<MiraiTtsConfig>,
    fallback: Option<Fallback>,
}

impl MiraiTts {
    /// Creates the provider. `http` should keep connections alive.
    pub fn new(http: reqwest::Client, config: MiraiTtsConfig, fallback: Option<Fallback>) -> Self {
        Self {
            http,
            config: Arc::new(config),
            fallback,
        }
    }
}

fn record(what: &'static str, code: &str) {
    metrics::counter!(
        "voice_tts_provider_events_total",
        "provider" => "mirai",
        "event" => what,
        "code" => code.to_owned()
    )
    .increment(1);
}

/// The JSON body for one clause.
fn request_body(voice: &Voice, text: &str) -> serde_json::Value {
    let mut body = json!({
        "model": MIRAI_MODEL,
        "voice": voice.speaker,
        "input": text,
        "response_format": "ulaw_8000",
        "speed": voice.pace.clamp(0.5, 2.0),
    });
    // Mirai reads Devanagari as Hindi unless told it is Marathi.
    if voice.language.starts_with("mr") {
        body["language"] = json!("mr");
    }
    body
}

/// A piece of one clause's synthesis.
enum Piece {
    Audio(Bytes),
    End(Result<(), ProviderError>),
}

/// One clause being synthesized.
struct Job {
    id: u64,
    text: String,
    voice: Voice,
    rx: mpsc::Receiver<Piece>,
    task: JoinHandle<()>,
}

/// Synthesizes one clause on Mirai, sending its audio to `tx` as it arrives.
async fn fetch(
    http: reqwest::Client,
    config: Arc<MiraiTtsConfig>,
    voice: Voice,
    text: String,
    tx: mpsc::Sender<Piece>,
) {
    let result = async {
        let Some(key) = config.api_key.as_deref() else {
            return Err(ProviderError::NotConfigured("mirai"));
        };
        if text.chars().count() > MAX_INPUT_CHARS {
            return Err(ProviderError::Protocol(
                "clause too long for Mirai".to_owned(),
            ));
        }
        let body = request_body(&voice, &text);
        let send = || {
            http.post(format!("{}/v1/audio/speech", config.base_url))
                .bearer_auth(key)
                .json(&body)
                .send()
        };
        // Hedge: a request with no answer after HEDGE_AFTER gets a twin and
        // the first to answer wins. The loser is dropped before its audio
        // is done, and Mirai bills only completed audio. A slow Mirai
        // request had left the agent silent mid-reply (2026-12-04).
        let hedged = async {
            let first = send();
            tokio::pin!(first);
            tokio::select! {
                r = &mut first => r,
                () = tokio::time::sleep(HEDGE_AFTER) => {
                    record("hedge", "sent");
                    let second = send();
                    tokio::pin!(second);
                    tokio::select! {
                        r = &mut first => r,
                        r = &mut second => {
                            record("hedge", "won");
                            r
                        }
                    }
                }
            }
        };
        let resp = tokio::time::timeout(FIRST_BYTE_TIMEOUT, hedged)
            .await
            .map_err(|_| ProviderError::Timeout)??;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Status {
                status: status.as_u16(),
                body: body.chars().take(200).collect(),
            });
        }
        if let Some(enc) = resp.headers().get("x-audio-encoding") {
            if enc.to_str().unwrap_or_default() != "mulaw" {
                return Err(ProviderError::Protocol(format!(
                    "unexpected encoding {enc:?}"
                )));
            }
        }
        let mut stream = resp.bytes_stream();
        let mut any = false;
        loop {
            match tokio::time::timeout(CHUNK_TIMEOUT, stream.next()).await {
                Err(_) => return Err(ProviderError::Timeout),
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(e.into()),
                Ok(Some(Ok(chunk))) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    any = true;
                    if tx.send(Piece::Audio(chunk)).await.is_err() {
                        return Ok(()); // the session is gone
                    }
                }
            }
        }
        if any {
            Ok(())
        } else {
            Err(ProviderError::Protocol("no audio returned".to_owned()))
        }
    }
    .await;
    let _ = tx.send(Piece::End(result)).await;
}

#[async_trait]
impl TtsProvider for MiraiTts {
    fn name(&self) -> &'static str {
        "mirai"
    }

    async fn open(&self, voice: &Voice) -> Result<TtsSession, ProviderError> {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<TtsCommand>(64);
        let (evt_tx, evt_rx) = mpsc::channel::<TtsEvent>(256);
        let http = self.http.clone();
        let config = self.config.clone();
        let fallback = self.fallback.clone();
        let mut current = voice.clone();

        tokio::spawn(async move {
            // Clauses waiting to start, then clauses synthesizing (in order).
            let mut waiting: VecDeque<(u64, String, Voice)> = VecDeque::new();
            let mut running: VecDeque<Job> = VecDeque::new();
            // A clause whose audio has started cannot switch to the fallback
            // halfway; it ends where Mirai stopped.
            let mut head_started = false;
            'session: loop {
                while running.len() < MAX_IN_FLIGHT {
                    let Some((id, text, voice)) = waiting.pop_front() else {
                        break;
                    };
                    let (tx, rx) = mpsc::channel(64);
                    let task = tokio::spawn(fetch(
                        http.clone(),
                        config.clone(),
                        voice.clone(),
                        text.clone(),
                        tx,
                    ));
                    running.push_back(Job {
                        id,
                        text,
                        voice,
                        rx,
                        task,
                    });
                }
                let piece = tokio::select! {
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            None | Some(TtsCommand::Close) => break 'session,
                            Some(TtsCommand::Configure(v)) => current = v,
                            Some(TtsCommand::Speak { id, text }) => {
                                waiting.push_back((id, text, current.clone()));
                            }
                        }
                        continue;
                    }
                    piece = async { running.front_mut()?.rx.recv().await }, if !running.is_empty() => piece,
                };
                let Some(head) = running.front() else {
                    continue;
                };
                let id = head.id;
                match piece {
                    Some(Piece::Audio(data)) => {
                        head_started = true;
                        if evt_tx.send(TtsEvent::Audio { id, data }).await.is_err() {
                            break 'session;
                        }
                        continue;
                    }
                    Some(Piece::End(Ok(()))) => {}
                    Some(Piece::End(Err(e))) => {
                        let code = e.metric_code();
                        record("error", &code);
                        tracing::warn!(error = %e, clause = id, "mirai tts failed");
                        let fb = fallback.as_ref().and_then(|f| {
                            f.voices.get(&head.voice.language).map(|v| (f, v.clone()))
                        });
                        match fb {
                            Some((f, fb_voice)) if !head_started => {
                                record("fallback", &code);
                                let text = head.text.clone();
                                // The next clause keeps synthesizing meanwhile,
                                // and a barge-in still closes the session at once.
                                let synth =
                                    synthesize(&*f.provider, &fb_voice, &text, FALLBACK_TIMEOUT);
                                tokio::pin!(synth);
                                let result = loop {
                                    tokio::select! {
                                        r = &mut synth => break r,
                                        cmd = cmd_rx.recv() => match cmd {
                                            None | Some(TtsCommand::Close) => break 'session,
                                            Some(TtsCommand::Configure(v)) => current = v,
                                            Some(TtsCommand::Speak { id, text }) => {
                                                waiting.push_back((id, text, current.clone()));
                                            }
                                        },
                                    }
                                };
                                match result {
                                    Ok(data) => {
                                        if evt_tx.send(TtsEvent::Audio { id, data }).await.is_err()
                                        {
                                            break 'session;
                                        }
                                    }
                                    Err(e2) => {
                                        record("fallback_error", &e2.metric_code());
                                        let _ = evt_tx
                                            .send(TtsEvent::Error {
                                                message: format!("mirai: {e}; fallback: {e2}"),
                                                fatal: false,
                                            })
                                            .await;
                                    }
                                }
                            }
                            _ => {
                                let _ = evt_tx
                                    .send(TtsEvent::Error {
                                        message: format!("mirai: {e}"),
                                        fatal: false,
                                    })
                                    .await;
                            }
                        }
                    }
                    // The fetch task ended without a result (cannot happen
                    // unless it panicked): close the clause out.
                    None => record("error", "lost"),
                }
                running.pop_front();
                head_started = false;
                if evt_tx.send(TtsEvent::Done { id }).await.is_err() {
                    break 'session;
                }
            }
            for job in running {
                job.task.abort();
            }
        });

        Ok(TtsSession {
            model: voice.model.clone(),
            commands: cmd_tx,
            events: evt_rx,
        })
    }
}

/// Sends `mira-tts` voices to Mirai and every other model to `other`.
#[derive(Clone)]
pub struct RoutedTts {
    mirai: Arc<dyn TtsProvider>,
    other: Arc<dyn TtsProvider>,
}

impl RoutedTts {
    /// Creates the router.
    pub fn new(mirai: Arc<dyn TtsProvider>, other: Arc<dyn TtsProvider>) -> Self {
        Self { mirai, other }
    }
}

impl std::fmt::Debug for RoutedTts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutedTts").finish_non_exhaustive()
    }
}

#[async_trait]
impl TtsProvider for RoutedTts {
    fn name(&self) -> &'static str {
        "routed"
    }

    async fn open(&self, voice: &Voice) -> Result<TtsSession, ProviderError> {
        if voice.model == MIRAI_MODEL {
            self.mirai.open(voice).await
        } else {
            self.other.open(voice).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeTts;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn voice(lang: &str) -> Voice {
        Voice {
            language: lang.into(),
            model: MIRAI_MODEL.into(),
            speaker: "neha".into(),
            pace: 1.1,
        }
    }

    #[test]
    fn body_shape() {
        let b = request_body(&voice("hi-IN"), "नमस्ते");
        assert_eq!(b["model"], "mira-tts");
        assert_eq!(b["voice"], "neha");
        assert_eq!(b["input"], "नमस्ते");
        assert_eq!(b["response_format"], "ulaw_8000");
        assert!((b["speed"].as_f64().unwrap() - 1.1).abs() < 1e-6);
        assert!(b.get("language").is_none());
        assert_eq!(request_body(&voice("mr-IN"), "नमस्कार")["language"], "mr");
    }

    /// A fake Mirai: answers with the clause text as its "audio". Input
    /// containing `slow` waits 300 ms first, `fail` gets a 503 and `broke`
    /// a 402. The first request containing `stuck` waits 4 s (the hedge
    /// must answer it); later ones answer at once.
    async fn fake_mirai() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stuck_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let stuck_seen = stuck_seen.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let body = loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                            continue;
                        };
                        let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                        let len: usize = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse().ok())
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break buf[end + 4..end + 4 + len].to_vec();
                        }
                    };
                    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let input = v["input"].as_str().unwrap_or_default().to_owned();
                    let auth_ok = String::from_utf8_lossy(&buf).contains("Bearer test-key");
                    let reply = if !auth_ok {
                        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    } else if input.contains("fail") {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    } else if input.contains("broke") {
                        "HTTP/1.1 402 Payment Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    } else {
                        if input.contains("slow") {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                        }
                        if input.contains("stuck")
                            && stuck_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                        {
                            tokio::time::sleep(Duration::from_secs(4)).await;
                        }
                        format!(
                            "HTTP/1.1 200 OK\r\nX-Audio-Encoding: mulaw\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{input}",
                            input.len()
                        )
                    };
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn provider(base: String, key: Option<&str>, fallback: Option<FakeTts>) -> MiraiTts {
        let fb = fallback.map(|f| Fallback {
            provider: Arc::new(f),
            voices: HashMap::from([(
                "hi-IN".to_owned(),
                Voice {
                    language: "hi-IN".into(),
                    model: "bulbul:v4-flash".into(),
                    speaker: "aparna_hi_customer".into(),
                    pace: 1.0,
                },
            )]),
        });
        MiraiTts::new(
            reqwest::Client::new(),
            MiraiTtsConfig {
                base_url: base,
                api_key: key.map(str::to_owned),
            },
            fb,
        )
    }

    /// Speaks `texts` and collects (id, audio as text) per clause plus errors.
    async fn speak(p: &MiraiTts, texts: &[&str]) -> (Vec<(u64, String)>, Vec<String>) {
        let mut s = p.open(&voice("hi-IN")).await.unwrap();
        for (i, t) in texts.iter().enumerate() {
            s.commands
                .send(TtsCommand::Speak {
                    id: i as u64,
                    text: (*t).to_owned(),
                })
                .await
                .unwrap();
        }
        let mut audio: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut errors = Vec::new();
        let mut done = 0;
        while done < texts.len() {
            let ev = tokio::time::timeout(Duration::from_secs(5), s.events.recv())
                .await
                .expect("event in time")
                .expect("session open");
            match ev {
                TtsEvent::Audio { id, data } => match audio.last_mut() {
                    Some((last, buf)) if *last == id => buf.extend_from_slice(&data),
                    _ => audio.push((id, data.to_vec())),
                },
                TtsEvent::Done { .. } => done += 1,
                TtsEvent::Error { message, .. } => errors.push(message),
            }
        }
        let _ = s.commands.send(TtsCommand::Close).await;
        (
            audio
                .into_iter()
                .map(|(id, b)| (id, String::from_utf8_lossy(&b).into_owned()))
                .collect(),
            errors,
        )
    }

    #[tokio::test]
    async fn clauses_come_out_in_order_even_when_the_first_is_slow() {
        let p = provider(fake_mirai().await, Some("test-key"), None);
        let (audio, errors) = speak(&p, &["slow one", "two", "three"]).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            audio,
            vec![
                (0, "slow one".into()),
                (1, "two".into()),
                (2, "three".into())
            ]
        );
    }

    #[tokio::test]
    async fn a_stuck_request_is_answered_by_its_hedge() {
        let p = provider(fake_mirai().await, Some("test-key"), None);
        let started = std::time::Instant::now();
        let (audio, errors) = speak(&p, &["stuck one"]).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(audio, vec![(0, "stuck one".into())]);
        // Answered by the twin sent after 0.7 s, not after the 4 s wait.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_failed_clause_is_spoken_by_the_fallback() {
        let fake = FakeTts::default();
        let p = provider(fake_mirai().await, Some("test-key"), Some(fake.clone()));
        let (audio, errors) = speak(&p, &["one", "fail here", "three"]).await;
        assert!(errors.is_empty(), "{errors:?}");
        let ids: Vec<u64> = audio.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [0, 1, 2], "every clause has audio, in order");
        assert_eq!(fake.spoken(), ["fail here"]);
        assert_eq!(*lock_speakers(&fake), ["aparna_hi_customer"]);
    }

    fn lock_speakers(f: &FakeTts) -> std::sync::MutexGuard<'_, Vec<String>> {
        f.speakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[tokio::test]
    async fn without_a_key_everything_goes_to_the_fallback() {
        let fake = FakeTts::default();
        let p = provider(fake_mirai().await, None, Some(fake.clone()));
        let (audio, errors) = speak(&p, &["one", "two"]).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(audio.len(), 2);
        assert_eq!(fake.spoken(), ["one", "two"]);
    }

    #[tokio::test]
    async fn without_a_fallback_an_error_is_reported_and_the_clause_ends() {
        let p = provider(fake_mirai().await, Some("test-key"), None);
        let (audio, errors) = speak(&p, &["broke", "two"]).await;
        assert_eq!(audio, vec![(1, "two".into())]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("402"), "{errors:?}");
    }

    #[tokio::test]
    async fn close_stops_the_session() {
        let p = provider(fake_mirai().await, Some("test-key"), None);
        let mut s = p.open(&voice("hi-IN")).await.unwrap();
        s.commands
            .send(TtsCommand::Speak {
                id: 0,
                text: "slow".into(),
            })
            .await
            .unwrap();
        s.commands.send(TtsCommand::Close).await.unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(2), s.events.recv())
            .await
            .expect("closes in time");
        assert!(ev.is_none(), "no audio after Close: {ev:?}");
    }

    #[tokio::test]
    async fn router_picks_by_model() {
        let mirai = FakeTts::default();
        let other = FakeTts::default();
        let r = RoutedTts::new(Arc::new(mirai.clone()), Arc::new(other.clone()));
        r.open(&voice("hi-IN")).await.unwrap();
        let mut v = voice("pa-IN");
        v.model = "bulbul:v4-flash".into();
        r.open(&v).await.unwrap();
        assert_eq!(mirai.opened.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(other.opened.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}
