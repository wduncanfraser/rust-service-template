-- migrate:up
CREATE TABLE public.idempotency_key (
    user_id TEXT NOT NULL,
    key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    response_status INTEGER NULL,
    response_body TEXT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (user_id, key)
);

CREATE TRIGGER trg_idempotency_key_modified BEFORE UPDATE ON public.idempotency_key
    FOR EACH ROW EXECUTE PROCEDURE util.f_update_standard_modified_fields();

-- The expired keys the purge job deletes.
CREATE INDEX idx_idempotency_key_created_at ON public.idempotency_key (created_at);

COMMENT ON TABLE public.idempotency_key IS 'Idempotency-Key values of creates that succeeded, with the response a retry replays.';
COMMENT ON COLUMN public.idempotency_key.user_id IS 'The user who sent the key; keys are scoped to their user.';
COMMENT ON COLUMN public.idempotency_key.key IS 'The Idempotency-Key header value, as sent.';
COMMENT ON COLUMN public.idempotency_key.fingerprint IS 'The hex SHA-256 of the request''s method, path and body; a retry must match it.';
COMMENT ON COLUMN public.idempotency_key.response_status IS 'The status of the response a retry replays; NULL only inside the creating transaction.';
COMMENT ON COLUMN public.idempotency_key.response_body IS 'The body of the response a retry replays, byte for byte; NULL only inside the creating transaction.';
COMMENT ON COLUMN public.idempotency_key.created_at IS 'The date / time that this record was created; the key expires a TTL after it.';
COMMENT ON COLUMN public.idempotency_key.updated_at IS 'The date / time that this record was last updated.';

-- migrate:down
DROP TABLE public.idempotency_key;
