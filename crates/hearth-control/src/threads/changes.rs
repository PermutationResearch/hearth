//! What a thread changed in its repository (T-D14), and the worktrees
//! subagents work in (T-D7). A snapshot is a fixed, read-only git script run
//! in a config-free metadata view of the thread's repository and stored as
//! `changes.snapshot`: at the end of every run that used the machine (as the
//! thread's starter), or when an editor asks for one (as that editor).
//! Viewers read snapshots from the journal, so looking never opens SSH on
//! their behalf or wakes a stopped machine.
//! Submodule commit pointers are included; nested worktrees are not inspected.

use super::*;
use crate::sshexec::quote;

const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(60);
const REMOVE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a removal's reservation lives if its control plane stops mid-way.
const RESERVATION: Duration = Duration::from_secs(REMOVE_TIMEOUT.as_secs() + 60);
/// Bytes of diff kept in a snapshot.
pub(crate) const DIFF_BYTES: usize = 200_000;
const STATUS_LINES: usize = 500;
const COMMITS: usize = 50;
/// Tools whose calls mean a run used the machine.
const MACHINE_TOOLS: [&str; 7] = [
    "bash",
    "read_file",
    "write_file",
    "edit_file",
    "lsp_find",
    "lsp_rename",
    "debug",
];

/// Prints the snapshot as sections, each after a line `\x1e<name>`; the diff
/// comes last. `WD` and `BASE` (empty when none) are set before it.
const SNAPSHOT: &str = r#"
export GIT_OPTIONAL_LOCKS=0 GIT_PAGER=cat GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
cd -- "$WD" 2>/dev/null || { printf '\036error\nno directory %s\n' "$WD"; exit 0; }
top=$(git rev-parse --show-toplevel 2>/dev/null) || { printf '\036norepo\n'; exit 0; }
# A read-only snapshot must not start fsmonitor, clean filters, textconv,
# signing programs or nested worktree scans from repository configuration.
# Read through a private metadata view with no inherited repository config.
failed() { printf 'could not safely read repository metadata\n' >&2; exit 1; }
dir=$(git rev-parse --absolute-git-dir) || failed
common=$(git rev-parse --path-format=absolute --git-common-dir) || failed
index=$(git rev-parse --path-format=absolute --git-path index) || failed
format=$(git rev-parse --show-object-format) || failed
case "$format" in sha1|sha256) ;; *) failed ;; esac
[ -n "$BASE" ] || BASE=$(git rev-parse --verify -q '@{upstream}' 2>/dev/null || true)
view=$(mktemp -d) || failed
trap 'rm -rf -- "$view"' EXIT
git --git-dir="$view" init --bare --template= --object-format="$format" >/dev/null 2>&1 || failed
rm -rf -- "$view/objects" "$view/refs" || failed
ln -s -- "$common/objects" "$view/objects" || failed
ln -s -- "$common/refs" "$view/refs" || failed
cp -- "$dir/HEAD" "$view/HEAD" || failed
for file in packed-refs shallow; do
  if [ -f "$common/$file" ]; then cp -- "$common/$file" "$view/$file" || failed; fi
done
if [ -f "$index" ]; then cp -- "$index" "$view/index" || failed; fi
for file in "$dir"/sharedindex.*; do
  if [ -f "$file" ]; then cp -- "$file" "$view/" || failed; fi
done
export GIT_DIR="$view" GIT_WORK_TREE="$top"
git() { command git --no-replace-objects -c core.bare=false -c core.fsmonitor=false -c core.hooksPath=/dev/null -c core.attributesFile=/dev/null "$@"; }
printf '\036top\n%s\n' "$top"
printf '\036branch\n%s\n' "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)"
printf '\036head\n%s\n' "$(git rev-parse HEAD 2>/dev/null)"
printf '\036base\n%s\n' "$BASE"
printf '\036commits\n'
[ -n "$BASE" ] && git log --no-color --no-show-signature --format='%H %s' -n COMMITS "$BASE..HEAD" 2>/dev/null
printf '\036status\n'
git status --porcelain=v1 --ignore-submodules=dirty 2>/dev/null | head -n STATUS_LINES
case "${PIPESTATUS[0]}" in 0|141) ;; *) failed ;; esac
printf '\036diff\n'
if [ -n "$BASE" ]; then git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=dirty "$BASE" 2>/dev/null
else git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=dirty HEAD 2>/dev/null; fi | head -c DIFF_PLUS_ONE
case "${PIPESTATUS[0]}" in 0|141) ;; *) failed ;; esac
"#;

/// Removes a worktree with git, so the repository forgets it too. `REPO`,
/// `DIR` and `FORCE` (empty or `--force`) are set before it.
const REMOVE: &str = r#"
cd /
if [ ! -e "$DIR" ]; then git -C "$REPO" worktree prune 2>&1; echo hearth-worktree-gone; exit 0; fi
git -C "$REPO" worktree remove $FORCE -- "$DIR" 2>&1 || exit 3
echo hearth-worktree-removed
"#;

impl Threads {
    /// After a run that used the machine, record what it changed. Errors are
    /// reported, not raised: the run's own ending matters more.
    pub(super) async fn snapshot_after_run(
        &self,
        thread: &Thread,
        started_seq: i64,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) {
        match self.fleet_command(thread.id).await {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(err) => {
                eprintln!(
                    "hearth-control: thread {}: fleet changes snapshot refused: {err}",
                    thread.id
                );
                return;
            }
        }
        let used: Result<bool> = async {
            let client = self.inner.pool.get().await?;
            Ok(client
                .query_one(
                    "SELECT count(*) > 0 FROM thread_tool_calls
                      WHERE thread_id = $1 AND run_seq = $2 AND tool = ANY($3)
                        AND state IN ('done', 'failed', 'uncertain', 'cancelled')",
                    &[&thread.id, &started_seq, &MACHINE_TOOLS.as_slice()],
                )
                .await?
                .get(0))
        }
        .await;
        match used {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                eprintln!("hearth-control: thread {}: changes: {err}", thread.id);
                return;
            }
        }
        if let Err(err) = self
            .snapshot(thread, &thread.starter(), &Principal::System, cancelled)
            .await
        {
            eprintln!("hearth-control: thread {}: changes: {err}", thread.id);
        }
    }

    /// The same, for the run still open on the thread (it is about to end).
    pub(super) async fn snapshot_open_run(&self, id: Uuid) {
        let Ok(thread) = self.thread(id).await else {
            return;
        };
        if let Ok(Some(OpenRun {
            started_seq: Some(seq),
            ..
        })) = self.open_run(id).await
        {
            let (_tx, quiet) = watch::channel(None);
            self.snapshot_after_run(&thread, seq, &quiet).await;
        }
    }

    /// An editor asks for the thread's changes now. Runs with their access;
    /// the snapshot goes into the journal like any other.
    pub async fn refresh_changes<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<StoredEvent> {
        let thread = self
            .authorized(control, who, id, Action::RefreshChanges)
            .await?;
        let (_tx, quiet) = watch::channel(None);
        let event = self.snapshot(&thread, who, who, &quiet).await?;
        control
            .record_ok(
                who,
                Action::RefreshChanges,
                Some(thread.team_id),
                Some(thread.machine_id),
                json!({"thread": id, "seq": event.seq}),
            )
            .await?;
        Ok(event)
    }

    /// Run the snapshot script on the machine as `who` and journal the
    /// result as `actor`.
    async fn snapshot(
        &self,
        thread: &Thread,
        who: &Principal,
        actor: &Principal,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<StoredEvent> {
        let base: Option<String> = {
            let client = self.inner.pool.get().await?;
            client
                .query_opt(
                    "SELECT base FROM machine_worktrees WHERE thread_id = $1",
                    &[&thread.id],
                )
                .await?
                .map(|r| r.get(0))
        };
        let script = format!(
            "WD={}\nBASE={}\n{}",
            quote(&thread.workdir),
            quote(base.as_deref().unwrap_or("")),
            SNAPSHOT
                .replace("COMMITS", &(COMMITS + 1).to_string())
                .replace("STATUS_LINES", &(STATUS_LINES + 1).to_string())
                .replace("DIFF_PLUS_ONE", &(DIFF_BYTES + 1).to_string())
        );
        let call = format!("changes-{}", Uuid::new_v4().simple());
        let mut session = match self.reach_as(thread, who, &call, cancelled).await? {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Err(Error::Host(outcome.text)),
            Reach::AccessLost(why) => return Err(Error::Denied(why)),
        };
        let ran = session
            .key
            .run(
                &session.target,
                &script,
                None,
                SNAPSHOT_TIMEOUT,
                &mut session.flag,
            )
            .await;
        session.close().await;
        let output = ran?;
        if output.status != Some(0) || output.timed_out || output.cancelled || output.dropped != 0 {
            return Err(Error::Host(format!(
                "could not read the changes: {}",
                tools::cut(String::from_utf8_lossy(&output.stderr).trim(), 500)
            )));
        }
        let payload = parse_snapshot(&output.stdout);
        self.append(thread.id, actor, "changes.snapshot", payload)
            .await
    }

    /// The machine's worktrees still in place, each with what its thread's
    /// latest snapshot says about it.
    pub async fn worktrees<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> Result<Vec<Value>> {
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::ViewThread)
            .await?;
        let client = self.inner.pool.get().await?;
        Ok(client
            .query(
                "SELECT w.id, w.thread_id, t.title, t.state, w.repo, w.path, w.branch, w.base,
                        extract(epoch FROM w.created_at)::bigint, s.payload,
                        extract(epoch FROM s.at)::bigint, w.target_ref,
                        CASE WHEN g.id IS NOT NULL THEN g.verify ELSE p.verify END,
                        l.state, l.landed_commit, l.reason
                   FROM machine_worktrees w
                   JOIN threads t ON t.id = w.thread_id
                   LEFT JOIN threads p ON p.id = t.parent_thread_id
                   LEFT JOIN threads g ON g.id = p.parent_thread_id
                   LEFT JOIN LATERAL (
                        SELECT state, landed_commit, reason FROM worktree_landings wl
                         WHERE wl.worktree_id = w.id
                         ORDER BY wl.created_at DESC LIMIT 1) l ON true
                   LEFT JOIN LATERAL (
                        SELECT payload, at FROM thread_events e
                         WHERE e.thread_id = w.thread_id AND e.kind = 'changes.snapshot'
                         ORDER BY e.seq DESC LIMIT 1) s ON true
                  WHERE w.machine_id = $1 AND w.removed_at IS NULL
                  ORDER BY w.id",
                &[&machine.id],
            )
            .await?
            .iter()
            .map(|r| {
                let snapshot: Option<Value> = r.get(9);
                json!({
                    "id": r.get::<_, i64>(0),
                    "thread": r.get::<_, Uuid>(1),
                    "thread_title": r.get::<_, String>(2),
                    "thread_state": r.get::<_, String>(3),
                    "repo": r.get::<_, String>(4),
                    "path": r.get::<_, String>(5),
                    "branch": r.get::<_, String>(6),
                    "base": r.get::<_, String>(7),
                    "created_at_unix": r.get::<_, i64>(8),
                    // From the latest snapshot: files with changes not yet
                    // committed, and commits on the branch since its base.
                    "uncommitted": snapshot.as_ref().map(|s| s["status"].as_array().map_or(0, Vec::len)),
                    "commits": snapshot.as_ref().map(|s| s["commits"].as_array().map_or(0, Vec::len)),
                    "status_truncated": snapshot.as_ref().map(|s| s["status_truncated"].as_bool().unwrap_or_else(|| s["status"].as_array().is_some_and(|v| v.len() >= STATUS_LINES))),
                    "commits_truncated": snapshot.as_ref().map(|s| s["commits_truncated"].as_bool().unwrap_or_else(|| s["commits"].as_array().is_some_and(|v| v.len() >= COMMITS))),
                    "checked_at_unix": r.get::<_, Option<i64>>(10),
                    "target_ref": r.get::<_, Option<String>>(11),
                    // The root thread's own check, offered for the person to confirm.
                    "root_check": r.get::<_, Option<String>>(12),
                    "landing": r.get::<_, Option<String>>(13).map(|state| json!({
                        "state": state,
                        "commit": r.get::<_, Option<String>>(14),
                        "reason": r.get::<_, Option<String>>(15),
                    })),
                })
            })
            .collect())
    }

    /// Remove a worktree with git (the branch and its commits stay). One
    /// with uncommitted changes is refused unless `force`: the person
    /// confirms discarding them. Not while its thread is working.
    pub async fn remove_worktree<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: i64,
        force: bool,
    ) -> Result<()> {
        let (machine, _, target) = control
            .machine_for(who, team, machine, Action::RemoveWorktree)
            .await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people remove worktrees".into()))?;
        let row = {
            let client = self.inner.pool.get().await?;
            client
                .query_opt(
                    "SELECT thread_id, repo, path, branch FROM machine_worktrees
                      WHERE id = $1 AND machine_id = $2 AND removed_at IS NULL",
                    &[&id, &machine.id],
                )
                .await?
                .ok_or_else(|| Error::NotFound(format!("no worktree {id} on this machine")))?
        };
        let (thread_id, repo, path, branch): (Uuid, String, String, String) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        let thread = self.thread(thread_id).await?;
        // A05: the idle check and the reservation are one transaction under
        // the lock every run start takes; `claim` refuses while it lives.
        {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread_id).await?;
            let state: String = tx
                .query_one("SELECT state FROM threads WHERE id = $1", &[&thread_id])
                .await?
                .get(0);
            if matches!(
                state.as_str(),
                "running" | "waiting_approval" | "waiting_budget"
            ) {
                return Err(Error::Conflict(format!(
                    "its thread is still working; stop it before removing {branch}"
                )));
            }
            let landing: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM worktree_landings
                                     WHERE worktree_id = $1
                                       AND (state = 'publishing'
                                            OR (state = 'reserved'
                                                AND reserved_until > clock_timestamp())))",
                    &[&id],
                )
                .await?
                .get(0);
            if landing {
                return Err(Error::Conflict(format!(
                    "{branch} is being landed; try again when that finishes"
                )));
            }
            let reserved = tx
                .execute(
                    "INSERT INTO worktree_removals (thread_id, worktree_id, reserved_by, reserved_until)
                     VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4))
                     ON CONFLICT (thread_id) DO UPDATE
                        SET worktree_id = EXCLUDED.worktree_id, reserved_by = EXCLUDED.reserved_by,
                            reserved_until = EXCLUDED.reserved_until
                      WHERE worktree_removals.reserved_until <= clock_timestamp()",
                    &[&thread_id, &id, &user, &RESERVATION.as_secs_f64()],
                )
                .await?;
            if reserved != 1 {
                return Err(Error::Conflict(format!(
                    "{branch} is already being removed"
                )));
            }
            tx.commit().await?;
        }
        let removed = self
            .remove_reserved(
                control, who, &machine, target, &thread, id, user, force, &repo, &path, &branch,
            )
            .await;
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "DELETE FROM worktree_removals WHERE thread_id = $1 AND worktree_id = $2",
                &[&thread_id, &id],
            )
            .await?;
        removed
    }

    /// The part of [`remove_worktree`] that runs while the thread is reserved.
    #[allow(clippy::too_many_arguments)]
    async fn remove_reserved<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        machine: &crate::registry::Machine,
        target: crate::service::Target,
        thread: &Thread,
        id: i64,
        user: Uuid,
        force: bool,
        repo: &str,
        path: &str,
        branch: &str,
    ) -> Result<()> {
        let script = format!(
            "REPO={}\nDIR={}\nFORCE={}\n{REMOVE}",
            quote(repo),
            quote(path),
            if force { "--force" } else { "''" }
        );
        let (_tx, quiet) = watch::channel(None);
        let call = format!("remove-worktree-{id}");
        let mut session = match self.reach_as(thread, who, &call, &quiet).await? {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Err(Error::Host(outcome.text)),
            Reach::AccessLost(why) => return Err(Error::Denied(why)),
        };
        let ran = session
            .key
            .run(
                &session.target,
                &script,
                None,
                REMOVE_TIMEOUT,
                &mut session.flag,
            )
            .await;
        session.close().await;
        let output = ran?;
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.ssh_failed() {
            return Err(Error::Host(format!(
                "could not reach the machine: {}",
                tools::cut(String::from_utf8_lossy(&output.stderr).trim(), 500)
            )));
        }
        if output.status != Some(0) {
            if said.contains("modified or untracked files") || said.contains("is dirty") {
                return Err(Error::Conflict(format!(
                    "{branch} has uncommitted changes; confirm to discard them"
                )));
            }
            return Err(Error::Host(format!(
                "git could not remove {path}: {}",
                tools::cut(said.trim(), 500)
            )));
        }
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "UPDATE machine_worktrees SET removed_at = clock_timestamp(), removed_by = $2, forced = $3
                  WHERE id = $1",
                &[&id, &user, &force],
            )
            .await?;
        control
            .record_ok(
                who,
                Action::RemoveWorktree,
                target.team,
                Some(machine.id),
                json!({"worktree": id, "branch": branch, "path": path, "forced": force,
                       "already_gone": said.contains("hearth-worktree-gone")}),
            )
            .await
    }
}

/// The snapshot script's output as the journal stores it.
pub(super) fn parse_snapshot(stdout: &[u8]) -> Value {
    let text = String::from_utf8_lossy(stdout);
    let mut sections: HashMap<&str, String> = HashMap::new();
    let mut current: Option<&str> = None;
    let mut diff_from = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix('\u{1e}') {
            let name = name.trim_end();
            if name == "diff" {
                diff_from = Some(offset + line.len());
                break;
            }
            current = Some(match name {
                "top" => "top",
                "branch" => "branch",
                "head" => "head",
                "base" => "base",
                "commits" => "commits",
                "status" => "status",
                "norepo" => "norepo",
                "error" => "error",
                _ => "other",
            });
            sections.entry(current.unwrap()).or_default();
        } else if let Some(name) = current {
            sections.entry(name).or_default().push_str(line);
        }
        offset += line.len();
    }
    if let Some(error) = sections.get("error") {
        return json!({"repo": false, "error": error.trim()});
    }
    if sections.contains_key("norepo") {
        return json!({"repo": false});
    }
    let one = |name: &str| {
        sections
            .get(name)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let lines = |name: &str| -> Vec<String> {
        sections
            .get(name)
            .map(|s| {
                s.lines()
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let statuses = lines("status");
    let commits = lines("commits");
    let diff = diff_from.map_or("", |from| &text[from..]);
    let truncated = diff.len() > DIFF_BYTES;
    let mut cut = diff.len().min(DIFF_BYTES);
    while !diff.is_char_boundary(cut) {
        cut -= 1;
    }
    json!({
        "repo": true,
        "submodule_worktrees": "not_inspected",
        "top": one("top"),
        "branch": one("branch"),
        "head": one("head"),
        "base": one("base"),
        "commits": commits
            .iter()
            .take(COMMITS)
            .map(|l| {
                let (sha, subject) = l.split_once(' ').unwrap_or((l, ""));
                json!({"sha": sha, "subject": subject})
            })
            .collect::<Vec<_>>(),
        "commits_truncated": commits.len() > COMMITS,
        "status": statuses.iter().take(STATUS_LINES).collect::<Vec<_>>(),
        "status_truncated": statuses.len() > STATUS_LINES,
        "diff": &diff[..cut],
        "truncated": truncated,
    })
}
