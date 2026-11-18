-- Which agent an "Edit with AI" prompt edit was for (NULL: a new agent not
-- saved yet, or other off-call spend).
ALTER TABLE spend_ledger ADD COLUMN agent_id UUID REFERENCES agents (id) ON DELETE SET NULL;
CREATE INDEX spend_ledger_agent ON spend_ledger (agent_id) WHERE agent_id IS NOT NULL;
