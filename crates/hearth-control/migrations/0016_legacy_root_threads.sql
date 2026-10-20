-- Classify only threads that exist at cutover. Keep their workspace, starter,
-- journal and memory intact: an operator chooses which files and ownership to
-- migrate, and starts a new thread in an owned directory.
ALTER TABLE threads ADD COLUMN requires_workspace_migration boolean NOT NULL DEFAULT false;

UPDATE threads SET requires_workspace_migration = true
 WHERE workdir = '/root' OR workdir LIKE '/root/%';
