# Each mutant: name, file, old, new, cargo test args, text the run must show.
C = "crates/hearth-control/src/threads/memory_check.rs"
R = "crates/hearth-control/src/threads/run.rs"
P = ["--test", "thread_properties"]
MEMORY = P + ["memory_is_a_function_of_the_journal"]
BUDGET = P + ["budget_admission_is_the_reference_model_and_its_bound_holds"]
MEMORY_RED = "test memory_is_a_function_of_the_journal ... FAILED"
BUDGET_RED = "test budget_admission_is_the_reference_model_and_its_bound_holds ... FAILED"
MUTANTS = [
    # The check rebuilds a successor from its own journal only.
    ("check-ignores-predecessor", C,
     '            .filter(|e| e.kind == "thread.created")',
     '            .filter(|e| e.kind == "never")',
     MEMORY, MEMORY_RED),
    # The check takes the predecessor's whole journal, not the part before
    # the switch: wrong only once a predecessor is resumed after a switch.
    ("check-ignores-switch-point", C,
     "        before.retain(|e| e.seq <= through);",
     "        before.retain(|e| e.seq <= through || through > 0);",
     MEMORY, MEMORY_RED),
    # A successor starts with no memory.
    ("no-memory-copy", "crates/hearth-control/src/threads/mod.rs",
     "            successors::copy_memory(&*tx, handover.from, row.id).await?;",
     "            let _ = (handover.from, row.id);",
     MEMORY, MEMORY_RED),
    # A cancelled turn leaves nothing in memory, though its journal has it.
    ("cancelled-turn-forgotten", R,
     "        if let Some(run) = &run\n            && thread.execution_block_reason().is_none()\n        {",
     "        if let Some(run) = &run\n            && thread.execution_block_reason().is_none()\n"
     "            && !matches!(ending, Ending::Cancelled(_) | Ending::CancelledWaiting(_))\n        {",
     MEMORY, MEMORY_RED),
    # A successor's usage does not roll up to its predecessor.
    ("usage-not-shared", "crates/hearth-control/src/threads/journal.rs",
     "                 SELECT id, coalesce(parent_thread_id, predecessor_thread_id) AS up FROM threads WHERE id = $1",
     "                 SELECT id, parent_thread_id AS up FROM threads WHERE id = $1",
     BUDGET, BUDGET_RED),
    # Admission reserves nothing for the next prompt.
    ("budget-not-reserving", R,
     "            if self.budget_refuses(id, next).await? {",
     "            if self.budget_refuses(id, next * 0).await? {",
     BUDGET, BUDGET_RED),
    # Admission checks a successor's own budget, not its predecessor's.
    ("budget-not-checked-up", R,
     "                     SELECT id, coalesce(parent_thread_id, predecessor_thread_id) AS up,",
     "                     SELECT id, parent_thread_id AS up,",
     BUDGET, BUDGET_RED),
]
