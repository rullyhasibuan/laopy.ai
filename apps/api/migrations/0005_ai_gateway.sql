ALTER TABLE ai_models
    ADD COLUMN max_output_tokens INTEGER NOT NULL DEFAULT 4096
        CHECK (max_output_tokens BETWEEN 1 AND 131072);

ALTER TABLE ai_requests
    ADD COLUMN response_json JSONB,
    ADD COLUMN error_code TEXT;

CREATE INDEX ai_requests_user_created_idx
    ON ai_requests(user_id, created_at DESC);
