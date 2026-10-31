-- Trial clones (docs/plans/machine-aware-tools.md, slice 2, choice 5): a
-- machine `try_in_clone` makes records the machine it copies and the thread
-- call it serves (`<thread id>:<call id>`). The console labels it, recovery
-- finds a trial whose call was lost, and deleting its source removes it first:
-- the foreign key refuses a delete of a source that still has one.
ALTER TABLE machines
    ADD COLUMN trial_of uuid REFERENCES machines(id),
    ADD COLUMN trial_call text CHECK (trial_call IS NULL OR length(trial_call) BETWEEN 1 AND 200),
    ADD CONSTRAINT machines_trial_pair CHECK ((trial_of IS NULL) = (trial_call IS NULL));
CREATE UNIQUE INDEX machines_trial_call ON machines (trial_call) WHERE trial_call IS NOT NULL;
CREATE INDEX machines_trial_of ON machines (trial_of) WHERE trial_of IS NOT NULL;
