//! Server health for the Metrics page and for Prometheus/Grafana: CPU,
//! memory, live calls by stage, staff connections, database connections,
//! request rate and money held. Sampled every [`INTERVAL`] into
//!
//! - a 30-minute in-memory history, per organisation and for the whole
//!   server, read by `GET /v1/metrics` (the dashboard's Metrics page), and
//! - Prometheus gauges on `/metrics`.
//!
//! No request touches `/proc`; process figures are skipped on systems
//! without it.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use common::ids::TenantId;
use metrics::{counter, gauge};
use serde::Serialize;

use crate::state::AppState;

/// Time between samples.
pub const INTERVAL: Duration = Duration::from_secs(2);
/// Samples kept: 30 minutes.
const KEEP: usize = 900;

/// Stages a live call can be in (see `registry::Stage`); always published,
/// so a stage that empties drops to 0 instead of keeping its last value.
const STAGES: [&str; 11] = [
    "starting",
    "dialing",
    "ringing",
    "menu",
    "queue",
    "offered",
    "ringing_staff",
    "talking",
    "ai",
    "message",
    "voicemail",
];

/// Linux clock ticks per second for `/proc/*/stat` times.
const TICKS: f64 = 100.0;

/// HTTP requests answered (all routes), counted by the request middleware.
pub static HTTP_TOTAL: AtomicU64 = AtomicU64::new(0);
/// HTTP requests answered with a 5xx status.
pub static HTTP_5XX: AtomicU64 = AtomicU64::new(0);
/// Total HTTP handling time, microseconds.
pub static HTTP_MICROS: AtomicU64 = AtomicU64::new(0);

/// One organisation at one moment.
#[derive(Debug, Clone, Default, Serialize)]
pub struct OrgSample {
    /// Unix ms.
    pub t: i64,
    /// Live calls (a staff call with its mobile leg counts once).
    pub calls: usize,
    /// Live calls by stage.
    pub stages: BTreeMap<&'static str, usize>,
    /// Staff with a screen open.
    pub staff_connected: usize,
    /// Staff Online for calls.
    pub staff_online: usize,
    /// Staff offered, ringing or on a call.
    pub staff_busy: usize,
    /// Money set aside for live calls.
    pub held_rupees: f64,
}

/// The whole server at one moment.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ServerSample {
    /// Every organisation added up.
    #[serde(flatten)]
    pub all: OrgSample,
    /// CPU cores in use (average since the last sample).
    pub cpu_cores: f64,
    /// Resident memory.
    pub memory_bytes: f64,
    /// Staff mobile legs live (each staff call has one).
    pub staff_legs: usize,
    /// Open desk screens (web tabs and phones).
    pub screens: usize,
    /// Database connections in use.
    pub db_in_use: u32,
    /// Database connections open and idle.
    pub db_idle: u32,
    /// HTTP requests per second.
    pub http_rps: f64,
    /// HTTP 5xx responses per minute.
    pub http_5xx_per_min: f64,
    /// Average HTTP response time, ms.
    pub http_avg_ms: f64,
    /// Open files and sockets.
    pub open_fds: u64,
}

struct Entry {
    server: ServerSample,
    orgs: HashMap<TenantId, OrgSample>,
}

/// Fixed facts about the server, for the page header.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Limits {
    /// CPUs this server may use (container limit, else the machine's).
    pub cpu_cores: f64,
    /// Memory this server may use (container limit, else the machine's).
    pub memory_bytes: Option<f64>,
    /// Largest database pool.
    pub db_max: u32,
    /// Seconds since the process started.
    pub uptime_secs: u64,
    /// Server version.
    pub version: &'static str,
}

fn history() -> &'static Mutex<VecDeque<Entry>> {
    static H: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(VecDeque::with_capacity(KEEP)))
}

fn lock() -> std::sync::MutexGuard<'static, VecDeque<Entry>> {
    history()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn started() -> Instant {
    static S: OnceLock<Instant> = OnceLock::new();
    *S.get_or_init(Instant::now)
}

/// Starts the sampler.
pub fn spawn(state: &AppState) {
    let _ = started();
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut seen: HashSet<&'static str> = STAGES.into_iter().collect();
        let mut prev = Prev::default();
        let limits = limits(&s);
        gauge!("voice_cpu_limit_cores").set(limits.cpu_cores);
        if let Some(m) = limits.memory_bytes {
            gauge!("voice_memory_limit_bytes").set(m);
        }
        loop {
            tick.tick().await;
            let entry = sample(&s, &mut prev);
            publish(&entry.server, &mut seen);
            let mut h = lock();
            if h.len() == KEEP {
                h.pop_front();
            }
            h.push_back(entry);
        }
    });
}

/// Counters at the previous sample, to turn totals into rates.
#[derive(Default)]
struct Prev {
    at: Option<Instant>,
    cpu_secs: f64,
    http: u64,
    http_5xx: u64,
    http_micros: u64,
}

fn sample(s: &AppState, prev: &mut Prev) -> Entry {
    let t = chrono::Utc::now().timestamp_millis();
    let proc = read_proc();
    let now = Instant::now();
    let http = HTTP_TOTAL.load(Ordering::Relaxed);
    let http_5xx = HTTP_5XX.load(Ordering::Relaxed);
    let http_micros = HTTP_MICROS.load(Ordering::Relaxed);

    let mut server = ServerSample {
        memory_bytes: proc.rss_bytes,
        open_fds: proc.open_fds,
        ..Default::default()
    };
    if let Some(at) = prev.at {
        let secs = now.duration_since(at).as_secs_f64().max(0.001);
        server.cpu_cores = ((proc.cpu_secs - prev.cpu_secs) / secs).max(0.0);
        let reqs = http.saturating_sub(prev.http);
        server.http_rps = reqs as f64 / secs;
        server.http_5xx_per_min = http_5xx.saturating_sub(prev.http_5xx) as f64 * 60.0 / secs;
        if reqs > 0 {
            server.http_avg_ms =
                http_micros.saturating_sub(prev.http_micros) as f64 / 1000.0 / reqs as f64;
        }
    }
    *prev = Prev {
        at: Some(now),
        cpu_secs: proc.cpu_secs,
        http,
        http_5xx,
        http_micros,
    };

    let mut orgs: HashMap<TenantId, OrgSample> = HashMap::new();
    fn org(orgs: &mut HashMap<TenantId, OrgSample>, id: TenantId, t: i64) -> &mut OrgSample {
        orgs.entry(id).or_insert_with(|| OrgSample {
            t,
            ..Default::default()
        })
    }
    for (tenant, stage, leg) in s.calls.stages() {
        if leg {
            server.staff_legs += 1;
            continue;
        }
        let o = org(&mut orgs, tenant, t);
        o.calls += 1;
        *o.stages.entry(stage).or_insert(0) += 1;
    }
    for (tenant, d) in s.desk.counts() {
        let o = org(&mut orgs, tenant, t);
        o.staff_connected = d.connected;
        o.staff_online = d.online;
        o.staff_busy = d.busy;
        server.screens += d.screens;
    }
    for (tenant, paise) in s.calls.held_by_tenant() {
        org(&mut orgs, tenant, t).held_rupees = paise as f64 / 100.0;
    }

    let mut all = OrgSample {
        t,
        ..Default::default()
    };
    for o in orgs.values() {
        all.calls += o.calls;
        for (k, v) in &o.stages {
            *all.stages.entry(k).or_insert(0) += v;
        }
        all.staff_connected += o.staff_connected;
        all.staff_online += o.staff_online;
        all.staff_busy += o.staff_busy;
        all.held_rupees += o.held_rupees;
    }
    server.all = all;
    let size = s.db.size();
    let idle = u32::try_from(s.db.num_idle()).unwrap_or(u32::MAX);
    server.db_in_use = size.saturating_sub(idle);
    server.db_idle = idle;
    Entry { server, orgs }
}

/// Prometheus gauges for Grafana.
fn publish(x: &ServerSample, seen: &mut HashSet<&'static str>) {
    seen.extend(x.all.stages.keys().copied());
    for name in seen.iter() {
        gauge!("voice_live_calls", "stage" => *name)
            .set(x.all.stages.get(name).copied().unwrap_or(0) as f64);
    }
    gauge!("voice_live_staff_legs").set(x.staff_legs as f64);
    gauge!("voice_desk_staff", "state" => "connected").set(x.all.staff_connected as f64);
    gauge!("voice_desk_staff", "state" => "online").set(x.all.staff_online as f64);
    gauge!("voice_desk_staff", "state" => "busy").set(x.all.staff_busy as f64);
    gauge!("voice_desk_screens").set(x.screens as f64);
    gauge!("voice_db_connections", "state" => "in_use").set(f64::from(x.db_in_use));
    gauge!("voice_db_connections", "state" => "idle").set(f64::from(x.db_idle));
    gauge!("voice_money_held_rupees").set(x.all.held_rupees);
    gauge!("process_resident_memory_bytes").set(x.memory_bytes);
    gauge!("process_open_fds").set(x.open_fds as f64);
    gauge!("voice_cpu_cores_used").set(x.cpu_cores);
}

/// History since `since` (Unix ms) for one organisation.
pub fn org_history(tenant: TenantId, since: i64) -> Vec<OrgSample> {
    lock()
        .iter()
        .filter(|e| e.server.all.t > since)
        .map(|e| {
            e.orgs.get(&tenant).cloned().unwrap_or_else(|| OrgSample {
                t: e.server.all.t,
                ..Default::default()
            })
        })
        .collect()
}

/// History since `since` (Unix ms) for the whole server, and the latest
/// figures of every organisation with anything live.
pub fn server_history(since: i64) -> (Vec<ServerSample>, Vec<(TenantId, OrgSample)>) {
    let h = lock();
    let samples = h
        .iter()
        .filter(|e| e.server.all.t > since)
        .map(|e| e.server.clone())
        .collect();
    let latest = h
        .back()
        .map(|e| e.orgs.iter().map(|(k, v)| (*k, v.clone())).collect())
        .unwrap_or_default();
    (samples, latest)
}

/// Fixed facts for the page header.
pub fn limits(s: &AppState) -> Limits {
    let host_cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get) as f64;
    let cpus = std::fs::read_to_string("/sys/fs/cgroup/cpu.max")
        .ok()
        .and_then(|v| {
            let mut p = v.split_whitespace();
            let quota: f64 = p.next()?.parse().ok()?;
            let period: f64 = p.next()?.parse().ok()?;
            (period > 0.0).then(|| quota / period)
        })
        .unwrap_or(host_cpus)
        .min(host_cpus);
    let host_mem = std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
        m.lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))
            .and_then(kib)
    });
    let cgroup = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok());
    let memory_bytes = match (cgroup, host_mem) {
        (Some(l), Some(h)) => Some(l.min(h)),
        (l, h) => l.or(h),
    };
    Limits {
        cpu_cores: cpus,
        memory_bytes,
        db_max: s.db.options().get_max_connections(),
        uptime_secs: started().elapsed().as_secs(),
        version: env!("CARGO_PKG_VERSION"),
    }
}

#[derive(Default)]
struct Proc {
    cpu_secs: f64,
    rss_bytes: f64,
    open_fds: u64,
}

/// "123456 kB" → bytes.
fn kib(v: &str) -> Option<f64> {
    v.trim()
        .trim_end_matches("kB")
        .trim()
        .parse::<f64>()
        .ok()
        .map(|k| k * 1024.0)
}

fn read_proc() -> Proc {
    let mut p = Proc::default();
    if let Ok(stat) = std::fs::read_to_string("/proc/self/stat") {
        // Fields after `(comm)`, which may itself contain spaces; utime and
        // stime are fields 14 and 15 of the line, 12 and 13 after it.
        if let Some((_, rest)) = stat.rsplit_once(')') {
            let f: Vec<&str> = rest.split_whitespace().collect();
            let n = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
            p.cpu_secs = (n(11) + n(12)) / TICKS;
            counter!("process_cpu_seconds_total").absolute(p.cpu_secs as u64);
        }
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(b) = status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(kib)
        {
            p.rss_bytes = b;
        }
    }
    if let Ok(dir) = std::fs::read_dir("/proc/self/fd") {
        p.open_fds = dir.count() as u64;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_kib() {
        assert_eq!(kib("  2048 kB"), Some(2048.0 * 1024.0));
        assert_eq!(kib("x"), None);
    }

    #[test]
    fn reads_this_process() {
        if std::path::Path::new("/proc/self/stat").exists() {
            let p = read_proc();
            assert!(p.rss_bytes > 0.0);
            assert!(p.open_fds > 0);
        }
    }
}
