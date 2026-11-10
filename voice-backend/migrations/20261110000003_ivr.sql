-- Phone numbers, IVR menus and inbound calls.

-- The organisation's purchased numbers and what each does when called.
CREATE TABLE phone_numbers (
    id          UUID PRIMARY KEY,
    -- NULL = in the platform's pool, not given to any organisation yet.
    tenant_id   UUID REFERENCES tenants (id) ON DELETE SET NULL,
    number      TEXT NOT NULL CHECK (number ~ '^\+[1-9][0-9]{7,14}$'),
    label       TEXT NOT NULL DEFAULT '' CHECK (length(label) <= 100),
    -- {"type": "menu", "id": ...} | {"type": "agent", "id": ...} | {"type": "team", "id": ...}
    -- | {"type": "message", "text": ...} | {"type": "voicemail"} | {"type": "hangup"}; NULL = not answered.
    route       JSONB,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX phone_numbers_number_idx ON phone_numbers (number);
CREATE INDEX phone_numbers_tenant_idx ON phone_numbers (tenant_id);

-- Staff who take calls together (staff calling). Defined here because menus
-- and numbers can send callers to a team.
CREATE TABLE teams (
    id               UUID PRIMARY KEY,
    tenant_id        UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    name             TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- least_calls: offer to one person at a time, fewest calls today first;
    -- ring_all: offer to everyone, first to accept wins.
    strategy         TEXT NOT NULL DEFAULT 'least_calls' CHECK (strategy IN ('least_calls', 'ring_all')),
    -- How long one person's screen shows the call before it moves on.
    offer_secs       INTEGER NOT NULL DEFAULT 5 CHECK (offer_secs BETWEEN 3 AND 60),
    -- How long the accepting person's mobile rings before the call goes back to the queue.
    phone_ring_secs  INTEGER NOT NULL DEFAULT 20 CHECK (phone_ring_secs BETWEEN 10 AND 60),
    -- Longest a caller waits before the fallback.
    max_wait_secs    INTEGER NOT NULL DEFAULT 90 CHECK (max_wait_secs BETWEEN 15 AND 600),
    -- Ring members' mobiles directly, without the screen offer.
    direct_ring      BOOLEAN NOT NULL DEFAULT false,
    -- When nobody takes the call: an IVR action (voicemail, agent, message, hangup).
    fallback         JSONB NOT NULL DEFAULT '{"type": "voicemail"}'::jsonb,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX teams_tenant_idx ON teams (tenant_id);

CREATE TABLE team_members (
    team_id  UUID NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id  UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (team_id, user_id)
);
CREATE INDEX team_members_user_idx ON team_members (user_id);

CREATE TABLE ivr_menus (
    id            UUID PRIMARY KEY,
    tenant_id     UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    name          TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    language      TEXT NOT NULL DEFAULT 'en-IN',
    voice         TEXT,
    -- Everything the caller hears, options included ("For sales, press 1 ...").
    prompt        TEXT NOT NULL CHECK (length(prompt) BETWEEN 1 AND 1000),
    -- [{"digit": "1", "label": "Sales", "action": {...}}]
    options       JSONB NOT NULL DEFAULT '[]'::jsonb,
    -- After the prompt has played `repeats` times with no key press.
    no_input      JSONB NOT NULL DEFAULT '{"type": "hangup"}'::jsonb,
    -- Said for a key that is not an option; empty = the language's default.
    invalid_text  TEXT NOT NULL DEFAULT '',
    repeats       INTEGER NOT NULL DEFAULT 2 CHECK (repeats BETWEEN 1 AND 5),
    timeout_secs  INTEGER NOT NULL DEFAULT 6 CHECK (timeout_secs BETWEEN 2 AND 30),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX ivr_menus_tenant_idx ON ivr_menus (tenant_id);

ALTER TABLE calls
    ADD COLUMN direction        TEXT NOT NULL DEFAULT 'outbound'
                                CHECK (direction IN ('outbound', 'inbound')),
    -- The organisation's number on the call (caller ID out, number dialled in).
    ADD COLUMN business_number  TEXT,
    -- Who talked to the customer: ai, staff, ivr (menu, message, voicemail only); NULL = ai (older calls).
    ADD COLUMN handled_by       TEXT CHECK (handled_by IN ('ai', 'staff', 'ivr')),
    ADD COLUMN ivr_menu_id      UUID REFERENCES ivr_menus (id) ON DELETE SET NULL,
    -- Keys pressed: [{"menu": "Main", "digit": "1", "label": "Sales", "at_ms": 5400}]
    ADD COLUMN ivr_path         JSONB,
    -- Seconds in menus and queues before someone (or the AI) took the call.
    ADD COLUMN ivr_secs         INTEGER;
CREATE INDEX calls_direction_idx ON calls (tenant_id, direction, created_at DESC);

-- Staff speak on calls too (staff calling).
ALTER TABLE call_turns DROP CONSTRAINT IF EXISTS call_turns_role_check;
ALTER TABLE call_turns ADD CONSTRAINT call_turns_role_check
    CHECK (role IN ('user', 'assistant', 'tool', 'staff'));
