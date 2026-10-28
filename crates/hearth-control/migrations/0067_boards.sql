-- Boards, phase 1 (docs/plans/boards-and-goal-waves.md): a small board on a
-- machine, at most 100 posts of at most 2,048 characters, whose posts form an
-- append-only hash chain.
--
-- One lock: every post locks its board's row, takes the next number and the
-- chain head from it, and moves them on, in the post's own transaction. The
-- same row holds the board's token budget, so a later reservation (goal waves,
-- phase 2) commits with its post or not at all.
--
-- A link covers the text's digest, kept beside it, not the text, as the
-- journal's does since migration 34: a redaction may replace a post's text
-- and every link still holds. Each such replacement is recorded in
-- `board_post_redactions`, and `integrity::verify` checks a post's text
-- against its latest recorded digest, or its original one.
--
-- hash = sha256(previous hash || fields joined by U+001F); the first previous
-- hash is 32 zero bytes.

CREATE TABLE boards (
    id              uuid PRIMARY KEY,
    team_id         uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    machine_id      uuid NOT NULL REFERENCES machines (id) ON DELETE RESTRICT,
    created_by      uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    name            text NOT NULL CHECK (length(name) BETWEEN 1 AND 100 AND name !~ '[[:cntrl:]]'),
    workdir         text NOT NULL CHECK (length(workdir) BETWEEN 1 AND 4096),
    tokens_budget   bigint NOT NULL CHECK (tokens_budget > 0),
    tokens_reserved bigint NOT NULL DEFAULT 0
                    CHECK (tokens_reserved >= 0 AND tokens_reserved <= tokens_budget),
    -- The chain's head: the last post's number and hash.
    seq             bigint NOT NULL DEFAULT 0 CHECK (seq BETWEEN 0 AND 100),
    head            bytea NOT NULL DEFAULT decode(repeat('00', 32), 'hex')
                    CHECK (octet_length(head) = 32),
    created_at      timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX boards_machine ON boards (machine_id, created_at);

CREATE TABLE board_posts (
    board_id      uuid NOT NULL REFERENCES boards (id) ON DELETE RESTRICT,
    seq           bigint NOT NULL CHECK (seq BETWEEN 1 AND 100),
    at            timestamptz NOT NULL DEFAULT clock_timestamp(),
    author_kind   text NOT NULL CHECK (author_kind IN ('user', 'thread', 'system')),
    author_user   uuid REFERENCES users (id) ON DELETE RESTRICT,
    author_thread uuid REFERENCES threads (id) ON DELETE RESTRICT,
    kind          text NOT NULL CHECK (kind IN ('note', 'report', 'goal', 'decision')),
    -- 2,048 characters as written; a redaction marker may make it longer, and
    -- the redaction cuts it back to this limit.
    text          text NOT NULL CHECK (length(text) BETWEEN 1 AND 2048),
    -- The control plane's mechanical checks on a goal (phase 2).
    checks        jsonb CHECK (checks IS NULL OR jsonb_typeof(checks) = 'object'),
    text_sha256   bytea NOT NULL CHECK (octet_length(text_sha256) = 32),
    prev_hash     bytea NOT NULL CHECK (octet_length(prev_hash) = 32),
    hash          bytea NOT NULL CHECK (octet_length(hash) = 32),
    PRIMARY KEY (board_id, seq),
    CHECK ((author_kind = 'user') = (author_user IS NOT NULL)),
    CHECK ((author_kind = 'thread') = (author_thread IS NOT NULL))
);

-- The bytes one link covers. `integrity::verify` rebuilds them in Rust.
CREATE FUNCTION board_post_bytes(p board_posts) RETURNS bytea
LANGUAGE sql STABLE AS $$
    SELECT convert_to(concat_ws(chr(31),
        p.board_id::text,
        p.seq::text,
        (extract(epoch FROM p.at) * 1000000)::bigint::text,
        p.author_kind,
        coalesce(p.author_user::text, ''),
        coalesce(p.author_thread::text, ''),
        p.kind,
        encode(p.text_sha256, 'hex'),
        coalesce(p.checks::text, '')), 'UTF8')
$$;

-- The one lock. Whatever number, time, digest or links a client sends are
-- replaced. Runs as the table owner, so the serving role cannot move a
-- board's head itself (boards_rules).
CREATE FUNCTION board_posts_chain() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    b boards;
BEGIN
    SELECT * INTO b FROM boards WHERE id = NEW.board_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'no board %', NEW.board_id;
    END IF;
    IF b.seq >= 100 THEN
        RAISE EXCEPTION 'board % is full: it holds 100 posts', NEW.board_id
            USING ERRCODE = 'check_violation';
    END IF;
    NEW.seq := b.seq + 1;
    NEW.at := clock_timestamp();
    NEW.text_sha256 := sha256(convert_to(NEW.text, 'UTF8'));
    NEW.prev_hash := b.head;
    NEW.hash := sha256(b.head || board_post_bytes(NEW));
    PERFORM set_config('hearth.board_chain', NEW.board_id::text, true);
    UPDATE boards SET seq = NEW.seq, head = NEW.hash WHERE id = NEW.board_id;
    PERFORM set_config('hearth.board_chain', '', true);
    RETURN NEW;
END
$$;

CREATE TRIGGER zz_board_posts_chain BEFORE INSERT ON board_posts
    FOR EACH ROW EXECUTE FUNCTION board_posts_chain();

-- A board keeps what it was created with. Its head moves only through
-- board_posts_chain(): one step, as the owner, while that function names the
-- board. Its reservation may move (goal waves, phase 2). A redaction may
-- change its name.
CREATE FUNCTION boards_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'a board is never deleted';
    END IF;
    IF (NEW.id, NEW.team_id, NEW.machine_id, NEW.created_by, NEW.workdir,
        NEW.tokens_budget, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.machine_id, OLD.created_by, OLD.workdir,
        OLD.tokens_budget, OLD.created_at) THEN
        RAISE EXCEPTION 'a board keeps what it was created with';
    END IF;
    IF NEW.name IS DISTINCT FROM OLD.name
       AND NOT redaction_permits('boards', to_jsonb(OLD), to_jsonb(NEW)) THEN
        RAISE EXCEPTION 'a board keeps its name';
    END IF;
    IF (NEW.seq, NEW.head) IS DISTINCT FROM (OLD.seq, OLD.head)
       AND (NEW.seq <> OLD.seq + 1
            OR coalesce(current_setting('hearth.board_chain', true), '') <> NEW.id::text
            OR current_user <> (SELECT pg_get_userbyid(relowner) FROM pg_class
                                 WHERE oid = 'boards'::regclass)) THEN
        RAISE EXCEPTION 'a board''s head moves only with a post';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER boards_rules BEFORE UPDATE OR DELETE ON boards
    FOR EACH ROW EXECUTE FUNCTION boards_rules();
CREATE TRIGGER boards_no_truncate BEFORE TRUNCATE ON boards
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Posts are never edited or removed, except a redaction of their text.
CREATE TRIGGER board_posts_append_only BEFORE DELETE ON board_posts
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER board_posts_append_only_update BEFORE UPDATE ON board_posts FOR EACH ROW
    WHEN (NOT redaction_permits('board_posts', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER board_posts_no_truncate BEFORE TRUNCATE ON board_posts
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Every replacement of a post's text, in order: the digest before and after.
CREATE TABLE board_post_redactions (
    board_id    uuid NOT NULL,
    seq         bigint NOT NULL,
    ordinal     integer NOT NULL CHECK (ordinal >= 1),
    from_sha256 bytea NOT NULL CHECK (octet_length(from_sha256) = 32),
    to_sha256   bytea NOT NULL CHECK (octet_length(to_sha256) = 32),
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (board_id, seq, ordinal),
    FOREIGN KEY (board_id, seq) REFERENCES board_posts (board_id, seq) ON DELETE RESTRICT
);

CREATE TRIGGER board_post_redactions_append_only BEFORE UPDATE OR DELETE ON board_post_redactions
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER board_post_redactions_no_truncate BEFORE TRUNCATE ON board_post_redactions
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE FUNCTION board_posts_record_redaction() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    n integer;
BEGIN
    IF NEW.text IS DISTINCT FROM OLD.text THEN
        SELECT coalesce(max(ordinal), 0) + 1 INTO n
          FROM board_post_redactions WHERE board_id = NEW.board_id AND seq = NEW.seq;
        INSERT INTO board_post_redactions (board_id, seq, ordinal, from_sha256, to_sha256)
        VALUES (NEW.board_id, NEW.seq, n,
                sha256(convert_to(OLD.text, 'UTF8')), sha256(convert_to(NEW.text, 'UTF8')));
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER board_posts_record_redaction AFTER UPDATE ON board_posts
    FOR EACH ROW EXECUTE FUNCTION board_posts_record_redaction();

-- A board's name and its posts' text are text: historical redaction covers
-- them.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('boards', '{id}', '{uuid}', '{name}', '{text}', NULL),
    ('board_posts', '{board_id,seq}', '{uuid,bigint}', '{text}', '{text}', 'author_thread');
