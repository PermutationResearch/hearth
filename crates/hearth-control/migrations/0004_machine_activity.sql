-- When someone last had a tunnel open to the machine (set when a tunnel opens
-- and when it closes). The idle sweep stops a running machine whose latest of
-- this and its last state change is older than its idle_stop_minutes, unless a
-- tunnel is open right now.
ALTER TABLE machines ADD COLUMN last_activity_at timestamptz;
