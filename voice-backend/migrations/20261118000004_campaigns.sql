-- Campaigns: an agent calls a list of leads, retrying the ones who did
-- not pick up, and keeps what each call found out.
CREATE TABLE campaigns (
    id              UUID PRIMARY KEY,
    tenant_id       UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    -- A deleted agent pauses its campaigns.
    agent_id        UUID REFERENCES agents(id) ON DELETE SET NULL,
    status          TEXT NOT NULL DEFAULT 'draft'
                    CHECK (status IN ('draft', 'running', 'paused', 'done', 'cancelled')),
    -- Why the campaign stopped by itself (low balance, agent deleted…).
    pause_reason    TEXT,
    -- Tries per lead, the first one included.
    max_attempts    INT NOT NULL DEFAULT 3 CHECK (max_attempts BETWEEN 1 AND 5),
    retry_gap_mins  INT NOT NULL DEFAULT 120 CHECK (retry_gap_mins BETWEEN 10 AND 1440),
    -- Calls at once for this campaign.
    concurrency     INT NOT NULL DEFAULT 2 CHECK (concurrency BETWEEN 1 AND 20),
    -- Local testing only: calls without Plivo.
    simulated       BOOLEAN NOT NULL DEFAULT false,
    created_by      UUID,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    started_at      TIMESTAMPTZ,
    finished_at     TIMESTAMPTZ
);
CREATE INDEX campaigns_tenant_idx ON campaigns (tenant_id, created_at DESC);
CREATE INDEX campaigns_running_idx ON campaigns (id) WHERE status = 'running';

CREATE TABLE campaign_leads (
    id               UUID PRIMARY KEY,
    campaign_id      UUID NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    tenant_id        UUID NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    contact_id       UUID REFERENCES contacts(id) ON DELETE SET NULL,
    phone            TEXT NOT NULL,
    name             TEXT NOT NULL DEFAULT '',
    -- What the import knew: location, event date, occasion, guests, notes…
    context          JSONB NOT NULL DEFAULT '{}',
    status           TEXT NOT NULL DEFAULT 'pending'
                     CHECK (status IN ('pending', 'calling', 'retry', 'done', 'no_answer', 'failed', 'skipped')),
    attempts         INT NOT NULL DEFAULT 0,
    next_attempt_at  TIMESTAMPTZ,
    last_attempt_at  TIMESTAMPTZ,
    last_call_id     UUID,
    -- Qualified, Callback, Not interested, No answer…
    outcome          TEXT,
    quality          TEXT CHECK (quality IN ('hot', 'warm', 'cold')),
    -- Name, location, event date, occasion, guests, summary and the
    -- agent's other fields, from the call that reached them.
    result           JSONB,
    error            TEXT,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (campaign_id, phone)
);
CREATE INDEX campaign_leads_due_idx ON campaign_leads (campaign_id, status, next_attempt_at);
CREATE INDEX campaign_leads_calling_idx ON campaign_leads (id) WHERE status = 'calling';
CREATE INDEX campaign_leads_phone_idx ON campaign_leads (tenant_id, phone);

-- The lead a campaign call was for (no foreign key: calls outlive campaigns).
ALTER TABLE calls ADD COLUMN campaign_lead_id UUID;
CREATE INDEX calls_campaign_lead_idx ON calls (campaign_lead_id) WHERE campaign_lead_id IS NOT NULL;
