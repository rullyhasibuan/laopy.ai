ALTER TABLE ai_models
    ADD COLUMN input_price_credits_per_million_tokens BIGINT NOT NULL DEFAULT 0
        CHECK (input_price_credits_per_million_tokens >= 0),
    ADD COLUMN output_price_credits_per_million_tokens BIGINT NOT NULL DEFAULT 0
        CHECK (output_price_credits_per_million_tokens >= 0);

CREATE INDEX ai_models_enabled_provider_idx
    ON ai_models(provider_id, display_name)
    WHERE enabled = true;

CREATE INDEX memberships_active_price_idx
    ON memberships(monthly_price_minor, name)
    WHERE active = true;
