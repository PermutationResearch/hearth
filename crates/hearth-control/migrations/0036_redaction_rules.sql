-- Historical redaction, slice 2 (docs/plans/historical-redaction.md): the
-- rule database and the profiles that choose from it.
--
-- A rule set is generated at `migrate` from the vendored gitleaks ruleset and
-- Hearth's own rules (redaction::rules::install), named by a revision derived
-- from those files and the generator, and never changes. The serving role
-- cannot write one (db::apply_runtime_grants).
--
-- A profile names the rules a run applies, one by one. It never changes once
-- created, except to move from draft to published to retired, and only
-- rules that apply to stored text may be named.

CREATE TABLE redaction_rule_sets (
    revision         text PRIMARY KEY CHECK (revision ~ '^[0-9a-f]{64}$'),
    generator        integer NOT NULL CHECK (generator >= 1),
    -- Where the rules came from: gitleaks release, commit and digest, the
    -- digest of Hearth's rules.
    sources          jsonb NOT NULL,
    global_allowlist jsonb NOT NULL CHECK (jsonb_typeof(global_allowlist) = 'array'),
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE redaction_rules (
    revision    text NOT NULL REFERENCES redaction_rule_sets (revision) ON DELETE RESTRICT,
    rule_id     text NOT NULL CHECK (length(rule_id) BETWEEN 1 AND 200),
    source      text NOT NULL CHECK (source IN ('gitleaks', 'hearth')),
    spec        jsonb NOT NULL CHECK (jsonb_typeof(spec) = 'object'),
    -- Why the rule cannot apply to stored text (it matches file paths, its
    -- regex does not compile here); NULL when it can.
    unsupported text,
    PRIMARY KEY (revision, rule_id)
);

CREATE TRIGGER redaction_rule_sets_append_only BEFORE UPDATE OR DELETE ON redaction_rule_sets
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_rule_sets_no_truncate BEFORE TRUNCATE ON redaction_rule_sets
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_rules_append_only BEFORE UPDATE OR DELETE ON redaction_rules
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_rules_no_truncate BEFORE TRUNCATE ON redaction_rules
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE redaction_profiles (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name            text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    revision        text NOT NULL REFERENCES redaction_rule_sets (revision) ON DELETE RESTRICT,
    rule_ids        text[] NOT NULL CHECK (cardinality(rule_ids) >= 1),
    compiled_sha256 bytea NOT NULL CHECK (octet_length(compiled_sha256) = 32),
    status          text NOT NULL DEFAULT 'draft'
                    CHECK (status IN ('draft', 'published', 'retired')),
    -- NULL when the local admin created it.
    created_by      uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    published_at    timestamptz,
    retired_at      timestamptz,
    CHECK ((status = 'draft') = (published_at IS NULL)),
    CHECK ((status = 'retired') = (retired_at IS NOT NULL))
);

-- Every named rule exists in the profile's rule set, once, and applies to
-- stored text.
CREATE FUNCTION redaction_profiles_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(DISTINCT id) FROM unnest(NEW.rule_ids) id) <> cardinality(NEW.rule_ids) THEN
        RAISE EXCEPTION 'a redaction profile names each rule once';
    END IF;
    IF (SELECT count(*) FROM redaction_rules r
         WHERE r.revision = NEW.revision AND r.rule_id = ANY (NEW.rule_ids)
           AND r.unsupported IS NULL) <> cardinality(NEW.rule_ids) THEN
        RAISE EXCEPTION 'a redaction profile names only rules of its rule set that apply to stored text';
    END IF;
    RETURN NEW;
END
$$;

-- Created as a draft; then only draft -> published -> retired, nothing else.
CREATE FUNCTION redaction_profiles_lifecycle() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'redaction profiles are kept';
    END IF;
    IF (NEW.id, NEW.name, NEW.revision, NEW.rule_ids, NEW.compiled_sha256, NEW.created_by,
        NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.name, OLD.revision, OLD.rule_ids, OLD.compiled_sha256, OLD.created_by,
        OLD.created_at) THEN
        RAISE EXCEPTION 'a redaction profile does not change once created';
    END IF;
    IF NOT ((OLD.status = 'draft' AND NEW.status = 'published' AND OLD.published_at IS NULL)
            OR (OLD.status = 'published' AND NEW.status = 'retired'
                AND NEW.published_at = OLD.published_at)) THEN
        RAISE EXCEPTION 'a redaction profile goes from draft to published to retired';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER redaction_profiles_rules BEFORE INSERT ON redaction_profiles
    FOR EACH ROW EXECUTE FUNCTION redaction_profiles_rules();
CREATE TRIGGER redaction_profiles_lifecycle BEFORE UPDATE OR DELETE ON redaction_profiles
    FOR EACH ROW EXECUTE FUNCTION redaction_profiles_lifecycle();
CREATE TRIGGER redaction_profiles_no_truncate BEFORE TRUNCATE ON redaction_profiles
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
