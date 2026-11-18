-- Contacts: the people an organisation calls, once per phone number.
-- Their calls (any agent, inbound or outbound) are found by phone.
CREATE TABLE contacts (
    id          UUID PRIMARY KEY,
    tenant_id   UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    phone       TEXT NOT NULL,
    name        TEXT NOT NULL DEFAULT '',
    location    TEXT,
    email       TEXT,
    tags        TEXT[] NOT NULL DEFAULT '{}',
    notes       TEXT,
    -- Other columns from imports (event date, occasion, guests…).
    details     JSONB NOT NULL DEFAULT '{}',
    source      TEXT NOT NULL DEFAULT 'manual' CHECK (source IN ('manual', 'import', 'campaign')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, phone)
);
CREATE INDEX contacts_tenant_updated_idx ON contacts (tenant_id, updated_at DESC);
CREATE INDEX contacts_tags_idx ON contacts USING gin (tags);

-- A contact's history is looked up by phone.
CREATE INDEX calls_tenant_number_idx ON calls (tenant_id, to_number, created_at DESC);
