-- How the caller behaved on the call, 1-5 stars:
-- 1 vulgar or abusive language, 2 vulgar but still gave the details asked
-- for, 3 rude or annoying, 4 annoying but answered, 5 smooth.
-- 1-2 stars flag the lead. NULL when not rated (no caller speech).
ALTER TABLE calls
    ADD COLUMN caller_rating SMALLINT CHECK (caller_rating BETWEEN 1 AND 5),
    ADD COLUMN caller_rating_reason TEXT CHECK (length(caller_rating_reason) <= 300);
CREATE INDEX calls_flagged_callers ON calls (tenant_id, created_at DESC) WHERE caller_rating <= 2;
