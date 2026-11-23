-- Independent post-turn evaluator. No source journal payload is copied here.
CREATE TABLE thread_triage_checkpoints (
    machine_id uuid PRIMARY KEY,
    machine_seq bigint NOT NULL DEFAULT 0 CHECK (machine_seq >= 0),
    last_polled_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE thread_triage_scans (
    thread_id uuid NOT NULL,
    terminal_seq bigint NOT NULL,
    turn_seq bigint,
    detector_version integer NOT NULL CHECK (detector_version > 0),
    scanned_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    status text NOT NULL CHECK (status IN ('scanned', 'unpaired')),
    PRIMARY KEY (thread_id, terminal_seq, detector_version),
    FOREIGN KEY (thread_id, terminal_seq) REFERENCES thread_events (thread_id, seq),
    FOREIGN KEY (thread_id, turn_seq) REFERENCES thread_events (thread_id, seq),
    CHECK ((status = 'scanned' AND turn_seq IS NOT NULL)
        OR (status = 'unpaired' AND turn_seq IS NULL))
);

CREATE TABLE thread_triage_flags (
    thread_id uuid NOT NULL,
    terminal_seq bigint NOT NULL,
    detector_version integer NOT NULL,
    signal text NOT NULL CHECK (signal IN ('tool_error', 'same_tool_retry',
        'verify_failed', 'turn_failed', 'turn_cancelled', 'turn_stopped')),
    evidence_seq bigint NOT NULL,
    subject_call_id text NOT NULL DEFAULT '',
    related_seq bigint,
    PRIMARY KEY (thread_id, terminal_seq, detector_version, signal, evidence_seq),
    FOREIGN KEY (thread_id, terminal_seq, detector_version)
        REFERENCES thread_triage_scans (thread_id, terminal_seq, detector_version),
    FOREIGN KEY (thread_id, evidence_seq) REFERENCES thread_events (thread_id, seq),
    FOREIGN KEY (thread_id, related_seq) REFERENCES thread_events (thread_id, seq),
    CHECK ((signal = 'same_tool_retry' AND related_seq IS NOT NULL AND subject_call_id <> '')
        OR (signal <> 'same_tool_retry' AND related_seq IS NULL AND subject_call_id = ''))
);

CREATE TRIGGER thread_triage_scans_append_only BEFORE UPDATE OR DELETE ON thread_triage_scans
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_triage_scans_no_truncate BEFORE TRUNCATE ON thread_triage_scans
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_triage_flags_append_only BEFORE UPDATE OR DELETE ON thread_triage_flags
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_triage_flags_no_truncate BEFORE TRUNCATE ON thread_triage_flags
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
