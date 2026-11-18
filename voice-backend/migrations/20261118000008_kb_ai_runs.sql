-- "Optimise with AI" on one uploaded document: what happened and what it
-- cost, for the knowledge base's AI cost breakdown.
CREATE TABLE kb_ai_runs (
    id          UUID PRIMARY KEY,
    tenant_id   UUID NOT NULL REFERENCES tenants (id),
    kb_id       UUID NOT NULL REFERENCES knowledge_bases (id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    -- optimised | kept
    result      TEXT NOT NULL,
    reason      TEXT,
    cost_inr    DOUBLE PRECISION NOT NULL DEFAULT 0,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX kb_ai_runs_kb_idx ON kb_ai_runs (kb_id, created_at DESC);
