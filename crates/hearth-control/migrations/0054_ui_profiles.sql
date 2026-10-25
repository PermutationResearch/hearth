-- Presentation revisions never supply runtime or payment authority.
CREATE TABLE ui_profile_revisions (
    revision uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    profile_id text NOT NULL,
    profile jsonb NOT NULL CHECK (jsonb_typeof(profile) = 'object'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (person_id, profile_id, revision),
    CHECK (profile_id = profile->>'id'),
    CHECK (profile->>'schemaVersion' = '1')
);

CREATE FUNCTION ui_profile_revision_immutable() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'UI profile revisions are immutable' USING ERRCODE = 'check_violation';
END
$$;

CREATE TRIGGER ui_profile_revision_immutable
    BEFORE UPDATE OR DELETE ON ui_profile_revisions
    FOR EACH ROW EXECUTE FUNCTION ui_profile_revision_immutable();

CREATE TABLE ui_preferences (
    person_id uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    profile_id text NOT NULL,
    revision uuid,
    FOREIGN KEY (person_id, profile_id, revision)
        REFERENCES ui_profile_revisions(person_id, profile_id, revision),
    CHECK (revision IS NOT NULL OR profile_id IN ('hearth','chatgpt-style','claude-style','workbench'))
);
