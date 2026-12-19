-- Laopy production foundation: roles, developer API keys, rupiah payments,
-- credit packages, runtime settings and an audit log.
-- Unit: 1 credit = Rp 1 (so prices and wallet amounts share one unit).

ALTER TABLE users
    ADD COLUMN role TEXT NOT NULL DEFAULT 'user' CHECK (role IN ('user','admin')),
    ADD COLUMN email_verified_at TIMESTAMPTZ;

ALTER TABLE memberships ALTER COLUMN currency SET DEFAULT 'IDR';

CREATE TABLE api_keys (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 60),
    key_prefix TEXT NOT NULL,
    key_hash CHAR(64) NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);
CREATE INDEX api_keys_user_active_idx ON api_keys(user_id) WHERE revoked_at IS NULL;

CREATE TABLE credit_packages (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    price_idr BIGINT NOT NULL CHECK (price_idr > 0),
    credits BIGINT NOT NULL CHECK (credits > 0),
    active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);


CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
INSERT INTO app_settings(key, value) VALUES
    ('usd_idr_rate', '16500'),
    ('margin_percent', '40'),
    ('trial_credits', '5000')
ON CONFLICT (key) DO NOTHING;

CREATE TABLE audit_log (
    id BIGSERIAL PRIMARY KEY,
    actor_user_id UUID REFERENCES users(id),
    action TEXT NOT NULL,
    details JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- EXAMPLE packages: change prices and credits to your own before launch.
INSERT INTO credit_packages(code, name, price_idr, credits) VALUES
    ('hemat', 'Hemat', 25000, 25000),
    ('kerja', 'Kerja', 100000, 105000),
    ('tim',   'Tim',   400000, 440000)
ON CONFLICT (code) DO NOTHING;
