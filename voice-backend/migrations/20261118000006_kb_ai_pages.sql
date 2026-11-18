-- Per page of a website import: what the AI did and what it cost, for the
-- cost breakdown on the knowledge base page.
-- [{name, url, result: optimised|kept|overview|no_overview, reason, cost_inr}]
ALTER TABLE kb_crawls ADD COLUMN ai_pages JSONB NOT NULL DEFAULT '[]'::jsonb;
