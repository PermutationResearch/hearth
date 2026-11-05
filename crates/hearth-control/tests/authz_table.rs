//! The whole authorization policy as one table: every subject shape against
//! every action. A change to `authorize` that is not mirrored here fails.

use hearth_control::authz::{Action, Decision, MachineRole, Subject, TeamRole, authorize};

const A: Decision = Decision::Allow;
const D: Decision = Decision::Deny;

fn subject(team: Option<TeamRole>, machine: Option<MachineRole>) -> Subject {
    Subject {
        team_role: team,
        machine_role: machine,
        ..Subject::default()
    }
}

#[test]
fn every_subject_against_every_action() {
    use Action::*;
    use MachineRole as M;
    use TeamRole as T;

    // Columns, in order:
    // CreateTeam EnrollHost ViewTeam ManageMembers ViewAudit CreateMachine
    // ViewMachine Ssh Start Stop Resize Clone Share Configure Delete
    // ViewThread CreateThread MessageThread CancelThread
    // ApproveTool DenyTool SetThreadMode ViewPapercuts ResolvePapercut ReleaseTask
    // AddTask CloseTask StartTask RefreshChanges RemoveWorktree
    // CreateRoutine UpdateRoutine RemoveRoutine RunRoutine
    // CreateTeammate UpdateTeammate RemoveTeammate AskTeammate ManageCapacity
    // ManageEgress RepairMemory ManageTemplates ManageNotes ManageImprovement DraftSkill ManageSkills
    // ManageApprovalRules RestoreMachine CollectScriptSnapshots
    let rows: Vec<(&str, Subject, [Decision; 49])> = vec![
        (
            "stranger",
            subject(None, None),
            [
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
            ],
        ),
        (
            "ex-member who kept an owner grant",
            subject(None, Some(M::Owner)),
            [
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
            ],
        ),
        (
            "member, no grant",
            subject(Some(T::Member), None),
            [
                D, D, A, D, D, A, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, A, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, A, D, D, D, D,
            ],
        ),
        (
            "member, viewer",
            subject(Some(T::Member), Some(M::Viewer)),
            [
                D, D, A, D, D, A, A, D, D, D, D, D, D, D, D, A, D, D, D, D, D, D, A, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, A, D, D, D, D,
            ],
        ),
        (
            "member, editor",
            subject(Some(T::Member), Some(M::Editor)),
            [
                D, D, A, D, D, A, A, A, A, A, D, D, D, D, D, A, A, A, A, A, A, A, A, D, A, A, A, A,
                A, A, A, A, A, A, A, A, A, A, D, D, D, D, D, D, A, D, D, D, D,
            ],
        ),
        (
            "member, owner",
            subject(Some(T::Member), Some(M::Owner)),
            [
                D, D, A, D, D, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, D, A, A, A, A,
                A, A, A, A, A, A, A, A, A, A, D, D, D, D, D, D, A, D, D, A, D,
            ],
        ),
        // Being a team admin or owner is no machine role: they see machines and
        // grant roles on them (themselves included), and need a grant for the
        // rest.
        (
            "team admin, no grant",
            subject(Some(T::Admin), None),
            [
                D, D, A, A, A, A, A, D, D, D, D, D, A, D, D, D, D, D, D, D, D, D, A, A, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, A, A, A, A, A, D, D,
            ],
        ),
        (
            "team owner, no grant",
            subject(Some(T::Owner), None),
            [
                D, D, A, A, A, A, A, D, D, D, D, D, A, D, D, D, D, D, D, D, D, D, A, A, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, D, D, D, D, A, A, A, A, A, D, D,
            ],
        ),
        (
            "team admin with an editor grant",
            subject(Some(T::Admin), Some(M::Editor)),
            [
                D, D, A, A, A, A, A, A, A, A, D, D, A, D, D, A, A, A, A, A, A, A, A, A, A, A, A, A,
                A, A, A, A, A, A, A, A, A, A, D, D, D, D, A, A, A, A, A, D, D,
            ],
        ),
        (
            "team owner with an owner grant",
            subject(Some(T::Owner), Some(M::Owner)),
            [
                D, D, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A, A,
                A, A, A, A, A, A, A, A, A, A, D, D, D, D, A, A, A, A, A, A, D,
            ],
        ),
        (
            "instance admin, not a member",
            Subject {
                instance_admin: true,
                ..Subject::default()
            },
            [
                A, A, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, A, A, D, A, D, D, D, D, D, D, D,
            ],
        ),
        (
            "instance admin with a stale grant",
            Subject {
                instance_admin: true,
                machine_role: Some(M::Owner),
                ..Subject::default()
            },
            [
                A, A, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, A, A, D, A, D, D, D, D, D, D, D,
            ],
        ),
        (
            "local admin (CLI on the host)",
            Subject {
                local_admin: true,
                ..Subject::default()
            },
            [
                A, A, D, A, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D, D,
                D, D, D, D, D, D, D, D, D, D, A, A, A, A, D, D, D, D, D, D, A,
            ],
        ),
    ];

    let actions = [
        CreateTeam,
        EnrollHost,
        ViewTeam,
        ManageMembers,
        ViewAudit,
        CreateMachine,
        ViewMachine,
        Ssh,
        Start,
        Stop,
        Resize,
        Clone,
        Share,
        Configure,
        Delete,
        ViewThread,
        CreateThread,
        MessageThread,
        CancelThread,
        ApproveTool,
        DenyTool,
        SetThreadMode,
        ViewPapercuts,
        ResolvePapercut,
        ReleaseTask,
        AddTask,
        CloseTask,
        StartTask,
        RefreshChanges,
        RemoveWorktree,
        CreateRoutine,
        UpdateRoutine,
        RemoveRoutine,
        RunRoutine,
        CreateTeammate,
        UpdateTeammate,
        RemoveTeammate,
        AskTeammate,
        ManageCapacity,
        ManageEgress,
        RepairMemory,
        ManageTemplates,
        ManageNotes,
        ManageImprovement,
        DraftSkill,
        ManageSkills,
        ManageApprovalRules,
        RestoreMachine,
        CollectScriptSnapshots,
    ];
    assert_eq!(
        actions.len(),
        Action::ALL.len(),
        "table must cover every action"
    );
    let mut wrong = Vec::new();
    for (label, who, expected) in &rows {
        for (action, want) in actions.iter().zip(expected) {
            let got = authorize(who, *action);
            if got != *want {
                wrong.push(format!(
                    "{label}: {} expected {want:?}, got {got:?}",
                    action.name()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "policy mismatches:\n{}", wrong.join("\n"));
}
