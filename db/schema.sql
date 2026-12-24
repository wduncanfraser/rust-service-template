\restrict dbmate

-- Dumped from database version 18.6
-- Dumped by pg_dump version 18.7

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: util; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA util;


--
-- Name: SCHEMA util; Type: COMMENT; Schema: -; Owner: -
--

COMMENT ON SCHEMA util IS 'Schema to contain any utility functions common to the database.';


--
-- Name: uuid-ossp; Type: EXTENSION; Schema: -; Owner: -
--

CREATE EXTENSION IF NOT EXISTS "uuid-ossp" WITH SCHEMA public;


--
-- Name: EXTENSION "uuid-ossp"; Type: COMMENT; Schema: -; Owner: -
--

COMMENT ON EXTENSION "uuid-ossp" IS 'generate universally unique identifiers (UUIDs)';


--
-- Name: f_update_standard_modified_fields(); Type: FUNCTION; Schema: util; Owner: -
--

CREATE FUNCTION util.f_update_standard_modified_fields() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN

    NEW.updated_at = CURRENT_TIMESTAMP;

RETURN NEW;
END
$$;


--
-- Name: FUNCTION f_update_standard_modified_fields(); Type: COMMENT; Schema: util; Owner: -
--

COMMENT ON FUNCTION util.f_update_standard_modified_fields() IS 'This function is used by triggers to update the standard attributes in a table that need to be updated when a record changes.';


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: idempotency_key; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.idempotency_key (
    user_id text NOT NULL,
    key text NOT NULL,
    fingerprint text NOT NULL,
    response_status integer,
    response_body text,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: TABLE idempotency_key; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.idempotency_key IS 'Idempotency-Key values of creates that succeeded, with the response a retry replays.';


--
-- Name: COLUMN idempotency_key.user_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.user_id IS 'The user who sent the key; keys are scoped to their user.';


--
-- Name: COLUMN idempotency_key.key; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.key IS 'The Idempotency-Key header value, as sent.';


--
-- Name: COLUMN idempotency_key.fingerprint; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.fingerprint IS 'The hex SHA-256 of the request''s method, path and body; a retry must match it.';


--
-- Name: COLUMN idempotency_key.response_status; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.response_status IS 'The status of the response a retry replays; NULL only inside the creating transaction.';


--
-- Name: COLUMN idempotency_key.response_body; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.response_body IS 'The body of the response a retry replays, byte for byte; NULL only inside the creating transaction.';


--
-- Name: COLUMN idempotency_key.created_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.created_at IS 'The date / time that this record was created; the key expires a TTL after it.';


--
-- Name: COLUMN idempotency_key.updated_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.idempotency_key.updated_at IS 'The date / time that this record was last updated.';


--
-- Name: job; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.job (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    kind text NOT NULL,
    payload jsonb DEFAULT '{}'::jsonb NOT NULL,
    unique_key text,
    run_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    locked_until timestamp with time zone,
    attempts integer DEFAULT 0 NOT NULL,
    max_attempts integer DEFAULT 20 NOT NULL,
    last_error text,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: TABLE job; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.job IS 'Background jobs: enqueued in the caller''s transaction, run by workers after commit.';


--
-- Name: COLUMN job.id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.id IS 'The unique id (Primary Key) for this table.';


--
-- Name: COLUMN job.kind; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.kind IS 'What the job does, e.g. authorization.delete_tuples; selects its handler.';


--
-- Name: COLUMN job.payload; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.payload IS 'The job''s arguments, as JSON.';


--
-- Name: COLUMN job.unique_key; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.unique_key IS 'Set for a recurring job (to its kind), so each schedule has one row.';


--
-- Name: COLUMN job.run_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.run_at IS 'When the job is next due.';


--
-- Name: COLUMN job.locked_until; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.locked_until IS 'The lease of the worker running the job; another may claim it once this passes.';


--
-- Name: COLUMN job.attempts; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.attempts IS 'How many times the job has been claimed since it last succeeded.';


--
-- Name: COLUMN job.max_attempts; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.max_attempts IS 'Once attempts reaches this, the job is dead: kept for inspection, never claimed.';


--
-- Name: COLUMN job.last_error; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.last_error IS 'Why the last attempt failed.';


--
-- Name: COLUMN job.created_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.created_at IS 'The date / time that this record was created.';


--
-- Name: COLUMN job.updated_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.job.updated_at IS 'The date / time that this record was last updated.';


--
-- Name: schema_migrations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.schema_migrations (
    version character varying NOT NULL
);


--
-- Name: todo; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.todo (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    name text NOT NULL,
    completed_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    created_by_user_id text CONSTRAINT todo_user_id_not_null NOT NULL,
    todo_list_id uuid NOT NULL,
    version bigint DEFAULT 1 NOT NULL
);


--
-- Name: TABLE todo; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.todo IS 'Temporary table to verify integration test functionality. Delete before deploying to a real environment.';


--
-- Name: COLUMN todo.id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.id IS 'The unique id (Primary Key) for this table.';


--
-- Name: COLUMN todo.name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.name IS 'The name for the todo record.';


--
-- Name: COLUMN todo.completed_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.completed_at IS 'The time the todo was marked as completed.';


--
-- Name: COLUMN todo.created_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.created_at IS 'The date / time that this record was created.';


--
-- Name: COLUMN todo.updated_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.updated_at IS 'The date / time that this record was last updated.';


--
-- Name: COLUMN todo.created_by_user_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.created_by_user_id IS 'The id of the user who created this todo item.';


--
-- Name: COLUMN todo.todo_list_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.todo_list_id IS 'The id of the todo list this item belongs to.';


--
-- Name: COLUMN todo.version; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo.version IS 'Incremented by every update; the API''s ETag, for optimistic concurrency.';


--
-- Name: todo_list; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.todo_list (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    name text NOT NULL,
    description text,
    created_by_user_id text NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    version bigint DEFAULT 1 NOT NULL
);


--
-- Name: TABLE todo_list; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON TABLE public.todo_list IS 'A named collection of todo items belonging to a user.';


--
-- Name: COLUMN todo_list.id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.id IS 'The unique id (Primary Key) for this table.';


--
-- Name: COLUMN todo_list.name; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.name IS 'The name of the todo list.';


--
-- Name: COLUMN todo_list.description; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.description IS 'An optional description of the todo list.';


--
-- Name: COLUMN todo_list.created_by_user_id; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.created_by_user_id IS 'The id of the user who created this todo list.';


--
-- Name: COLUMN todo_list.created_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.created_at IS 'The date / time that this record was created.';


--
-- Name: COLUMN todo_list.updated_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.updated_at IS 'The date / time that this record was last updated.';


--
-- Name: COLUMN todo_list.version; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.todo_list.version IS 'Incremented by every update; the API''s ETag, for optimistic concurrency.';


--
-- Name: idempotency_key idempotency_key_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.idempotency_key
    ADD CONSTRAINT idempotency_key_pkey PRIMARY KEY (user_id, key);


--
-- Name: job job_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.job
    ADD CONSTRAINT job_pkey PRIMARY KEY (id);


--
-- Name: job job_unique_key_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.job
    ADD CONSTRAINT job_unique_key_key UNIQUE (unique_key);


--
-- Name: schema_migrations schema_migrations_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.schema_migrations
    ADD CONSTRAINT schema_migrations_pkey PRIMARY KEY (version);


--
-- Name: todo_list todo_list_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.todo_list
    ADD CONSTRAINT todo_list_pkey PRIMARY KEY (id);


--
-- Name: todo todo_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.todo
    ADD CONSTRAINT todo_pkey PRIMARY KEY (id);


--
-- Name: idx_idempotency_key_created_at; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_idempotency_key_created_at ON public.idempotency_key USING btree (created_at);


--
-- Name: idx_job_due; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_job_due ON public.job USING btree (run_at) WHERE (attempts < max_attempts);


--
-- Name: idx_todo_created_by_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_todo_created_by_user_id ON public.todo USING btree (created_by_user_id);


--
-- Name: idx_todo_list_created_by_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_todo_list_created_by_user_id ON public.todo_list USING btree (created_by_user_id);


--
-- Name: idx_todo_todo_list_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_todo_todo_list_id ON public.todo USING btree (todo_list_id);


--
-- Name: idempotency_key trg_idempotency_key_modified; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_idempotency_key_modified BEFORE UPDATE ON public.idempotency_key FOR EACH ROW EXECUTE FUNCTION util.f_update_standard_modified_fields();


--
-- Name: job trg_job_modified; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_job_modified BEFORE UPDATE ON public.job FOR EACH ROW EXECUTE FUNCTION util.f_update_standard_modified_fields();


--
-- Name: todo trg_table_modified; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_table_modified BEFORE UPDATE ON public.todo FOR EACH ROW EXECUTE FUNCTION util.f_update_standard_modified_fields();


--
-- Name: todo_list trg_todo_list_modified; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_todo_list_modified BEFORE UPDATE ON public.todo_list FOR EACH ROW EXECUTE FUNCTION util.f_update_standard_modified_fields();


--
-- Name: todo fk_todo_list; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.todo
    ADD CONSTRAINT fk_todo_list FOREIGN KEY (todo_list_id) REFERENCES public.todo_list(id) ON DELETE CASCADE;


--
-- PostgreSQL database dump complete
--

\unrestrict dbmate


--
-- Dbmate schema migrations
--

INSERT INTO public.schema_migrations (version) VALUES
    ('20250719163205'),
    ('20250719163501'),
    ('20250719174315'),
    ('20260304000000'),
    ('20260426000000'),
    ('20260426000001'),
    ('20261223000000'),
    ('20261224000000'),
    ('20261225000000');
