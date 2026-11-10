-- What each organisation is charged, and its wallet.
--
-- Money is stored in paise (integers) so balances never drift. A prepaid
-- organisation spends a balance it tops up; a postpaid one runs up a
-- negative balance (what it owes) up to an optional credit limit.
-- Rates are set by the platform owner: a default card in
-- `platform_settings`, optionally overridden per organisation.

ALTER TABLE tenants
    ADD COLUMN billing_mode        TEXT NOT NULL DEFAULT 'prepaid'
                                   CHECK (billing_mode IN ('prepaid', 'postpaid')),
    -- Prepaid: money left. Postpaid: negative = owed.
    ADD COLUMN balance_paise       BIGINT NOT NULL DEFAULT 0,
    -- Postpaid only: how far below zero the balance may go; NULL = no limit.
    ADD COLUMN credit_limit_paise  BIGINT CHECK (credit_limit_paise >= 0),
    -- Warn the organisation when what it can still spend falls below this.
    ADD COLUMN low_balance_paise   BIGINT NOT NULL DEFAULT 10000 CHECK (low_balance_paise >= 0),
    -- Rate card overrides ({"ai_per_min": 4.5, ...}); NULL = platform default.
    ADD COLUMN rates               JSONB;

-- The original organisation keeps calling as before: postpaid, no limit.
UPDATE tenants SET billing_mode = 'postpaid'
 WHERE id = '00000000-0000-0000-0000-000000000001';

CREATE TABLE platform_settings (
    key         TEXT PRIMARY KEY,
    value       JSONB NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ₹ before GST. pulse_secs: 60 = per started minute, 1 = per second.
INSERT INTO platform_settings (key, value) VALUES ('rates', '{
    "ai_per_min": 6.0,
    "staff_per_min": 2.5,
    "ivr_per_min": 1.0,
    "pulse_secs": 60,
    "number_rental_per_month": 500.0,
    "gst_percent": 18.0
}'::jsonb);

CREATE TABLE billing_ledger (
    id                   UUID PRIMARY KEY,
    tenant_id            UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    kind                 TEXT NOT NULL
                         CHECK (kind IN ('call', 'number_rental', 'topup', 'adjustment')),
    call_id              UUID REFERENCES calls (id) ON DELETE SET NULL,
    -- Signed: charges are negative, top-ups positive.
    amount_paise         BIGINT NOT NULL,
    balance_after_paise  BIGINT NOT NULL,
    note                 TEXT NOT NULL DEFAULT '',
    -- Rentals: the month and number they cover, so each is charged once.
    period               TEXT,
    created_by           UUID REFERENCES users (id) ON DELETE SET NULL,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX billing_ledger_tenant_idx ON billing_ledger (tenant_id, created_at DESC);
CREATE UNIQUE INDEX billing_ledger_call_idx ON billing_ledger (call_id) WHERE kind = 'call';
CREATE UNIQUE INDEX billing_ledger_period_idx ON billing_ledger (tenant_id, kind, period)
    WHERE period IS NOT NULL;

ALTER TABLE calls
    -- What the organisation was charged, GST included; NULL until charged.
    ADD COLUMN charge_paise      BIGINT,
    -- {lines: [{kind, secs, billed_secs, rate_per_min, amount}], subtotal, gst_percent, gst, total}
    ADD COLUMN charge_breakdown  JSONB;
CREATE INDEX calls_uncharged_idx ON calls (ended_at) WHERE charge_paise IS NULL AND ended_at IS NOT NULL;

-- Calls from before billing existed are not charged retroactively.
UPDATE calls SET charge_paise = 0,
       charge_breakdown = '{"lines": [], "subtotal": 0, "gst": 0, "total": 0, "before_billing": true}'::jsonb;
