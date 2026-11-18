-- Key details (business name, address, hours…) the AI found missing on an
-- import's website; NULL when not checked. And the answers people typed
-- for them, kept per knowledge base and stored as a "Business details"
-- document the agent can search.
ALTER TABLE kb_crawls ADD COLUMN missing JSONB;
ALTER TABLE knowledge_bases ADD COLUMN details JSONB NOT NULL DEFAULT '{}'::jsonb;
