-- A23: private provider continuation state for a run's model replies: OpenAI
-- Responses reasoning items (with `encrypted_content`) and Anthropic signed
-- thinking. A stateless (`store: false`) Responses call needs them replayed
-- before its function calls or the model rebuilds its plan every step.
--
-- Kept apart from thread_events on purpose: it is opaque provider data, not
-- text a person reads, so no API, SSE, AHP or console projection reads this
-- table. It only matters while its run is open: a new run clears the
-- thread's rows. One row per journaled assistant.message, bounded in size.
CREATE TABLE thread_provider_state (
    thread_id  uuid NOT NULL,
    seq        bigint NOT NULL,
    items      jsonb NOT NULL CHECK (jsonb_typeof(items) = 'array'
                                     AND octet_length(items::text) <= 1048576),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (thread_id, seq),
    FOREIGN KEY (thread_id, seq) REFERENCES thread_events (thread_id, seq) ON DELETE RESTRICT
);
