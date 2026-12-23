-- migrate:up
CREATE TABLE public.job (
    id UUID PRIMARY KEY DEFAULT (GEN_RANDOM_UUID()),
    kind TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}',
    unique_key TEXT NULL UNIQUE,
    run_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    locked_until TIMESTAMPTZ NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 20,
    last_error TEXT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TRIGGER trg_job_modified BEFORE UPDATE ON public.job
    FOR EACH ROW EXECUTE PROCEDURE util.f_update_standard_modified_fields();

-- The jobs a worker can claim, in the order it claims them.
CREATE INDEX idx_job_due ON public.job (run_at) WHERE attempts < max_attempts;

COMMENT ON TABLE public.job IS 'Background jobs: enqueued in the caller''s transaction, run by workers after commit.';
COMMENT ON COLUMN public.job.id IS 'The unique id (Primary Key) for this table.';
COMMENT ON COLUMN public.job.kind IS 'What the job does, e.g. authorization.delete_tuples; selects its handler.';
COMMENT ON COLUMN public.job.payload IS 'The job''s arguments, as JSON.';
COMMENT ON COLUMN public.job.unique_key IS 'Set for a recurring job (to its kind), so each schedule has one row.';
COMMENT ON COLUMN public.job.run_at IS 'When the job is next due.';
COMMENT ON COLUMN public.job.locked_until IS 'The lease of the worker running the job; another may claim it once this passes.';
COMMENT ON COLUMN public.job.attempts IS 'How many times the job has been claimed since it last succeeded.';
COMMENT ON COLUMN public.job.max_attempts IS 'Once attempts reaches this, the job is dead: kept for inspection, never claimed.';
COMMENT ON COLUMN public.job.last_error IS 'Why the last attempt failed.';
COMMENT ON COLUMN public.job.created_at IS 'The date / time that this record was created.';
COMMENT ON COLUMN public.job.updated_at IS 'The date / time that this record was last updated.';

-- migrate:down
DROP TABLE public.job;
