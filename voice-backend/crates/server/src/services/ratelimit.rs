//! Request limits, kept in memory.
//!
//! One server holds every limiter, so nothing here needs a shared store.
//! Each limit protects something different:
//!
//! - **sign-in per address**: a password check costs ~50 ms of CPU that live
//!   calls need, so one address cannot try usernames without end;
//! - **wrong keys per address**: a made-up key costs a database lookup; an
//!   address that keeps sending them is refused for a minute first;
//! - **requests per sign-in or key**: a script in a loop cannot load the
//!   server for everyone else;
//! - **wrong current password**: guessing someone's password from their own
//!   open session;
//! - **inbound calls per caller**: a robocaller cannot run up an
//!   organisation's bill.
//!
//! Placing calls and requests that spend the platform's money have their
//! own limiters in [`crate::state::AppState`].

use std::{
    hash::Hash,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{request::Parts, Extensions, HeaderMap},
};
use common::AppError;
use governor::{
    clock::{Clock, DefaultClock},
    DefaultKeyedRateLimiter, Quota, RateLimiter,
};
use moka::sync::Cache;
use uuid::Uuid;

/// Sign-in attempts per address per minute.
const LOGINS_PER_MIN: u32 = 10;
/// Wrong keys per address per minute before the address is refused.
const BAD_KEYS_PER_MIN: u32 = 60;
/// How long an address that sent too many wrong keys is refused.
const BLOCK: Duration = Duration::from_secs(60);
/// Wrong current passwords in a row, then one a minute.
const WRONG_PASSWORDS: u32 = 5;
/// Inbound calls from one caller to one number per minute.
const INBOUND_PER_MIN: u32 = 10;

fn per_minute(n: u32) -> Quota {
    Quota::per_minute(NonZeroU32::new(n).unwrap_or(NonZeroU32::MIN))
}

/// Takes one from `key`'s bucket; `Err` is the seconds until one is free.
fn take<K: Hash + Eq + Clone>(limiter: &DefaultKeyedRateLimiter<K>, key: &K) -> Result<(), u32> {
    limiter.check_key(key).map_err(|not_until| {
        let wait = not_until.wait_time_from(DefaultClock::default().now());
        u32::try_from(wait.as_secs())
            .unwrap_or(u32::MAX)
            .saturating_add(1)
    })
}

/// Every in-memory request limit.
pub struct RateLimits {
    logins: DefaultKeyedRateLimiter<IpAddr>,
    bad_keys: DefaultKeyedRateLimiter<IpAddr>,
    blocked: Cache<IpAddr, ()>,
    api: Option<DefaultKeyedRateLimiter<String>>,
    passwords: DefaultKeyedRateLimiter<Uuid>,
    inbound: DefaultKeyedRateLimiter<String>,
}

impl std::fmt::Debug for RateLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateLimits").finish_non_exhaustive()
    }
}

impl RateLimits {
    /// `api_per_minute`: requests per minute for one sign-in or key, a
    /// third of it allowed in one burst; 0 = no limit.
    pub fn new(api_per_minute: u32) -> Self {
        let api = (api_per_minute > 0).then(|| {
            let burst = NonZeroU32::new((api_per_minute / 3).max(1)).unwrap_or(NonZeroU32::MIN);
            RateLimiter::keyed(per_minute(api_per_minute).allow_burst(burst))
        });
        let one = NonZeroU32::MIN;
        let wrong = NonZeroU32::new(WRONG_PASSWORDS).unwrap_or(one);
        Self {
            logins: RateLimiter::keyed(per_minute(LOGINS_PER_MIN)),
            bad_keys: RateLimiter::keyed(per_minute(BAD_KEYS_PER_MIN)),
            blocked: Cache::builder()
                .time_to_live(BLOCK)
                .max_capacity(100_000)
                .build(),
            api,
            passwords: RateLimiter::keyed(Quota::per_minute(one).allow_burst(wrong)),
            inbound: RateLimiter::keyed(per_minute(INBOUND_PER_MIN)),
        }
    }

    /// A sign-in attempt from `ip`.
    pub fn login(&self, ip: IpAddr) -> Result<(), AppError> {
        take(&self.logins, &ip).map_err(|secs| {
            AppError::limited(
                "too many sign-in attempts from this address; wait a minute",
                secs,
            )
        })
    }

    /// Whether `ip` sent too many wrong keys and is refused for now.
    pub fn refused(&self, ip: IpAddr) -> Result<(), AppError> {
        if self.blocked.contains_key(&ip) {
            return Err(AppError::limited(
                "too many requests with wrong credentials from this address; wait a minute",
                u32::try_from(BLOCK.as_secs()).unwrap_or(60),
            ));
        }
        Ok(())
    }

    /// Notes a wrong key, ticket or token from `ip`.
    pub fn wrong_key(&self, ip: IpAddr) {
        if take(&self.bad_keys, &ip).is_err() {
            self.blocked.insert(ip, ());
        }
    }

    /// A request by one sign-in or API key (`who` names it).
    pub fn request(&self, who: &str) -> Result<(), AppError> {
        let Some(api) = &self.api else {
            return Ok(());
        };
        take(api, &who.to_owned())
            .map_err(|secs| AppError::limited("too many requests; slow down", secs))
    }

    /// One try at `user`'s current password (right or wrong: a guesser
    /// must not learn more by being refused only when wrong).
    pub fn password_try(&self, user: Uuid) -> Result<(), AppError> {
        take(&self.passwords, &user)
            .map_err(|secs| AppError::limited("too many password attempts; wait a minute", secs))
    }

    /// Whether `caller` may ring `number` again. Callers who hide their
    /// number are not counted: they would share one bucket, and the
    /// organisation's own limit on calls at once still applies to them.
    pub fn inbound(&self, number: &str, caller: &str) -> bool {
        if caller.trim_start_matches('+').is_empty() {
            return true;
        }
        take(&self.inbound, &format!("{number}|{caller}")).is_ok()
    }

    /// Drops buckets that are full again, so memory follows the traffic of
    /// the last minutes rather than every key ever seen.
    pub fn prune(&self) {
        self.logins.retain_recent();
        self.logins.shrink_to_fit();
        self.bad_keys.retain_recent();
        self.bad_keys.shrink_to_fit();
        self.passwords.retain_recent();
        self.passwords.shrink_to_fit();
        self.inbound.retain_recent();
        self.inbound.shrink_to_fit();
        if let Some(api) = &self.api {
            api.retain_recent();
            api.shrink_to_fit();
        }
    }
}

/// Whether `ip` is this machine or a private network: the only places a
/// proxy in front of the server (Caddy, the dashboard, the tunnel) runs.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.to_ipv4_mapped().is_some_and(|v4| is_local(IpAddr::V4(v4)))
                // Unique local (fc00::/7) and link-local (fe80::/10).
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// The address a request really came from. A connection from a proxy on
/// this machine carries the visitor's address as the last entry of
/// `X-Forwarded-For` (each proxy appends the address it saw); a direct
/// connection is its own address, whatever headers it sends.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> IpAddr {
    let peer = peer.map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |p| p.ip());
    if !is_local(peer) {
        return peer;
    }
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok())
        .unwrap_or(peer)
}

/// Whether a request passed through a proxy (so it did not come straight
/// from this machine).
pub fn forwarded(headers: &HeaderMap) -> bool {
    ["x-forwarded-for", "cf-connecting-ip", "forwarded"]
        .iter()
        .any(|h| headers.contains_key(*h))
}

/// Where a request came from. Usable as a handler argument.
#[derive(Debug, Clone, Copy)]
pub struct Client {
    /// The visitor's address (see [`client_ip`]).
    pub ip: IpAddr,
    /// Straight from this machine or its private network, through no proxy
    /// (Prometheus, a script on the server); never a visitor from outside.
    pub direct: bool,
}

impl Client {
    /// Reads the connection (absent in tests that call the router
    /// directly: treated as this machine) and the proxy headers.
    pub fn of(headers: &HeaderMap, extensions: &Extensions) -> Self {
        let peer = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
        Self {
            ip: client_ip(headers, peer),
            direct: peer.is_none_or(|p| is_local(p.ip())) && !forwarded(headers),
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self::of(&parts.headers, &parts.extensions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(xff: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", xff.parse().unwrap());
        h
    }

    #[test]
    fn address_comes_from_the_last_proxy_entry() {
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let remote: SocketAddr = "203.0.113.9:5000".parse().unwrap();
        // Behind a local proxy: the entry the proxy appended.
        assert_eq!(
            client_ip(&headers("1.1.1.1, 198.51.100.7"), Some(local)),
            "198.51.100.7".parse::<IpAddr>().unwrap()
        );
        // A direct connection cannot pretend to be someone else.
        assert_eq!(client_ip(&headers("1.1.1.1"), Some(remote)), remote.ip());
        // No header: the connection itself.
        assert_eq!(client_ip(&HeaderMap::new(), Some(local)), local.ip());
        assert_eq!(
            client_ip(&headers("not an address"), Some(local)),
            local.ip()
        );
    }

    #[test]
    fn sign_ins_are_limited_per_address() {
        let limits = RateLimits::new(0);
        let a: IpAddr = "198.51.100.1".parse().unwrap();
        let b: IpAddr = "198.51.100.2".parse().unwrap();
        for _ in 0..LOGINS_PER_MIN {
            assert!(limits.login(a).is_ok());
        }
        let refused = limits.login(a).unwrap_err();
        assert!(refused.retry_after_secs().is_some_and(|s| s >= 1));
        assert!(limits.login(b).is_ok());
    }

    #[test]
    fn wrong_keys_block_the_address() {
        let limits = RateLimits::new(0);
        let ip: IpAddr = "198.51.100.3".parse().unwrap();
        for _ in 0..BAD_KEYS_PER_MIN {
            limits.wrong_key(ip);
        }
        assert!(limits.refused(ip).is_ok());
        limits.wrong_key(ip);
        assert!(limits.refused(ip).is_err());
    }

    #[test]
    fn requests_are_limited_per_credential() {
        let limits = RateLimits::new(30);
        for _ in 0..10 {
            assert!(limits.request("a").is_ok());
        }
        assert!(limits.request("a").is_err());
        assert!(limits.request("b").is_ok());
        // 0 turns the limit off.
        let off = RateLimits::new(0);
        for _ in 0..10_000 {
            assert!(off.request("a").is_ok());
        }
    }

    #[test]
    fn inbound_callers_are_limited_but_hidden_numbers_are_not() {
        let limits = RateLimits::new(0);
        for _ in 0..INBOUND_PER_MIN {
            assert!(limits.inbound("+918000000000", "+919000000001"));
        }
        assert!(!limits.inbound("+918000000000", "+919000000001"));
        assert!(limits.inbound("+918000000000", "+919000000002"));
        assert!(limits.inbound("+918000000001", "+919000000001"));
        for _ in 0..50 {
            assert!(limits.inbound("+918000000000", "+"));
            assert!(limits.inbound("+918000000000", ""));
        }
    }
}
