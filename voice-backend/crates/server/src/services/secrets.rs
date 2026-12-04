//! Provider keys saved in the dashboard, encrypted at rest.
//!
//! Values are sealed with AES-256-GCM under `SECRETS_KEY` (32 random bytes,
//! base64, kept in the environment). The key's name is bound in as
//! associated data, so a value cannot be moved to another name. Nothing here
//! ever returns a value to the API: callers get [`Status`] (set or not, the
//! last four characters, who changed it and when).

use std::collections::HashMap;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use common::{secret::Secret, AppError, ErrorCode};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

/// Names a key can be saved under.
pub const NAMES: &[&str] = &[
    "sarvam_api_key",
    "mirai_api_key",
    "plivo_auth_id",
    "plivo_auth_token",
];

/// Longest value accepted.
const MAX_LEN: usize = 512;

/// The master key that seals and opens saved values.
pub struct Vault {
    key: Option<LessSafeKey>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("ready", &self.key.is_some())
            .finish()
    }
}

/// Why a vault could not be made from `SECRETS_KEY`.
pub const BAD_KEY: &str =
    "SECRETS_KEY must be 32 random bytes in base64 (for example: openssl rand -base64 32)";

impl Vault {
    /// From `SECRETS_KEY`; `Ok(None)` inside when it is not set.
    pub fn new(master: Option<&Secret>) -> Result<Self, &'static str> {
        let Some(master) = master else {
            return Ok(Self::disabled());
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(master.expose().trim())
            .map_err(|_| BAD_KEY)?;
        if bytes.len() != 32 {
            return Err(BAD_KEY);
        }
        let key = UnboundKey::new(&AES_256_GCM, &bytes).map_err(|_| BAD_KEY)?;
        Ok(Self {
            key: Some(LessSafeKey::new(key)),
        })
    }

    /// A vault without a master key: nothing can be saved or opened.
    pub fn disabled() -> Self {
        Self { key: None }
    }

    /// Whether values can be saved.
    pub fn ready(&self) -> bool {
        self.key.is_some()
    }

    fn key(&self) -> Result<&LessSafeKey, AppError> {
        self.key.as_ref().ok_or_else(|| {
            AppError::new(
                ErrorCode::ProviderNotConfigured,
                "set SECRETS_KEY on the server first (openssl rand -base64 32), then restart it",
            )
        })
    }

    /// Seals `value` for `name`: (ciphertext with tag, nonce).
    pub fn seal(&self, name: &str, value: &str) -> Result<(Vec<u8>, Vec<u8>), AppError> {
        let key = self.key()?;
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| AppError::new(ErrorCode::Internal, "no randomness"))?;
        let mut data = value.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(name.as_bytes()),
            &mut data,
        )
        .map_err(|_| AppError::new(ErrorCode::Internal, "could not encrypt"))?;
        Ok((data, nonce.to_vec()))
    }

    /// Opens a value sealed for `name`. `None` when the master key is
    /// missing or different, or the data was changed.
    pub fn open(&self, name: &str, ciphertext: &[u8], nonce: &[u8]) -> Option<String> {
        let key = self.key.as_ref()?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let mut data = ciphertext.to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(name.as_bytes()), &mut data)
            .ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }
}

/// The last four characters, only for values long enough that showing them
/// gives nothing useful away.
pub fn last4(value: &str) -> Option<String> {
    let chars: Vec<char> = value.chars().collect();
    (chars.len() >= 12).then(|| chars[chars.len() - 4..].iter().collect())
}

/// Checks a value before it is saved.
pub fn check(name: &str, value: &str) -> Result<(), AppError> {
    let bad = |m: &str| AppError::new(ErrorCode::BadRequest, format!("{name}: {m}"));
    if !NAMES.contains(&name) {
        return Err(bad("unknown key name"));
    }
    if value.is_empty() {
        return Err(bad("is empty"));
    }
    if value.len() > MAX_LEN {
        return Err(bad("is too long"));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad("must not contain spaces or line breaks"));
    }
    Ok(())
}

/// What the dashboard may know about a saved key.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    /// Key name.
    pub name: String,
    /// Last four characters, for long values.
    pub last4: Option<String>,
    /// Who saved it.
    pub updated_by: Option<String>,
    /// When.
    pub updated_at: DateTime<Utc>,
    /// `false` when the value cannot be opened (SECRETS_KEY changed).
    pub readable: bool,
}

type Row = (
    String,
    Vec<u8>,
    Vec<u8>,
    Option<String>,
    Option<String>,
    DateTime<Utc>,
);

async fn rows(db: &PgPool) -> Result<Vec<Row>, AppError> {
    Ok(sqlx::query_as(
        "SELECT s.name, s.ciphertext, s.nonce, s.last4, u.username, s.updated_at \
         FROM platform_secrets s LEFT JOIN users u ON u.id = s.updated_by ORDER BY s.name",
    )
    .fetch_all(db)
    .await?)
}

/// Every saved value that opens, by name.
pub async fn load(db: &PgPool, vault: &Vault) -> Result<HashMap<String, Secret>, AppError> {
    let mut out = HashMap::new();
    for (name, ct, nonce, ..) in rows(db).await? {
        match vault.open(&name, &ct, &nonce) {
            Some(v) => {
                out.insert(name, Secret::new(v));
            }
            None => {
                tracing::error!(%name, "saved key cannot be opened; is SECRETS_KEY the same as when it was saved?")
            }
        }
    }
    Ok(out)
}

/// Status of every saved key.
pub async fn status(db: &PgPool, vault: &Vault) -> Result<Vec<Status>, AppError> {
    Ok(rows(db)
        .await?
        .into_iter()
        .map(|(name, ct, nonce, last4, by, at)| Status {
            readable: vault.open(&name, &ct, &nonce).is_some(),
            name,
            last4,
            updated_by: by,
            updated_at: at,
        })
        .collect())
}

/// Saves (or replaces) a value.
pub async fn save(
    db: &PgPool,
    vault: &Vault,
    name: &str,
    value: &str,
    by: Option<Uuid>,
) -> Result<(), AppError> {
    check(name, value)?;
    let (ct, nonce) = vault.seal(name, value)?;
    sqlx::query(
        "INSERT INTO platform_secrets (name, ciphertext, nonce, last4, updated_by) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (name) DO UPDATE SET ciphertext = EXCLUDED.ciphertext, \
         nonce = EXCLUDED.nonce, last4 = EXCLUDED.last4, \
         updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(name)
    .bind(ct)
    .bind(nonce)
    .bind(last4(value))
    .bind(by)
    .execute(db)
    .await?;
    tracing::info!(%name, "provider key saved");
    Ok(())
}

/// Removes a saved value; the environment's value (if any) applies again.
pub async fn remove(db: &PgPool, name: &str) -> Result<bool, AppError> {
    if !NAMES.contains(&name) {
        return Err(AppError::bad_request("unknown key name"));
    }
    let done = sqlx::query("DELETE FROM platform_secrets WHERE name = $1")
        .bind(name)
        .execute(db)
        .await?
        .rows_affected()
        > 0;
    if done {
        tracing::info!(%name, "provider key removed");
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(byte: u8) -> Vault {
        let b64 = base64::engine::general_purpose::STANDARD.encode([byte; 32]);
        Vault::new(Some(&Secret::new(b64))).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn values_round_trip_and_bind_to_their_name() {
        let v = vault(7);
        let (ct, nonce) = v
            .seal("sarvam_api_key", "sk_live_abcdef123456")
            .unwrap_or_default();
        assert!(
            !ct.windows(6).any(|w| w == b"abcdef"),
            "stored in the clear"
        );
        assert_eq!(
            v.open("sarvam_api_key", &ct, &nonce).as_deref(),
            Some("sk_live_abcdef123456")
        );
        // Moved to another name, or opened with another master key: refused.
        assert_eq!(v.open("plivo_auth_token", &ct, &nonce), None);
        assert_eq!(vault(8).open("sarvam_api_key", &ct, &nonce), None);
        // Two seals of one value differ (fresh nonce).
        let (ct2, _) = v
            .seal("sarvam_api_key", "sk_live_abcdef123456")
            .unwrap_or_default();
        assert_ne!(ct, ct2);
    }

    #[test]
    fn master_key_must_be_32_bytes() {
        assert!(Vault::new(None).is_ok_and(|v| !v.ready()));
        assert!(Vault::new(Some(&Secret::new("short"))).is_err());
        let b64 = base64::engine::general_purpose::STANDARD.encode([1u8; 16]);
        assert!(Vault::new(Some(&Secret::new(b64))).is_err());
        assert!(vault(1).ready());
        assert!(Vault::new(None).is_ok_and(|v| v.seal("sarvam_api_key", "x").is_err()));
    }

    #[test]
    fn last4_never_shows_short_values() {
        assert_eq!(last4("sk_live_abcdef123456").as_deref(), Some("3456"));
        assert_eq!(last4("MAXXXXXXXX"), None);
        assert_eq!(last4(""), None);
    }

    #[test]
    fn values_are_checked() {
        assert!(check("sarvam_api_key", "abc").is_ok());
        assert!(check("sarvam_api_key", "").is_err());
        assert!(check("sarvam_api_key", "a b").is_err());
        assert!(check("sarvam_api_key", "ab\n").is_err());
        assert!(check("openai_key", "abc").is_err());
        assert!(check("sarvam_api_key", &"a".repeat(600)).is_err());
    }
}
