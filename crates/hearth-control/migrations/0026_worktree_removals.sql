-- A05: removing a worktree checks that its thread is idle, then runs git on
-- the machine. From that check until git is done the thread is reserved, so
-- no turn can start and make changes a forced removal would discard. Every
-- run start refuses while a live reservation exists. A reservation left by a
-- control plane that stopped mid-removal lapses at reserved_until.
CREATE TABLE worktree_removals (
    thread_id      uuid PRIMARY KEY REFERENCES threads(id) ON DELETE RESTRICT,
    worktree_id    bigint NOT NULL REFERENCES machine_worktrees(id) ON DELETE RESTRICT,
    reserved_by    uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    reserved_until timestamptz NOT NULL
);
