//! The plan's lifecycle cases, replayed with controlled time.

use proptest::prelude::*;

use super::*;
use crate::wire::{Job, RunnerId};

fn job(request: i64, run: i64) -> Job {
    Job {
        request_id: RequestId(request),
        repository: "app".into(),
        owner: "acme".into(),
        job_id: format!("j{request}"),
        workflow_ref: "acme/app/.github/workflows/ci.yml@refs/heads/main".into(),
        display_name: "build".into(),
        workflow_run_id: run,
        event_name: "push".into(),
        labels: vec!["hearth".into()],
        queue_time: None,
    }
}

fn message(id: i64, assigned: i64, events: Vec<JobEvent>) -> Message {
    Message {
        id: MessageId(id),
        statistics: Some(Statistics {
            total_assigned_jobs: assigned,
            ..Statistics::default()
        }),
        events,
        unknown_events: 0,
    }
}

fn started(request: i64, runner: &str) -> JobEvent {
    JobEvent::Started {
        job: job(request, 1),
        runner_id: RunnerId(1),
        runner_name: runner.into(),
    }
}

fn completed(request: i64, runner: Option<&str>, result: &str) -> JobEvent {
    JobEvent::Completed {
        job: job(request, 1),
        result: result.into(),
        runner_id: runner.map(|_| RunnerId(1)),
        runner_name: runner.map(str::to_string),
    }
}

fn read(run: i64) -> Command {
    Command::ReadRun(RunRef {
        owner: "acme".into(),
        repo: "app".into(),
        run,
    })
}

fn limits() -> Limits {
    Limits::new(2, 3600)
}

fn reservations(commands: &[Command]) -> usize {
    commands
        .iter()
        .filter(|c| **c == Command::ReserveRunner)
        .count()
}

#[test]
fn a_job_is_acquired_only_after_a_machine_is_held() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(1, 0, vec![JobEvent::Available(job(9, 1))]), 0);

    let first = ledger.next(&limits(), 0);
    assert_eq!(
        first,
        [Command::ReserveRunner],
        "no machine yet, so no acquire"
    );

    ledger.runner_reserved("r1", 1);
    let second = ledger.next(&limits(), 1);
    assert!(
        second.contains(&Command::Acquire(vec![RequestId(9)])),
        "{second:?}"
    );
    assert!(second.contains(&Command::Boot("r1".into())), "{second:?}");
}

#[test]
fn a_job_with_no_room_stays_at_github() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(1, 0, vec![JobEvent::Available(job(9, 1))]), 0);
    let none = Limits::new(0, 3600);
    assert_eq!(ledger.next(&none, 0), []);
}

#[test]
fn never_more_runners_than_the_limit() {
    let mut ledger = Ledger::default();
    let offers = (1..=5).map(|i| JobEvent::Available(job(i, i))).collect();
    ledger.apply(&message(1, 5, offers), 0);
    assert_eq!(reservations(&ledger.next(&limits(), 0)), 2);
    ledger.runner_reserved("a", 0);
    ledger.runner_reserved("b", 0);
    assert_eq!(reservations(&ledger.next(&limits(), 0)), 0);
}

#[test]
fn the_oldest_offer_is_acquired_first() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(1, 0, vec![JobEvent::Available(job(8, 1))]), 10);
    ledger.apply(&message(2, 0, vec![JobEvent::Available(job(3, 2))]), 20);
    ledger.runner_reserved("r1", 21);
    let commands = ledger.next(&limits(), 21);
    assert!(
        commands.contains(&Command::Acquire(vec![RequestId(8)])),
        "{commands:?}"
    );
}

#[test]
fn a_finished_job_destroys_its_machine_once() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.runner_registered("r1", 1);
    ledger.apply(&message(1, 1, vec![started(9, "r1")]), 2);
    ledger.apply(
        &message(2, 0, vec![completed(9, Some("r1"), "succeeded")]),
        3,
    );

    assert!(
        ledger
            .next(&limits(), 3)
            .contains(&Command::DestroyMachine("r1".into()))
    );
    assert!(
        !ledger
            .next(&limits(), 4)
            .contains(&Command::DestroyMachine("r1".into()))
    );

    ledger.machine_destroyed("r1");
    assert_eq!(ledger.runners().count(), 0);
    let row = ledger.jobs().next().unwrap();
    assert_eq!((row.started_at, row.finished_at), (Some(2), Some(3)));
    assert_eq!(row.result.as_deref(), Some("succeeded"));
}

#[test]
fn an_assignment_taken_back_is_the_same_job_and_may_return() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(1, 1, vec![JobEvent::Assigned(job(9, 1))]), 0);
    ledger.apply(&message(2, 0, vec![completed(9, None, "canceled")]), 300);
    let row = ledger.jobs().next().unwrap();
    assert_eq!((row.state, row.taken_back), (JobState::TakenBack, 1));

    ledger.apply(&message(3, 0, vec![JobEvent::Available(job(9, 1))]), 310);
    assert_eq!(ledger.jobs().next().unwrap().state, JobState::Available);
    assert_eq!(ledger.jobs().count(), 1);
}

#[test]
fn an_idle_runner_nothing_waits_for_is_removed_after_the_grace() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.runner_registered("r1", 1);
    let grace = limits().spare_grace;

    assert!(
        !ledger
            .next(&limits(), grace)
            .contains(&Command::RemoveRunner("r1".into()))
    );
    assert!(
        ledger
            .next(&limits(), grace + 1)
            .contains(&Command::RemoveRunner("r1".into()))
    );
    assert!(
        !ledger
            .next(&limits(), grace + 2)
            .contains(&Command::RemoveRunner("r1".into())),
        "asked once while under way"
    );
}

#[test]
fn a_runner_github_calls_busy_keeps_its_job() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.runner_registered("r1", 1);
    ledger.next(&limits(), 100);
    ledger.runner_busy("r1", 101);
    let commands = ledger.next(&limits(), 102);
    assert!(
        !commands.contains(&Command::DestroyMachine("r1".into())),
        "{commands:?}"
    );
    assert_eq!(ledger.runners().next().unwrap().state, RunnerState::Busy);
}

#[test]
fn a_removed_runner_loses_its_machine() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.runner_registered("r1", 1);
    ledger.runner_removed("r1", 100);
    assert!(
        ledger
            .next(&limits(), 100)
            .contains(&Command::DestroyMachine("r1".into()))
    );
}

#[test]
fn a_job_github_went_quiet_about_is_read_and_forgotten_if_its_run_closed() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(1, 1, vec![JobEvent::Assigned(job(9, 77))]), 0);
    let quiet = limits().quiet_assigned;

    assert!(!ledger.next(&limits(), quiet - 1).contains(&read(77)));
    assert!(ledger.next(&limits(), quiet).contains(&read(77)));
    assert!(
        !ledger.next(&limits(), quiet + 1).contains(&read(77)),
        "not again until the recheck"
    );

    ledger.run_read(77, false, quiet + 2);
    assert_eq!(
        ledger.jobs().next().unwrap().state,
        JobState::Assigned,
        "open run keeps waiting"
    );

    ledger.run_read(77, true, quiet + 3);
    assert_eq!(ledger.jobs().next().unwrap().state, JobState::Completed);
}

#[test]
fn run_reads_stay_within_the_hourly_budget() {
    let mut ledger = Ledger::default();
    let assigned = (1..=100).map(|i| JobEvent::Assigned(job(i, i))).collect();
    ledger.apply(&message(1, 0, assigned), 0);
    let mut limits = limits();
    limits.max_runners = 0;
    let mut reads = 0;
    for pass in 0..10 {
        reads += ledger
            .next(&limits, 600 + pass)
            .iter()
            .filter(|c| matches!(c, Command::ReadRun(_)))
            .count();
    }
    assert_eq!(reads, limits.run_reads_per_hour);
}

#[test]
fn a_job_with_a_runner_is_never_read_about() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.apply(&message(1, 1, vec![started(9, "r1")]), 0);
    let commands = ledger.next(&limits(), 3000);
    assert!(
        !commands.iter().any(|c| matches!(c, Command::ReadRun(_))),
        "{commands:?}"
    );
}

#[test]
fn a_boot_that_never_registers_is_given_up_on() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(1, 1, vec![]), 0);
    ledger.runner_reserved("r1", 0);
    ledger.next(&limits(), 0);
    let commands = ledger.next(&limits(), limits().boot_deadline);
    assert!(
        commands.contains(&Command::DestroyMachine("r1".into())),
        "{commands:?}"
    );
}

#[test]
fn a_job_over_its_limit_is_stopped_and_not_before() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.apply(&message(1, 1, vec![started(9, "r1")]), 10);
    let limit = limits().max_job;
    assert!(
        !ledger
            .next(&limits(), 10 + limit - 1)
            .contains(&Command::StopOverTime("r1".into()))
    );
    assert!(
        ledger
            .next(&limits(), 10 + limit)
            .contains(&Command::StopOverTime("r1".into()))
    );
}

#[test]
fn a_machine_that_stops_by_itself_is_destroyed() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.apply(&message(1, 1, vec![started(9, "r1")]), 1);
    ledger.machine_stopped("r1", 2);
    assert!(
        ledger
            .next(&limits(), 2)
            .contains(&Command::DestroyMachine("r1".into()))
    );
}

#[test]
fn a_new_session_may_reuse_message_numbers() {
    let mut ledger = Ledger::default();
    ledger.apply(&message(5, 0, vec![]), 0);
    ledger.session_opened(None);
    ledger.apply(&message(1, 0, vec![JobEvent::Available(job(9, 1))]), 1);
    assert_eq!(ledger.jobs().count(), 1);
}

#[test]
fn work_under_way_is_asked_for_again_after_a_restart() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.machine_stopped("r1", 1);
    assert!(
        ledger
            .next(&limits(), 1)
            .contains(&Command::DestroyMachine("r1".into()))
    );
    assert!(
        !ledger
            .next(&limits(), 2)
            .contains(&Command::DestroyMachine("r1".into()))
    );

    ledger.session_opened(None);

    assert!(
        ledger
            .next(&limits(), 3)
            .contains(&Command::DestroyMachine("r1".into()))
    );
}

#[test]
fn a_started_job_whose_runner_vanished_is_read_about() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.apply(&message(1, 1, vec![started(9, "r1")]), 0);
    ledger.machine_stopped("r1", 1);
    let quiet = limits().quiet_assigned;
    let commands = ledger.next(&limits(), quiet);
    assert!(commands.contains(&read(1)), "{commands:?}");
    ledger.run_read(1, true, quiet + 1);
    assert_eq!(ledger.take_finished().len(), 1);
}

#[test]
fn finished_jobs_are_taken_once() {
    let mut ledger = Ledger::default();
    ledger.apply(
        &message(1, 0, vec![completed(9, Some("r1"), "succeeded")]),
        3,
    );
    assert_eq!(ledger.take_finished().len(), 1);
    assert_eq!(ledger.take_finished().len(), 0);
}

#[test]
fn a_machine_nothing_knows_is_reported_and_a_lost_one_is_forgotten() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("known", 0);
    ledger.runner_reserved("lost", 0);
    let present = BTreeMap::from([("known".to_string(), true), ("stray".to_string(), true)]);

    let orphans = ledger.machines_seen(&present, 1);

    assert_eq!(orphans, ["stray"]);
    let names: Vec<&str> = ledger.runners().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["known"]);
}

#[test]
fn the_ledger_survives_being_stored_as_json() {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.apply(
        &message(5, 2, vec![JobEvent::Assigned(job(9, 1)), started(8, "r1")]),
        1,
    );
    ledger.next(&limits(), 2);

    let stored = serde_json::to_string(&ledger).unwrap();
    let back: Ledger = serde_json::from_str(&stored).unwrap();

    assert_eq!(back, ledger);
}

fn cached() -> Limits {
    let mut limits = limits();
    limits.cache_ref = Some("refs/heads/main".into());
    limits
}

fn finished_as(event: &str, workflow_ref: &str, result: &str) -> JobEvent {
    let mut job = job(9, 1);
    job.event_name = event.into();
    job.workflow_ref = workflow_ref.into();
    JobEvent::Completed {
        job,
        result: result.into(),
        runner_id: Some(RunnerId(1)),
        runner_name: Some("r1".into()),
    }
}

const MAIN: &str = "acme/app/.github/workflows/ci.yml@refs/heads/main";
const PULL: &str = "acme/app/.github/workflows/ci.yml@refs/pull/7/merge";
const BRANCH: &str = "acme/app/.github/workflows/ci.yml@refs/heads/topic";

fn after(event: &str, workflow_ref: &str, result: &str, limits: &Limits) -> Vec<Command> {
    let mut ledger = Ledger::default();
    ledger.runner_reserved("r1", 0);
    ledger.apply(
        &message(1, 0, vec![finished_as(event, workflow_ref, result)]),
        1,
    );
    ledger.next(limits, 2)
}

#[test]
fn a_successful_push_to_the_cache_ref_becomes_the_seed() {
    let commands = after("push", MAIN, "succeeded", &cached());
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, Command::KeepAsSeed(name, run) if name == "r1" && run.run == 1)),
        "{commands:?}"
    );
}

#[test]
fn nothing_else_may_write_the_cache() {
    for (event, workflow_ref, result) in [
        ("pull_request", PULL, "succeeded"),
        ("pull_request", MAIN, "succeeded"),
        ("push", BRANCH, "succeeded"),
        ("push", MAIN, "failed"),
        ("workflow_dispatch", MAIN, "succeeded"),
        (
            "push",
            "acme/app/.github/workflows/ci.yml@x@refs/heads/main",
            "succeeded",
        ),
        (
            "push",
            "mallory/app/.github/workflows/ci.yml@refs/heads/main",
            "succeeded",
        ),
        ("push", "refs/heads/main", "succeeded"),
    ] {
        let commands = after(event, workflow_ref, result, &cached());
        assert!(
            commands.contains(&Command::DestroyMachine("r1".into())),
            "{event} {workflow_ref} {result}: {commands:?}"
        );
    }
}

#[test]
fn with_the_cache_off_nothing_is_kept() {
    let commands = after("push", MAIN, "succeeded", &limits());
    assert!(
        commands.contains(&Command::DestroyMachine("r1".into())),
        "{commands:?}"
    );
}

#[test]
fn a_new_seed_replaces_the_old_one() {
    let mut ledger = Ledger::default();
    ledger.seed_kept("old");
    ledger.seed_kept("new");
    assert_eq!(ledger.seed(), Some("new"));
    let commands = ledger.next(&limits(), 1);
    assert!(
        commands.contains(&Command::DestroyMachine("old".into())),
        "{commands:?}"
    );
    ledger.machine_destroyed("old");
    assert!(
        !ledger
            .next(&limits(), 2)
            .contains(&Command::DestroyMachine("old".into()))
    );
}

#[test]
fn a_seed_is_no_orphan_and_a_lost_one_is_forgotten() {
    let mut ledger = Ledger::default();
    ledger.seed_kept("seed");
    let present = BTreeMap::from([("seed".to_string(), false)]);
    assert!(ledger.machines_seen(&present, 1).is_empty());
    assert_eq!(ledger.seed(), Some("seed"));

    ledger.machines_seen(&BTreeMap::new(), 2);
    assert_eq!(ledger.seed(), None);
}

fn any_event() -> impl Strategy<Value = JobEvent> {
    (1i64..5, 0u8..5, prop::sample::select(vec!["a", "b"])).prop_map(|(request, kind, runner)| {
        match kind {
            0 => JobEvent::Available(job(request, request)),
            1 => JobEvent::Assigned(job(request, request)),
            2 => started(request, runner),
            3 => completed(request, Some(runner), "succeeded"),
            _ => completed(request, None, "canceled"),
        }
    })
}

proptest! {
    /// Redelivering any message changes nothing: the commit-then-acknowledge loop
    /// repeats a message whenever a crash falls between the two.
    #[test]
    fn handling_a_message_twice_is_handling_it_once(
        batches in prop::collection::vec((prop::collection::vec(any_event(), 0..6), 0i64..4), 1..8),
    ) {
        let messages: Vec<Message> = batches
            .into_iter()
            .enumerate()
            .map(|(i, (events, assigned))| message(i as i64, assigned, events))
            .collect();
        let mut once = Ledger::default();
        let mut twice = Ledger::default();
        for runner in ["a", "b"] {
            once.runner_reserved(runner, 0);
            twice.runner_reserved(runner, 0);
        }
        for (now, m) in messages.iter().enumerate() {
            once.apply(m, now as u64);
            twice.apply(m, now as u64);
            twice.apply(m, now as u64);
        }
        prop_assert_eq!(once, twice);
    }

    /// However events and time run, live runners never pass the limit, and a
    /// completed job stays completed.
    #[test]
    fn the_limit_and_completion_hold_under_any_history(
        batches in prop::collection::vec((prop::collection::vec(any_event(), 0..6), 0i64..6), 1..12),
        max in 0usize..4,
    ) {
        let limits = Limits::new(max, 3600);
        let mut ledger = Ledger::default();
        let mut completed: BTreeSet<RequestId> = BTreeSet::new();
        let mut names = 0;
        for (i, (events, assigned)) in batches.into_iter().enumerate() {
            let now = (i as u64) * 100;
            ledger.apply(&message(i as i64, assigned, events), now);
            for command in ledger.next(&limits, now) {
                if command == Command::ReserveRunner {
                    names += 1;
                    ledger.runner_reserved(&format!("n{names}"), now);
                }
            }
            let live = ledger
                .runners()
                .filter(|r| r.state != RunnerState::Finished)
                .count();
            prop_assert!(live <= max, "{live} live runners over {max}");
            for row in ledger.jobs() {
                if row.state == JobState::Completed {
                    completed.insert(row.request);
                } else {
                    prop_assert!(!completed.contains(&row.request), "{row:?} came back");
                }
            }
        }
    }
}
