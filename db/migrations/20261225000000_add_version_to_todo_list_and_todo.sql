-- migrate:up
ALTER TABLE public.todo_list ADD COLUMN version BIGINT NOT NULL DEFAULT 1;
ALTER TABLE public.todo ADD COLUMN version BIGINT NOT NULL DEFAULT 1;

COMMENT ON COLUMN public.todo_list.version IS 'Incremented by every update; the API''s ETag, for optimistic concurrency.';
COMMENT ON COLUMN public.todo.version IS 'Incremented by every update; the API''s ETag, for optimistic concurrency.';

-- migrate:down
ALTER TABLE public.todo DROP COLUMN version;
ALTER TABLE public.todo_list DROP COLUMN version;
