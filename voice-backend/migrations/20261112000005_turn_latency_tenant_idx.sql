-- Dashboard latency statistics read one organisation's recent turns; without
-- this index every request read the whole table.
CREATE INDEX IF NOT EXISTS turn_latency_tenant_created_idx
    ON turn_latency (tenant_id, created_at DESC);
