//! `machine_status` for a thread (docs/plans/machine-aware-tools.md, slice 1):
//! the guest command over the thread's machine session, joined with what
//! Hearth's records hold about the machine, its team and its host. Also the
//! nudge (choice 3): a `bash` result that shows the guest out of space gets
//! the status appended, and a friction record.
use super::*;
use crate::tools::machine_status::{self, Facts, PoolLevel};

impl Threads {
    /// A `machine_status` call, over a reached machine.
    pub(super) async fn machine_status(
        &self,
        thread: &Thread,
        arguments: &Value,
        key: &dyn tools::MachineCommand,
        target: &SshTarget,
        flag: &mut watch::Receiver<bool>,
    ) -> Outcome {
        if let Err(why) = machine_status::check_arguments(arguments) {
            return Outcome::error(why);
        }
        match self.status_text(thread, key, target, flag).await {
            Ok(text) => Outcome::ok(text),
            Err(why) => Outcome::error(why),
        }
    }

    /// Append the status to a `bash` result whose output shows the guest out
    /// of space, over a quota, or failing underneath it, and record why. It
    /// runs only then: never `df` on every call.
    pub(super) async fn nudge_on_disk_trouble(
        &self,
        thread: &Thread,
        tool: &str,
        outcome: &mut Outcome,
        key: &dyn tools::MachineCommand,
        target: &SshTarget,
        flag: &mut watch::Receiver<bool>,
    ) {
        if tool != "bash" || outcome.cancelled {
            return;
        }
        let Some(phrase) = machine_status::disk_trouble(&outcome.text) else {
            return;
        };
        let status = match self.status_text(thread, key, target, flag).await {
            Ok(text) => text,
            Err(why) => format!("the status could not be read: {why}"),
        };
        let note = format!("\n[machine_status, because the output says \"{phrase}\"]\n{status}");
        let room = tools::RESULT_CHARS.saturating_sub(note.chars().count());
        outcome.text = hearth_optchat::cap_text(&outcome.text, room);
        outcome.text.push_str(&note);
        outcome.friction.push(Friction {
            kind: "disk_trouble",
            category: "environment",
            summary: format!("a command reported \"{phrase}\""),
            detail: tools::cut(&status, 500),
        });
    }

    async fn status_text(
        &self,
        thread: &Thread,
        key: &dyn tools::MachineCommand,
        target: &SshTarget,
        flag: &mut watch::Receiver<bool>,
    ) -> std::result::Result<String, String> {
        let thresholds = self.inner.tool_setup.machine_status;
        let guest = machine_status::probe(key, target, &thread.workdir, flag).await;
        if matches!(&guest, Err(why) if why == "cancelled") {
            return Err("cancelled".into());
        }
        let facts = self
            .machine_facts(thread, &thresholds)
            .await
            .map_err(|e| format!("Hearth's records of this machine could not be read: {e}"))?;
        Ok(machine_status::render(&guest, &facts, &thresholds))
    }

    /// The machine's size and latest usage sample, its team's quota and
    /// holdings, and its host's pool level.
    async fn machine_facts(
        &self,
        thread: &Thread,
        thresholds: &machine_status::Thresholds,
    ) -> Result<Facts> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT m.vcpus, m.mem_mib, m.disk_gib, u.disk_used_bytes,
                        extract(epoch FROM clock_timestamp() - u.sampled_at)::bigint,
                        h.pool_available_bytes, h.disk_gib_total::bigint,
                        extract(epoch FROM clock_timestamp() - h.pool_sampled_at)::bigint
                   FROM machines m
                   JOIN hosts h ON h.id = m.host_id
                   LEFT JOIN machine_usage u ON u.machine_id = m.id
                  WHERE m.id = $1",
                &[&thread.machine_id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("the thread's machine no longer exists".into()))?;
        let (quota, held) = crate::placement::team_holdings(
            &*client,
            self.inner.assumed_disk_gib,
            thread.team_id,
            None,
        )
        .await?;
        Ok(Facts {
            vcpus: row.get(0),
            mem_mib: row.get(1),
            disk_gib: row.get(2),
            volume_used_bytes: row.get(3),
            sample_age_secs: row.get(4),
            quota,
            held,
            pool: PoolLevel::of(row.get(5), row.get(6), row.get(7), thresholds),
        })
    }
}
