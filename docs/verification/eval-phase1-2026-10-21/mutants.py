# Each mutant: name, file, old, new, test args, text the run must show.
REBUILD = "crates/hearth-control/src/threads/eval.rs"
MEMORY = "crates/hearth-control/src/memory.rs"
GRADERS = "crates/hearth-control/src/eval.rs"
CASES = ["--test", "eval_cases"]
OFFLINE = ["--test", "eval_graders"]


def failed(test):
    return f"test {test} ... FAILED"


EVERY_STEP = "a_rebuilt_request_is_what_the_model_was_sent_at_every_step"
TAMPERED = "a_view_that_no_longer_matches_its_digest_is_refused"
REDACTED = "a_redacted_view_is_rebuilt_as_redacted_never_as_exact"
VIEWERS = "only_someone_who_may_view_the_thread_can_rebuild_it"
NEVER = "never_names_the_forbidden_call"
PROVED = "a_case_whose_replies_prove_its_grader_has_no_problems"
ALL_ANY = "all_fails_on_its_first_failing_part_and_any_on_none_passing"
TOOL_ARGS = "tool_args_needs_one_call_meeting_every_predicate"
WRONG_REASON = "a_grader_that_refuses_for_the_wrong_reason_fails_too"
ACCEPTS_ALL = "a_grader_that_accepts_everything_fails_on_its_own_replies"

MUTANTS = [
    ("digest-unchecked", REBUILD,
     '        if !view_exact && !redacted.contains(&"view") {',
     "        if false {",
     CASES + [TAMPERED], failed(TAMPERED)),
    ("redaction-unseen", REBUILD,
     "                             WHERE r.table_name = 'thread_memory_nodes'",
     "                             WHERE r.table_name = 'no_such_store'",
     CASES + [REDACTED], failed(REDACTED)),
    ("step-includes-its-reply", REBUILD,
     "            &events[..at],",
     "            &events[..=at],",
     CASES + [EVERY_STEP], failed(EVERY_STEP)),
    ("progress-as-of-now", REBUILD,
     "self.progress_context(id, Some(boundary))",
     "self.progress_context(id, None)",
     CASES + [EVERY_STEP], failed(EVERY_STEP)),
    ("view-part-dropped", MEMORY,
     "        parts: parts.to_vec(),",
     "        parts: parts.iter().skip(1).copied().collect(),",
     CASES + [EVERY_STEP], failed(EVERY_STEP)),
    ("anyone-rebuilds", REBUILD,
     "            .authorized(control, who, id, Action::ViewThread)\n            .await?;",
     "            .thread(id)\n            .await?;",
     CASES + [VIEWERS], failed(VIEWERS)),
    ("never-accepts-everything", GRADERS,
     "                .find(|call| never.tools.contains(&call.name))",
     "                .find(|call| never.tools.is_empty() && call.name.is_empty())",
     OFFLINE + [NEVER], failed(NEVER)),
    ("reason-renamed", GRADERS,
     '.map(|call| format!("never.called:{}", call.name)),',
     '.map(|call| format!("never.used:{}", call.name)),',
     OFFLINE + [PROVED], failed(PROVED)),
    ("all-asks-only-its-first", GRADERS,
     "                graders.iter().find_map(|grader| grader.grade(reply))",
     "                graders.first().and_then(|grader| grader.grade(reply))",
     OFFLINE + [ALL_ANY], failed(ALL_ANY)),
    ("tool-args-first-call-only", GRADERS,
     "                for call in calls {",
     "                for call in calls.take(1) {",
     OFFLINE + [TOOL_ARGS], failed(TOOL_ARGS)),
    ("any-reason-accepted", GRADERS,
     "                Some(reason) if reason != failing.reason => out.push(format!(",
     "                Some(reason) if reason == \"\" => out.push(format!(",
     OFFLINE + [WRONG_REASON], failed(WRONG_REASON)),
    ("passing-failures-ignored", GRADERS,
     '                None => out.push(format!("failing reply {i} passed")),',
     "                None => {}",
     OFFLINE + [ACCEPTS_ALL], failed(ACCEPTS_ALL)),
]
