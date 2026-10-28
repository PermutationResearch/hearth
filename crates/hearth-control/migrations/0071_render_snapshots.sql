-- Static snapshots of html_render pages
-- (docs/plans/html-render-static-snapshots.md, section 6). A page is drawn
-- once at publication, with no network, in each colour scheme and at the
-- desktop and the phone width; what its scripts left is cleaned of every
-- script and stored here. Readers are served the snapshot, never the
-- agent's page. Kept with the page; never changed or deleted, except by a
-- redaction of its text.

-- A snapshot names its page and that page's thread together, so the
-- thread a redaction waits on is the page's own.
ALTER TABLE thread_renders
    ADD CONSTRAINT thread_renders_id_thread UNIQUE (id, thread_id);

CREATE TABLE thread_render_snapshots (
    render_id   bigint NOT NULL,
    scheme      text NOT NULL CHECK (scheme IN ('light', 'dark')),
    -- The width it was drawn at, in CSS pixels: the reply column on a
    -- desktop, or a phone's.
    width       integer NOT NULL CHECK (width IN (320, 728)),
    thread_id   uuid NOT NULL,
    html        text NOT NULL CHECK (octet_length(html) BETWEEN 1 AND 2097152),
    -- The page's height as drawn, in CSS pixels, within the frame's limits.
    height      integer NOT NULL CHECK (height BETWEEN 80 AND 2000),
    -- The cleaning policy the snapshot passed (hearth-render-sanitize).
    policy      text NOT NULL CHECK (length(policy) BETWEEN 1 AND 100),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (render_id, scheme, width),
    FOREIGN KEY (render_id, thread_id) REFERENCES thread_renders (id, thread_id)
        ON DELETE RESTRICT
);

CREATE TRIGGER thread_render_snapshots_append_only BEFORE DELETE ON thread_render_snapshots
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_render_snapshots_append_only_update BEFORE UPDATE ON thread_render_snapshots
    FOR EACH ROW
    WHEN (NOT redaction_permits('thread_render_snapshots', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_render_snapshots_no_truncate BEFORE TRUNCATE ON thread_render_snapshots
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('thread_render_snapshots', '{render_id,scheme,width}', '{bigint,text,integer}', '{html}', '{text}',
     'thread_id');
