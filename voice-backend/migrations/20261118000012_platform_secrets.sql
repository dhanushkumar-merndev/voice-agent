-- Provider keys entered in the dashboard (Sarvam, Plivo), encrypted with
-- SECRETS_KEY (AES-256-GCM). Only the platform super admin can change them;
-- the API never returns a value, only the last four characters.
CREATE TABLE platform_secrets (
    name        TEXT PRIMARY KEY
                CHECK (name IN ('sarvam_api_key', 'plivo_auth_id', 'plivo_auth_token')),
    ciphertext  BYTEA NOT NULL,
    nonce       BYTEA NOT NULL CHECK (octet_length(nonce) = 12),
    last4       TEXT,
    updated_by  UUID REFERENCES users (id) ON DELETE SET NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
