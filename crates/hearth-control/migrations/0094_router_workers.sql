-- Router and Workers (docs/plans/router-workers.md). A subscription lets a Worker
-- hear later events from one source. A delivery is one row per subscription and
-- event, so a repeated webhook or a restart mid-delivery adds nothing. The events
-- themselves stay in thread_events: there is no second event store.
CREATE TABLE thread_subscriptions (
    id         uuid PRIMARY KEY,
    thread_id  uuid NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    source     text NOT NULL CHECK (length(source) BETWEEN 1 AND 300),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz
);
CREATE UNIQUE INDEX thread_subscriptions_live
    ON thread_subscriptions (thread_id, source) WHERE revoked_at IS NULL;
CREATE INDEX thread_subscriptions_source
    ON thread_subscriptions (source) WHERE revoked_at IS NULL;

CREATE TABLE thread_subscription_deliveries (
    subscription_id uuid NOT NULL REFERENCES thread_subscriptions(id) ON DELETE CASCADE,
    delivery_id     text NOT NULL CHECK (length(delivery_id) BETWEEN 1 AND 200),
    delivered_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (subscription_id, delivery_id)
);
