-- A call placed by the CRM's auto dialer. The CRM owns the lead, the script and
-- the result; these two columns are what lets this server report back to it.
ALTER TABLE calls
    ADD COLUMN crm_call_id UUID,
    ADD COLUMN crm_context_token TEXT;

CREATE UNIQUE INDEX calls_crm_call_idx ON calls (crm_call_id) WHERE crm_call_id IS NOT NULL;
