//! Signed links to a call's recording, for lead PDFs shared outside the
//! dashboard.
//!
//! A link carries the call, when it was made and when it ends, signed with
//! a key derived from the server's `API_KEY`; nothing is stored. Each use is
//! checked again: the organisation's current link lifetime (Settings) caps
//! how long any of its links works, so shortening it or turning links off
//! also ends links already shared.

use base64::Engine as _;
use chrono::{DateTime, Utc};
use common::ids::CallId;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Longest lifetime an organisation may choose (30 days).
pub const MAX_HOURS: i32 = 720;

/// A verified link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    /// The call.
    pub call: CallId,
    /// When the link was made (Unix seconds).
    pub issued: i64,
    /// When it stops working (Unix seconds).
    pub expires: i64,
}

fn key(api_key: &str) -> Vec<u8> {
    Sha256::digest(format!("recording-share-v1|{api_key}").as_bytes()).to_vec()
}

fn sign(api_key: &str, payload: &[u8]) -> Vec<u8> {
    let mut mac =
        HmacSha256::new_from_slice(&key(api_key)).unwrap_or_else(|_| unreachable!("any key size"));
    mac.update(payload);
    mac.finalize().into_bytes()[..16].to_vec()
}

fn payload(link: &Link) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(link.call.0.as_bytes());
    p.extend_from_slice(&link.issued.to_be_bytes());
    p.extend_from_slice(&link.expires.to_be_bytes());
    p
}

/// The token for `link`: URL-safe, 64 characters.
pub fn token(api_key: &str, link: &Link) -> String {
    let mut bytes = payload(link);
    bytes.extend(sign(api_key, &bytes));
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Reads a token; `None` if it is malformed or the signature is wrong.
/// Expiry is checked by the caller.
pub fn verify(api_key: &str, token: &str) -> Option<Link> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .ok()?;
    if bytes.len() != 48 {
        return None;
    }
    let (body, sig) = bytes.split_at(32);
    if !bool::from(sign(api_key, body).ct_eq(sig)) {
        return None;
    }
    let call = uuid::Uuid::from_slice(&body[..16]).ok()?;
    let issued = i64::from_be_bytes(body[16..24].try_into().ok()?);
    let expires = i64::from_be_bytes(body[24..32].try_into().ok()?);
    Some(Link {
        call: CallId(call),
        issued,
        expires,
    })
}

/// Whether `link` still works at `now` for an organisation whose links
/// last `hours` today.
pub fn usable(link: &Link, hours: i32, now: DateTime<Utc>) -> Result<(), &'static str> {
    if hours <= 0 {
        return Err("Recording links are turned off for this organisation.");
    }
    let now = now.timestamp();
    let cap = link.issued + i64::from(hours.min(MAX_HOURS)) * 3600;
    if now >= link.expires || now >= cap {
        return Err("This recording link has expired. Ask the sender for a new one.");
    }
    if link.issued > now + 300 {
        return Err("This recording link is not valid.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(issued: i64, hours: i64) -> Link {
        Link {
            call: CallId(uuid::Uuid::from_u128(42)),
            issued,
            expires: issued + hours * 3600,
        }
    }

    #[test]
    fn tokens_round_trip_and_reject_tampering() {
        let l = link(1_800_000_000, 24);
        let t = token("root-key", &l);
        assert_eq!(t.len(), 64);
        assert_eq!(verify("root-key", &t), Some(l));
        assert_eq!(verify("other-key", &t), None, "another server's key");
        // Any changed character fails (here: a later expiry).
        let mut longer = l;
        longer.expires += 3600 * 24 * 30;
        let forged = {
            let mut b = payload(&longer);
            b.extend(sign("root-key", &payload(&l)));
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
        };
        assert_eq!(verify("root-key", &forged), None);
        assert_eq!(verify("root-key", "short"), None);
        assert_eq!(verify("root-key", &"A".repeat(64)), None);
    }

    #[test]
    fn links_end_at_expiry_or_when_the_setting_shrinks() {
        let issued = 1_800_000_000;
        let at = |h: i64| DateTime::from_timestamp(issued + h * 3600, 0).unwrap_or_default();
        let l = link(issued, 24);
        assert!(usable(&l, 24, at(1)).is_ok());
        assert!(usable(&l, 24, at(24)).is_err(), "expired");
        assert!(usable(&l, 6, at(7)).is_err(), "setting shortened to 6 h");
        assert!(usable(&l, 0, at(1)).is_err(), "links turned off");
        assert!(
            usable(&l, 720, at(23)).is_ok(),
            "a longer setting does not extend it"
        );
        assert!(usable(&l, 720, at(25)).is_err());
    }
}
