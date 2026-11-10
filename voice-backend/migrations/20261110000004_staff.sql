-- Staff calling: who took a call, the screen offers, and the staff phone legs.

ALTER TABLE calls
    -- The staff member who talked to the customer.
    ADD COLUMN user_id       UUID REFERENCES users (id) ON DELETE SET NULL,
    -- The team the call queued for.
    ADD COLUMN team_id       UUID REFERENCES teams (id) ON DELETE SET NULL,
    ADD COLUMN queued_at     TIMESTAMPTZ,
    -- When the customer and the staff member were connected.
    ADD COLUMN connected_at  TIMESTAMPTZ;
CREATE INDEX calls_user_idx ON calls (user_id, created_at DESC) WHERE user_id IS NOT NULL;

-- Each time a waiting call was shown to someone, and what they did.
CREATE TABLE call_offers (
    id           UUID PRIMARY KEY,
    tenant_id    UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    call_id      UUID NOT NULL REFERENCES calls (id) ON DELETE CASCADE,
    user_id      UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    offered_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- accepted | declined | missed (no answer on screen) | phone_missed
    -- (accepted, mobile not picked up) | taken (someone else) | caller_left
    outcome      TEXT NOT NULL CHECK (outcome IN ('accepted', 'declined', 'missed', 'phone_missed', 'taken', 'caller_left')),
    response_ms  INTEGER
);
CREATE INDEX call_offers_call_idx ON call_offers (call_id);
CREATE INDEX call_offers_user_idx ON call_offers (user_id, offered_at DESC);

-- The staff member's mobile, rung from the organisation's number.
CREATE TABLE call_legs (
    id                  UUID PRIMARY KEY,
    tenant_id           UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    call_id             UUID NOT NULL REFERENCES calls (id) ON DELETE CASCADE,
    user_id             UUID REFERENCES users (id) ON DELETE SET NULL,
    number              TEXT NOT NULL,
    plivo_call_uuid     TEXT,
    -- dialing | ringing | answered | completed | no_answer | busy | failed
    status              TEXT NOT NULL DEFAULT 'dialing',
    answered_at         TIMESTAMPTZ,
    ended_at            TIMESTAMPTZ,
    duration_secs       INTEGER,
    telephony_cost_inr  DOUBLE PRECISION,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX call_legs_call_idx ON call_legs (call_id);
CREATE INDEX call_legs_uuid_idx ON call_legs (plivo_call_uuid) WHERE plivo_call_uuid IS NOT NULL;
