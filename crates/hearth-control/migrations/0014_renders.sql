-- Pages agents show in a thread (docs/plans/console-c2-chat.md C2-D3): the
-- html_render tool's self-contained documents, served sandboxed and
-- network-free. Kept with the thread; never changed or deleted.

CREATE TABLE thread_renders (
    id          bigserial PRIMARY KEY,
    thread_id   uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    title       text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    -- The frame height the agent asked for, in CSS pixels.
    height      integer NOT NULL CHECK (height BETWEEN 80 AND 2000),
    html        text NOT NULL CHECK (octet_length(html) BETWEEN 1 AND 524288),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX thread_renders_thread ON thread_renders (thread_id, id);

CREATE TRIGGER thread_renders_append_only BEFORE UPDATE OR DELETE ON thread_renders
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_renders_no_truncate BEFORE TRUNCATE ON thread_renders
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
