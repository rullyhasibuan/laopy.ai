CREATE EXTENSION IF NOT EXISTS pgcrypto;

CREATE TABLE users (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','active','suspended','closed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE memberships (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    monthly_price_minor BIGINT NOT NULL CHECK (monthly_price_minor >= 0),
    currency CHAR(3) NOT NULL DEFAULT 'USD',
    included_credits BIGINT NOT NULL DEFAULT 0 CHECK (included_credits >= 0),
    active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE user_subscriptions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id),
    membership_id UUID NOT NULL REFERENCES memberships(id),
    status TEXT NOT NULL CHECK (status IN ('pending','active','past_due','cancelled','expired')),
    current_period_start TIMESTAMPTZ NOT NULL,
    current_period_end TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE wallets (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL UNIQUE REFERENCES users(id),
    balance_credits BIGINT NOT NULL DEFAULT 0 CHECK (balance_credits >= 0),
    reserved_credits BIGINT NOT NULL DEFAULT 0 CHECK (reserved_credits >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE wallet_ledger (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    wallet_id UUID NOT NULL REFERENCES wallets(id),
    user_id UUID NOT NULL REFERENCES users(id),
    entry_type TEXT NOT NULL CHECK (entry_type IN ('credit','debit','reserve','release','capture','refund','adjustment')),
    amount_credits BIGINT NOT NULL CHECK (amount_credits > 0),
    reference_type TEXT NOT NULL,
    reference_id UUID NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    description TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX wallet_ledger_wallet_created_idx ON wallet_ledger(wallet_id, created_at DESC);

CREATE TABLE ai_providers (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT false
);

CREATE TABLE ai_models (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    provider_id UUID NOT NULL REFERENCES ai_providers(id),
    model_code TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    input_cost_per_million_microusd BIGINT NOT NULL CHECK (input_cost_per_million_microusd >= 0),
    output_cost_per_million_microusd BIGINT NOT NULL CHECK (output_cost_per_million_microusd >= 0),
    enabled BOOLEAN NOT NULL DEFAULT false
);

CREATE TABLE ai_requests (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id),
    model_id UUID NOT NULL REFERENCES ai_models(id),
    idempotency_key TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('reserved','running','succeeded','failed','refunded')),
    reserved_credits BIGINT NOT NULL CHECK (reserved_credits >= 0),
    charged_credits BIGINT CHECK (charged_credits >= 0),
    input_tokens BIGINT,
    output_tokens BIGINT,
    provider_cost_microusd BIGINT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    UNIQUE(user_id, idempotency_key)
);

CREATE TABLE crypto_payment_orders (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id),
    provider TEXT NOT NULL,
    provider_invoice_id TEXT,
    asset_code TEXT NOT NULL,
    network_code TEXT NOT NULL,
    amount_minor NUMERIC(38, 18) NOT NULL CHECK (amount_minor > 0),
    currency_code CHAR(3) NOT NULL,
    credit_amount BIGINT NOT NULL CHECK (credit_amount > 0),
    status TEXT NOT NULL CHECK (status IN ('created','pending','confirming','paid','settled','underpaid','overpaid','expired','cancelled','failed','review_required','refunded')),
    idempotency_key TEXT NOT NULL,
    expires_at TIMESTAMPTZ,
    paid_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(user_id, idempotency_key),
    UNIQUE(provider, provider_invoice_id)
);

CREATE TABLE payment_webhook_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    provider TEXT NOT NULL,
    provider_event_id TEXT NOT NULL,
    payload JSONB NOT NULL,
    signature_verified BOOLEAN NOT NULL DEFAULT false,
    processed_at TIMESTAMPTZ,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(provider, provider_event_id)
);

INSERT INTO ai_providers(code, display_name) VALUES
 ('openai','OpenAI'), ('anthropic','Anthropic'), ('google','Google Gemini'),
 ('deepseek','DeepSeek'), ('xai','xAI')
ON CONFLICT (code) DO NOTHING;
