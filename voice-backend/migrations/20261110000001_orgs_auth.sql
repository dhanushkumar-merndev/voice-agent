-- Organisations, people who sign in, and API keys.
--
-- A tenant is one organisation. The platform owner (super admin) has no
-- tenant and can act inside any of them. Tokens and keys are random; only
-- their SHA-256 is stored.

ALTER TABLE tenants
    ADD COLUMN slug                  TEXT,
    ADD COLUMN status                TEXT NOT NULL DEFAULT 'active'
                                     CHECK (status IN ('active', 'suspended')),
    -- Which products the organisation may use: {"ai": true, "ivr": true, ...}.
    ADD COLUMN features              JSONB NOT NULL
                                     DEFAULT '{"ai": true, "ivr": true, "staff_calling": true, "api": true}'::jsonb,
    -- Calls with an open line at once (in or out); 0 = no limit of its own.
    ADD COLUMN max_concurrent_calls  INTEGER NOT NULL DEFAULT 10 CHECK (max_concurrent_calls >= 0),
    ADD COLUMN updated_at            TIMESTAMPTZ NOT NULL DEFAULT now();

UPDATE tenants SET slug = 'default', name = 'Default organisation'
 WHERE id = '00000000-0000-0000-0000-000000000001';
UPDATE tenants SET slug = id::text WHERE slug IS NULL;
ALTER TABLE tenants ALTER COLUMN slug SET NOT NULL;
ALTER TABLE tenants ADD CONSTRAINT tenants_slug_format CHECK (slug ~ '^[a-z0-9][a-z0-9-]{1,62}$');
CREATE UNIQUE INDEX tenants_slug_idx ON tenants (slug);

CREATE TABLE users (
    id             UUID PRIMARY KEY,
    -- NULL only for the platform's super admins.
    tenant_id      UUID REFERENCES tenants (id) ON DELETE CASCADE,
    username       TEXT NOT NULL CHECK (username ~ '^[a-z0-9][a-z0-9._-]{2,63}$'),
    display_name   TEXT NOT NULL CHECK (length(display_name) BETWEEN 1 AND 100),
    password_hash  TEXT NOT NULL,
    role           TEXT NOT NULL CHECK (role IN ('super_admin', 'org_admin', 'staff')),
    -- The mobile the system rings when this person takes a call (E.164).
    phone          TEXT,
    active         BOOLEAN NOT NULL DEFAULT true,
    last_login_at  TIMESTAMPTZ,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((role = 'super_admin') = (tenant_id IS NULL))
);
CREATE UNIQUE INDEX users_username_idx ON users (username);
CREATE INDEX users_tenant_idx ON users (tenant_id, created_at);

CREATE TABLE auth_sessions (
    id          UUID PRIMARY KEY,
    user_id     UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    token_hash  TEXT NOT NULL,
    device      TEXT NOT NULL DEFAULT 'web' CHECK (device IN ('web', 'android')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at  TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX auth_sessions_token_idx ON auth_sessions (token_hash);
CREATE INDEX auth_sessions_user_idx ON auth_sessions (user_id);
CREATE INDEX auth_sessions_expires_idx ON auth_sessions (expires_at);

CREATE TABLE api_keys (
    id            UUID PRIMARY KEY,
    tenant_id     UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    name          TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- First characters of the key, shown in lists so people can tell keys apart.
    prefix        TEXT NOT NULL,
    key_hash      TEXT NOT NULL,
    -- Any of read, call, manage.
    scopes        TEXT[] NOT NULL CHECK (scopes <@ ARRAY['read', 'call', 'manage']::text[] AND cardinality(scopes) > 0),
    created_by    UUID REFERENCES users (id) ON DELETE SET NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at  TIMESTAMPTZ,
    revoked_at    TIMESTAMPTZ
);
CREATE UNIQUE INDEX api_keys_hash_idx ON api_keys (key_hash);
CREATE INDEX api_keys_tenant_idx ON api_keys (tenant_id, created_at DESC);

-- Who placed a call from the dashboard or app (NULL: API key or root key).
ALTER TABLE calls ADD COLUMN created_by UUID REFERENCES users (id) ON DELETE SET NULL;
