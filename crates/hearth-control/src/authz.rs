//! Who may do what. One pure function decides every action; every API path,
//! the SSH certificate minter and the tunnel call it, so there is one place
//! to read and one table to test.
//!
//! Rules:
//! - Instance-level actions (create a team, enroll a host) need an instance
//!   admin, or the local admin running the `hearth-control` CLI on the host.
//! - Team membership comes first. A machine grant counts only while its holder
//!   is still a member of the machine's team, so removing someone from a team
//!   removes all their machine access at once.
//! - Machine grants are viewer < editor < owner, and every machine role is an
//!   explicit grant: team owners and admins hold none by being admins. They
//!   see every machine in the team and may grant roles on it, themselves
//!   included, and each grant is audited like any other change. What runs
//!   inside a machine (threads, connections, tools) needs a grant.
//! - Instance admins get no machine access by being admins: they manage the
//!   installation, not what is inside the machines.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    Member,
    Admin,
    Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineRole {
    Viewer,
    Editor,
    Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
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
    /// Merge a subagent's branch into its parent's (docs/plans/agent-workflow.md).
    LandWorktree,
    CreateRoutine,
    UpdateRoutine,
    RemoveRoutine,
    RunRoutine,
    CreateTeammate,
    UpdateTeammate,
    RemoveTeammate,
    AskTeammate,
    /// Host capacity, cordoning and team quotas: instance-level.
    ManageCapacity,
    /// Decide which names a host's guests may reach (operator-only, E-11).
    ManageEgress,
    /// Restore a thread's memory log from its journal: the local admin only.
    RepairMemory,
    /// Give a team an image a host materialized (a template), or record
    /// another host holding it: instance-level, since it assigns what is on
    /// a host to a team.
    ManageTemplates,
    /// Add or remove the team's curated notes (docs/plans/notes.md), which
    /// every new thread of the team starts with.
    ManageNotes,
    /// Register a repository or associate a thread with one, for the
    /// improvement loop's attribution (docs/plans/self-improvement.md).
    ManageImprovement,
    /// Write a draft of a team skill (docs/plans/skills.md): any member may.
    DraftSkill,
    /// Publish or retire a team skill version, which every new thread of the
    /// team is offered once published.
    ManageSkills,
    /// Add or remove the team's approval rules (docs/plans/approval-rules.md),
    /// which every tool call of the team's threads is decided with.
    ManageApprovalRules,
    /// Swap a machine's disk for a clone of a session checkpoint, keeping the
    /// replaced disk as a checkpoint too; and list its checkpoints and what a
    /// restore would not undo (docs/plans/undoable-restore.md).
    RestoreMachine,
}

impl Action {
    pub const ALL: [Action; 49] = [
        Action::CreateTeam,
        Action::EnrollHost,
        Action::ViewTeam,
        Action::ManageMembers,
        Action::ViewAudit,
        Action::CreateMachine,
        Action::ViewMachine,
        Action::Ssh,
        Action::Start,
        Action::Stop,
        Action::Resize,
        Action::Clone,
        Action::Share,
        Action::Configure,
        Action::Delete,
        Action::ViewThread,
        Action::CreateThread,
        Action::MessageThread,
        Action::CancelThread,
        Action::ApproveTool,
        Action::DenyTool,
        Action::SetThreadMode,
        Action::ViewPapercuts,
        Action::ResolvePapercut,
        Action::ReleaseTask,
        Action::AddTask,
        Action::CloseTask,
        Action::StartTask,
        Action::RefreshChanges,
        Action::RemoveWorktree,
        Action::LandWorktree,
        Action::CreateRoutine,
        Action::UpdateRoutine,
        Action::RemoveRoutine,
        Action::RunRoutine,
        Action::CreateTeammate,
        Action::UpdateTeammate,
        Action::RemoveTeammate,
        Action::AskTeammate,
        Action::ManageCapacity,
        Action::ManageEgress,
        Action::RepairMemory,
        Action::ManageTemplates,
        Action::ManageNotes,
        Action::ManageImprovement,
        Action::DraftSkill,
        Action::ManageSkills,
        Action::ManageApprovalRules,
        Action::RestoreMachine,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Action::CreateTeam => "team.create",
            Action::EnrollHost => "host.enroll",
            Action::ViewTeam => "team.view",
            Action::ManageMembers => "team.members",
            Action::ViewAudit => "audit.view",
            Action::CreateMachine => "machine.create",
            Action::ViewMachine => "machine.view",
            Action::Ssh => "machine.ssh",
            Action::Start => "machine.start",
            Action::Stop => "machine.stop",
            Action::Resize => "machine.resize",
            Action::Clone => "machine.clone",
            Action::Share => "machine.share",
            Action::Configure => "machine.configure",
            Action::Delete => "machine.delete",
            Action::ViewThread => "thread.view",
            Action::CreateThread => "thread.create",
            Action::MessageThread => "thread.message",
            Action::CancelThread => "thread.cancel",
            Action::ApproveTool => "tool.approve",
            Action::DenyTool => "tool.deny",
            Action::SetThreadMode => "thread.mode",
            Action::ViewPapercuts => "papercut.view",
            Action::ResolvePapercut => "papercut.resolve",
            Action::ReleaseTask => "task.release",
            Action::AddTask => "task.add",
            Action::CloseTask => "task.close",
            Action::StartTask => "task.start",
            Action::RefreshChanges => "thread.changes",
            Action::RemoveWorktree => "worktree.remove",
            Action::LandWorktree => "worktree.land",
            Action::CreateRoutine => "routine.create",
            Action::UpdateRoutine => "routine.update",
            Action::RemoveRoutine => "routine.remove",
            Action::RunRoutine => "routine.run",
            Action::CreateTeammate => "teammate.create",
            Action::UpdateTeammate => "teammate.update",
            Action::RemoveTeammate => "teammate.remove",
            Action::AskTeammate => "teammate.ask",
            Action::ManageCapacity => "instance.capacity",
            Action::ManageEgress => "instance.egress",
            Action::RepairMemory => "thread.memory_repair",
            Action::ManageTemplates => "image.template",
            Action::ManageNotes => "team.notes",
            Action::ManageImprovement => "improvement.manage",
            Action::DraftSkill => "skill.draft",
            Action::ManageSkills => "skill.manage",
            Action::ManageApprovalRules => "team.rules",
            Action::RestoreMachine => "machine.restore",
        }
    }
}

/// Everything the decision depends on, looked up by the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Subject {
    /// The `hearth-control` CLI run by root on the host.
    pub local_admin: bool,
    /// Named as an instance admin in the control plane's config.
    pub instance_admin: bool,
    /// Role in the team the action concerns, if a member.
    pub team_role: Option<TeamRole>,
    /// Grant on the machine the action concerns, if any.
    pub machine_role: Option<MachineRole>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}

pub fn authorize(subject: &Subject, action: Action) -> Decision {
    let allowed = match action {
        Action::CreateTeam
        | Action::EnrollHost
        | Action::ManageCapacity
        | Action::ManageEgress
        | Action::ManageTemplates => subject.local_admin || subject.instance_admin,
        // A repair the operator runs on the host, against the journal.
        Action::RepairMemory => subject.local_admin,
        // The local admin may add the first members to a team it created.
        Action::ManageMembers => subject.local_admin || team_admin(subject),
        Action::ViewTeam => subject.team_role.is_some(),
        Action::ViewAudit
        | Action::ResolvePapercut
        | Action::ManageNotes
        | Action::ManageImprovement
        | Action::ManageSkills
        | Action::ManageApprovalRules => team_admin(subject),
        Action::DraftSkill => subject.team_role.is_some(),
        Action::ViewPapercuts => subject.team_role.is_some(),
        Action::CreateMachine => subject.team_role.is_some(),
        // Admins see a machine's record so they can grant on it; its threads
        // need a grant.
        Action::ViewMachine => {
            team_admin(subject) || machine_at_least(subject, MachineRole::Viewer)
        }
        Action::ViewThread => machine_at_least(subject, MachineRole::Viewer),
        Action::Share => team_admin(subject) || machine_at_least(subject, MachineRole::Owner),
        // A thread acts on its machine as the person who started it, so
        // starting and steering one needs what connecting does.
        Action::Ssh
        | Action::Start
        | Action::Stop
        | Action::CreateThread
        | Action::MessageThread
        | Action::CancelThread
        | Action::ApproveTool
        | Action::DenyTool
        | Action::SetThreadMode
        | Action::ReleaseTask
        | Action::AddTask
        | Action::CloseTask
        | Action::StartTask
        | Action::RefreshChanges
        | Action::RemoveWorktree
        | Action::LandWorktree
        | Action::CreateRoutine
        | Action::UpdateRoutine
        | Action::RemoveRoutine
        | Action::RunRoutine
        | Action::CreateTeammate
        | Action::UpdateTeammate
        | Action::RemoveTeammate
        | Action::AskTeammate => machine_at_least(subject, MachineRole::Editor),
        Action::Resize
        | Action::Clone
        | Action::Configure
        | Action::Delete
        | Action::RestoreMachine => machine_at_least(subject, MachineRole::Owner),
    };
    if allowed {
        Decision::Allow
    } else {
        Decision::Deny
    }
}

fn team_admin(subject: &Subject) -> bool {
    subject.team_role >= Some(TeamRole::Admin)
}

/// The caller's own grant on the machine, while they are still in its team.
fn machine_at_least(subject: &Subject, needed: MachineRole) -> bool {
    subject.team_role.is_some() && subject.machine_role >= Some(needed)
}
