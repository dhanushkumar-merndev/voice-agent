-- Website imports are optimised by the AI: how many pages were rewritten,
-- what it cost (₹, before GST) and why any page was kept as it was.
ALTER TABLE kb_crawls
    ADD COLUMN pages_optimised INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN ai_cost_inr DOUBLE PRECISION NOT NULL DEFAULT 0,
    ADD COLUMN ai_notes JSONB NOT NULL DEFAULT '[]'::jsonb;
