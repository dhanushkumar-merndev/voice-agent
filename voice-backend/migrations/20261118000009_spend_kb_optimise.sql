-- Knowledge base AI optimising is off-call spend too. Imports run before
-- this could not be recorded here (the check refused the kind), so their
-- cost, kept on each import, is copied in once.
ALTER TABLE spend_ledger DROP CONSTRAINT IF EXISTS spend_ledger_kind_check;
ALTER TABLE spend_ledger ADD CONSTRAINT spend_ledger_kind_check
    CHECK (kind IN ('tts_cache', 'prompt_edit', 'kb_optimise'));

INSERT INTO spend_ledger (id, tenant_id, kind, model, units, cost_inr, created_at)
SELECT id, tenant_id, 'kb_optimise', 'sarvam-105b', 0, ai_cost_inr, COALESCE(finished_at, created_at)
FROM kb_crawls
WHERE ai_cost_inr > 0;
