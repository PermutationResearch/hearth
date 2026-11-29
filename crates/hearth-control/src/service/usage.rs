//! Live machine usage (docs/plans/live-machine-usage.md): a sampler that asks
//! each host what its machines use now (`{"op":"usage"}`), the team view the
//! console shows, and the instance admins' view of each host.
//!
//! A host reports counters (CPU time, resident memory, written space); the
//! sampler keeps the previous reading and turns two into a rate. Instances
//! share the work: one claims a host's sample per interval. Nothing here is
//! billed or audited: billing reads `usage_samples`.

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Control, Target};
use crate::Result;
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry;
use crate::tools::machine_status::POOL_STALE_SECS;

/// How many CPU readings a machine keeps for its sparkline.
pub const RECENT: usize = 40;

/// A sample older than this many intervals shows as no recent sample.
const STALE_INTERVALS: u32 = 3;

/// A host whose machines are all stopped is sampled this rarely: only its
/// written space can change, and only slowly.
const IDLE_HOST_SECS: f64 = 600.0;

/// One VMM reading: its CPU time, when its process started, and the host's
/// clock.
#[derive(Clone, Copy, Debug)]
pub struct Reading<'a> {
    pub cpu_ns: i64,
    pub started: &'a str,
    pub host_ms: i64,
}

/// CPU between two readings, per mille of `vcpus`. `None` when there is no
/// earlier reading, the process restarted, the host's clock did not move
/// forward, or the counter fell.
pub fn cpu_permille(before: Option<Reading>, after: Reading, vcpus: i32) -> Option<i32> {
    let before = before?;
    if before.started != after.started || vcpus <= 0 {
        return None;
    }
    let elapsed_ms = after.host_ms - before.host_ms;
    let used_ns = after.cpu_ns - before.cpu_ns;
    if elapsed_ms <= 0 || used_ns < 0 {
        return None;
    }
    // ns / (ms × 10⁶ × vcpus) × 1000 = ns / (ms × 1000 × vcpus)
    let permille = used_ns as i128 / (elapsed_ms as i128 * 1000 * vcpus as i128);
    i32::try_from(permille).ok()
}

/// `history` with `reading` appended, keeping the newest [`RECENT`].
pub fn with_reading(history: &[i32], reading: i32) -> Vec<i32> {
    let mut out = history.to_vec();
    out.push(reading);
    let drop = out.len().saturating_sub(RECENT);
    out.drain(..drop);
    out
}

/// Whether a host runs this control plane's build: `same`, `different`, or
/// `unknown` when either build is unknown or has only a dirty-tree label.
/// A commit plus `-dirty` does not identify the uncommitted contents.
pub fn skew(control_plane: &str, host: Option<&str>) -> &'static str {
    match host {
        Some(host)
            if host != "unknown"
                && control_plane != "unknown"
                && !host.ends_with("-dirty")
                && !control_plane.ends_with("-dirty") =>
        {
            if host == control_plane {
                "same"
            } else {
                "different"
            }
        }
        _ => "unknown",
    }
}

/// What the sampler did.
#[derive(Debug, Default)]
pub struct Sampled {
    pub hosts: usize,
    /// Hosts that could not be read, and why.
    pub failed: Vec<(String, String)>,
}

/// One machine as the console shows it. Figures are absent when there is no
/// recent sample, never stale.
#[derive(Debug, Serialize, PartialEq)]
pub struct MachineUsage {
    pub machine: Uuid,
    pub name: String,
    pub sampled_at_unix: Option<i64>,
    /// The latest sample is older than three intervals, or there is none.
    pub stale: bool,
    pub running: bool,
    /// CPU over the last interval, as a percentage of the machine's vCPUs.
    pub cpu_percent: Option<f64>,
    pub cpu_recent: Vec<f64>,
    pub memory_bytes: Option<i64>,
    pub memory_allocated_bytes: i64,
    pub disk_bytes: Option<i64>,
    pub disk_provisioned_bytes: Option<i64>,
    /// `same`, `different` or `unknown`: the machine's host's build against
    /// this control plane's ([`crate::BUILD`]).
    pub host_build: &'static str,
}

/// One host as instance admins see it on the console's Hosts page: what it
/// was given and what its machines hold, what they use now, its pool's free
/// space as its last report gave it, and its build. Figures from machine
/// samples are absent when none is recent, as in [`MachineUsage`].
#[derive(Debug, Serialize, PartialEq)]
pub struct HostOverview {
    pub name: String,
    pub schedulable: bool,
    /// Its capacity: reported by the host, or set by hand (`capacity_source`).
    pub vcpus: Option<i32>,
    pub mem_mib: Option<i32>,
    pub disk_gib: Option<i32>,
    pub capacity_source: Option<String>,
    pub machines: i64,
    pub running: i64,
    /// What its machines were given; a machine without a disk size counts
    /// the assumed one, as placement does.
    pub vcpus_allocated: i64,
    pub mem_mib_allocated: i64,
    pub disk_gib_allocated: i64,
    /// Its running machines' CPU together, as a percentage of its vCPUs;
    /// absent while one of them has no recent rate or the vCPUs are unknown.
    pub cpu_percent: Option<f64>,
    /// The same at each of its last reports, oldest first.
    pub cpu_recent: Vec<f64>,
    /// Memory its running machines hold; absent while one has no recent sample.
    pub memory_bytes: Option<i64>,
    pub pool_available_bytes: Option<i64>,
    pub pool_sampled_at_unix: Option<i64>,
    /// The pool figure is older than `machine_status` trusts, or there is none.
    pub pool_stale: bool,
    /// Its running machines' newest sample.
    pub sampled_at_unix: Option<i64>,
    pub build: Option<String>,
    /// `same`, `different` or `unknown`, as [`skew`] decides.
    pub host_build: &'static str,
}

impl<R: HostRpc> Control<R> {
    /// Sample each host due for it: one with a running machine whose last
    /// sample is older than the interval, or any host with machines not
    /// sampled for ten minutes. Each is claimed first, so another instance
    /// running the sampler at the same time samples none of them.
    pub async fn sample_usage(&self) -> Result<Sampled> {
        use futures_util::{StreamExt, stream};

        let every = self.usage_every.as_secs_f64();
        let client = self.pool.get().await?;
        let claimed: Vec<Uuid> = client
            .query(
                "UPDATE hosts h SET usage_sampled_at = clock_timestamp()
                  WHERE EXISTS (SELECT 1 FROM machines m WHERE m.host_id = h.id)
                    AND (h.usage_sampled_at IS NULL
                         OR (h.usage_sampled_at < clock_timestamp() - make_interval(secs => $1)
                             AND EXISTS (SELECT 1 FROM machines m
                                          WHERE m.host_id = h.id AND m.state = 'running'))
                         OR h.usage_sampled_at < clock_timestamp() - make_interval(secs => $2))
                  RETURNING h.id",
                &[&(every * 0.8), &IDLE_HOST_SECS],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        drop(client);
        let mut sampled = Sampled::default();
        let mut reads = stream::iter(claimed.into_iter().map(|id| async move {
            let client = self.pool.get().await?;
            let Some(host) = registry::host_by_id(&*client, id).await? else {
                return Ok::<_, crate::Error>(None);
            };
            drop(client);
            let report = self.rpc.call(&host, &json!({"op": "usage"})).await;
            Ok(Some((id, host.name, report)))
        }))
        .buffered(4);
        while let Some(read) = reads.next().await {
            let Some((id, name, report)) = read? else {
                continue;
            };
            match report {
                Ok(report) => {
                    self.store_usage(id, &report).await?;
                    sampled.hosts += 1;
                }
                Err(e) => sampled.failed.push((name, e.to_string())),
            }
        }
        Ok(sampled)
    }

    /// Store one host's report: each of its machines' reading, with a rate
    /// against the previous one, the host's build, and what its machines used
    /// together.
    async fn store_usage(&self, host: Uuid, report: &Value) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let build = report["build"]
            .as_str()
            .filter(|b| !b.is_empty() && b.len() <= 100);
        // The pool's free space only when the report has it: a report without
        // it keeps the last figure and its time, so the level can tell how old
        // it is.
        let pool_available = report["pool_available_bytes"].as_i64().filter(|b| *b >= 0);
        let host_history: Vec<i32> = tx
            .query_one(
                "UPDATE hosts SET build = $2,
                        pool_available_bytes = coalesce($3, pool_available_bytes),
                        pool_sampled_at = CASE WHEN $3::bigint IS NULL THEN pool_sampled_at
                                               ELSE clock_timestamp() END
                  WHERE id = $1
              RETURNING cpu_recent",
                &[&host, &build, &pool_available],
            )
            .await?
            .get(0);
        // The machines' CPU together, in thousandths of a vCPU; `None` once a
        // running machine has no rate in this report, which adds no point.
        let mut together = Some(0_i32);
        let host_ms = report["sampled_at_ms"].as_i64().unwrap_or_default();
        if host_ms <= 0 {
            return Err(crate::Error::Host("a usage report without its time".into()));
        }
        for m in report["machines"].as_array().into_iter().flatten() {
            let Some(name) = m["name"].as_str() else {
                continue;
            };
            let Some(row) = tx
                .query_opt(
                    "SELECT m.id, m.vcpus, u.cpu_ns, u.process_started, u.host_ms, u.cpu_recent
                       FROM machines m LEFT JOIN machine_usage u ON u.machine_id = m.id
                      WHERE m.host_id = $1 AND m.host_machine_name = $2",
                    &[&host, &name],
                )
                .await?
            else {
                continue;
            };
            let machine: Uuid = row.get(0);
            let vcpus: i32 = row.get(1);
            let before = match (row.get::<_, Option<i64>>(2), row.get::<_, Option<&str>>(3)) {
                (Some(cpu_ns), Some(started)) => Some(Reading {
                    cpu_ns,
                    started,
                    host_ms: row.get(4),
                }),
                _ => None,
            };
            let history: Vec<i32> = row.get::<_, Option<Vec<i32>>>(5).unwrap_or_default();
            let running = m["running"].as_bool().unwrap_or(false);
            let cpu_ns = m["cpu_ns"].as_i64();
            let started = m["started"].as_str();
            let permille = match (cpu_ns, started) {
                (Some(cpu_ns), Some(started)) if running => cpu_permille(
                    before,
                    Reading {
                        cpu_ns,
                        started,
                        host_ms,
                    },
                    vcpus,
                ),
                _ => None,
            };
            if running {
                together = match permille {
                    Some(p) => together.and_then(|t| t.checked_add(p.checked_mul(vcpus)?)),
                    None => None,
                };
            }
            let recent = match (running, permille) {
                (false, _) => Vec::new(),
                (true, Some(p)) => with_reading(&history, p),
                (true, None) => history,
            };
            tx.execute(
                "INSERT INTO machine_usage
                        (machine_id, sampled_at, host_ms, running, cpu_ns, process_started,
                         cpu_permille, cpu_recent, rss_bytes, disk_used_bytes)
                 VALUES ($1, clock_timestamp(), $2, $3, $4, $5, $6, $7, $8, $9)
                 ON CONFLICT (machine_id) DO UPDATE SET
                        sampled_at = EXCLUDED.sampled_at, host_ms = EXCLUDED.host_ms,
                        running = EXCLUDED.running, cpu_ns = EXCLUDED.cpu_ns,
                        process_started = EXCLUDED.process_started,
                        cpu_permille = EXCLUDED.cpu_permille, cpu_recent = EXCLUDED.cpu_recent,
                        rss_bytes = EXCLUDED.rss_bytes, disk_used_bytes = EXCLUDED.disk_used_bytes",
                &[
                    &machine,
                    &host_ms,
                    &running,
                    &cpu_ns,
                    &started,
                    &permille,
                    &recent,
                    &m["rss_bytes"].as_i64(),
                    &m["disk_used_bytes"].as_i64(),
                ],
            )
            .await?;
        }
        if let Some(together) = together {
            tx.execute(
                "UPDATE hosts SET cpu_recent = $2 WHERE id = $1",
                &[&host, &with_reading(&host_history, together)],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Every host, for instance admins (the Hosts page).
    pub async fn host_overview(&self, who: &Principal) -> Result<Vec<HostOverview>> {
        self.require(who, Action::ManageCapacity, Target::default())
            .await?;
        let stale_secs = self.usage_every.as_secs_f64() * f64::from(STALE_INTERVALS);
        let client = self.pool.get().await?;
        let hosts = client
            .query(
                "SELECT h.id, h.name, h.schedulable, h.vcpus_total, h.mem_mib_total,
                        h.disk_gib_total, h.capacity_source, h.cpu_recent,
                        h.pool_available_bytes, extract(epoch FROM h.pool_sampled_at)::bigint,
                        coalesce(h.pool_sampled_at < clock_timestamp() - make_interval(secs => $1), true),
                        h.build,
                        count(m.id), count(m.id) FILTER (WHERE m.state = 'running'),
                        coalesce(sum(m.vcpus), 0)::bigint, coalesce(sum(m.mem_mib), 0)::bigint,
                        coalesce(sum(coalesce(m.disk_gib, $2)), 0)::bigint
                   FROM hosts h LEFT JOIN machines m ON m.host_id = h.id
                  GROUP BY h.id
                  ORDER BY h.name",
                &[
                    &(POOL_STALE_SECS as f64),
                    &i32::try_from(self.placement.assumed_disk_gib).unwrap_or(i32::MAX),
                ],
            )
            .await?;
        // Each running machine's latest sample, fresh or not.
        let samples = client
            .query(
                "SELECT m.host_id, m.vcpus, u.cpu_permille, u.rss_bytes,
                        extract(epoch FROM u.sampled_at)::bigint,
                        coalesce(u.sampled_at < clock_timestamp() - make_interval(secs => $1), true)
                   FROM machines m LEFT JOIN machine_usage u ON u.machine_id = m.id
                  WHERE m.state = 'running'",
                &[&stale_secs],
            )
            .await?;
        Ok(hosts
            .iter()
            .map(|h| {
                let id: Uuid = h.get(0);
                let vcpus: Option<i32> = h.get(3);
                let mine: Vec<_> = samples
                    .iter()
                    .filter(|s| s.get::<_, Uuid>(0) == id)
                    .collect();
                let fresh = |s: &&tokio_postgres::Row| !s.get::<_, bool>(5);
                // Thousandths of a vCPU, as a share of the host's vCPUs.
                let percent = |milli: i64| {
                    vcpus
                        .filter(|v| *v > 0)
                        .map(|v| milli as f64 / f64::from(v) / 10.0)
                };
                let cpu_milli: Option<i64> = mine
                    .iter()
                    .map(|s| {
                        let permille: Option<i32> = if fresh(s) { s.get(2) } else { None };
                        permille.map(|p| i64::from(p) * i64::from(s.get::<_, i32>(1)))
                    })
                    .sum();
                let memory: Option<i64> = mine
                    .iter()
                    .map(|s| {
                        if fresh(s) {
                            s.get::<_, Option<i64>>(3)
                        } else {
                            None
                        }
                    })
                    .sum();
                HostOverview {
                    name: h.get(1),
                    schedulable: h.get(2),
                    vcpus,
                    mem_mib: h.get(4),
                    disk_gib: h.get(5),
                    capacity_source: h.get(6),
                    machines: h.get(12),
                    running: h.get(13),
                    vcpus_allocated: h.get(14),
                    mem_mib_allocated: h.get(15),
                    disk_gib_allocated: h.get(16),
                    cpu_percent: cpu_milli.and_then(percent),
                    cpu_recent: h
                        .get::<_, Vec<i32>>(7)
                        .into_iter()
                        .filter_map(|milli| percent(i64::from(milli)))
                        .collect(),
                    memory_bytes: memory,
                    pool_available_bytes: h.get(8),
                    pool_sampled_at_unix: h.get(9),
                    pool_stale: h.get(10),
                    sampled_at_unix: mine.iter().filter_map(|s| s.get::<_, Option<i64>>(4)).max(),
                    build: h.get(11),
                    host_build: skew(crate::BUILD, h.get(11)),
                }
            })
            .collect())
    }

    /// The team's machines the caller may see, with what each uses now.
    pub async fn team_usage(&self, who: &Principal, team_slug: &str) -> Result<Vec<MachineUsage>> {
        let machines = self.list_machines(who, team_slug).await?;
        let ids: Vec<Uuid> = machines.iter().map(|m| m.id).collect();
        let stale_secs = self.usage_every.as_secs_f64() * f64::from(STALE_INTERVALS);
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT m.id, extract(epoch FROM u.sampled_at)::bigint,
                        coalesce(u.sampled_at < clock_timestamp() - make_interval(secs => $2), true),
                        u.cpu_permille, u.cpu_recent, u.rss_bytes, u.disk_used_bytes, h.build
                   FROM machines m
                   JOIN hosts h ON h.id = m.host_id
                   LEFT JOIN machine_usage u ON u.machine_id = m.id
                  WHERE m.id = ANY($1)",
                &[&ids, &stale_secs],
            )
            .await?;
        Ok(machines
            .iter()
            .filter_map(|m| {
                let row = rows.iter().find(|r| r.get::<_, Uuid>(0) == m.id)?;
                let stale: bool = row.get(2);
                let running = m.state == "running";
                let fresh = |v: Option<i64>| if stale { None } else { v };
                let percent = |p: i32| f64::from(p) / 10.0;
                Some(MachineUsage {
                    machine: m.id,
                    name: m.name.clone(),
                    sampled_at_unix: row.get(1),
                    stale,
                    running,
                    cpu_percent: if stale || !running {
                        None
                    } else {
                        row.get::<_, Option<i32>>(3).map(percent)
                    },
                    cpu_recent: if stale || !running {
                        Vec::new()
                    } else {
                        row.get::<_, Option<Vec<i32>>>(4)
                            .unwrap_or_default()
                            .into_iter()
                            .map(percent)
                            .collect()
                    },
                    memory_bytes: if running { fresh(row.get(5)) } else { None },
                    memory_allocated_bytes: i64::from(m.mem_mib) << 20,
                    disk_bytes: fresh(row.get(6)),
                    disk_provisioned_bytes: m.disk_gib.map(|g| i64::from(g) << 30),
                    host_build: skew(crate::BUILD, row.get(7)),
                })
            })
            .collect())
    }

    /// Aggregate operational benchmarks for a team: tool and model latency,
    /// outcomes and approvals over a window. No per-person detail crosses this
    /// boundary; the caller has team view access.
    pub async fn benchmarks(&self, who: &Principal, team_slug: &str, days: u32) -> Result<Value> {
        let team = self.team_for(who, team_slug, Action::ViewTeam).await?;
        let days = days.clamp(1, 90) as i32;
        let client = self.pool.get().await?;

        let tools = client
            .query(
                "SELECT c.tool,
                        count(*)::bigint,
                        count(*) FILTER (WHERE c.state = 'done'),
                        count(*) FILTER (WHERE c.state = 'failed'),
                        count(*) FILTER (WHERE c.state = 'uncertain'),
                        count(*) FILTER (WHERE c.state = 'denied'),
                        count(*) FILTER (WHERE c.state = 'pending_approval'),
                        count(*) FILTER (WHERE c.decided_at IS NOT NULL AND c.state <> 'denied'),
                        percentile_cont(0.5) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (c.finished_at - c.started_at)) * 1000)
                            FILTER (WHERE c.started_at IS NOT NULL AND c.finished_at IS NOT NULL),
                        percentile_cont(0.95) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (c.finished_at - c.started_at)) * 1000)
                            FILTER (WHERE c.started_at IS NOT NULL AND c.finished_at IS NOT NULL)
                   FROM thread_tool_calls c
                   JOIN threads t ON t.id = c.thread_id
                  WHERE t.team_id = $1
                    AND c.created_at >= clock_timestamp() - make_interval(days => $2::int)
                  GROUP BY c.tool
                  ORDER BY count(*) DESC, c.tool",
                &[&team.id, &days],
            )
            .await?;

        let totals = client
            .query_one(
                "SELECT count(*)::bigint,
                        count(*) FILTER (WHERE c.state = 'denied'),
                        count(*) FILTER (WHERE c.decided_at IS NOT NULL AND c.state <> 'denied'),
                        count(*) FILTER (WHERE c.state = 'pending_approval'),
                        percentile_cont(0.5) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (c.finished_at - c.started_at)) * 1000)
                            FILTER (WHERE c.started_at IS NOT NULL AND c.finished_at IS NOT NULL),
                        percentile_cont(0.95) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (c.finished_at - c.started_at)) * 1000)
                            FILTER (WHERE c.started_at IS NOT NULL AND c.finished_at IS NOT NULL)
                   FROM thread_tool_calls c
                   JOIN threads t ON t.id = c.thread_id
                  WHERE t.team_id = $1
                    AND c.created_at >= clock_timestamp() - make_interval(days => $2::int)",
                &[&team.id, &days],
            )
            .await?;

        let models = client
            .query(
                "SELECT model,
                        count(*)::bigint,
                        count(*) FILTER (WHERE outcome = 'ok'),
                        count(*) FILTER (WHERE outcome = 'error'),
                        coalesce(sum(input_tokens), 0)::bigint,
                        coalesce(sum(output_tokens), 0)::bigint,
                        coalesce(sum(cache_read_tokens), 0)::bigint,
                        coalesce(sum(cache_write_tokens), 0)::bigint,
                        coalesce(sum(cost_micros), 0)::bigint,
                        percentile_cont(0.5) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (finished_at - started_at)) * 1000)
                            FILTER (WHERE finished_at IS NOT NULL),
                        percentile_cont(0.95) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (finished_at - started_at)) * 1000)
                            FILTER (WHERE finished_at IS NOT NULL),
                        percentile_cont(0.99) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (finished_at - started_at)) * 1000)
                            FILTER (WHERE finished_at IS NOT NULL),
                        percentile_cont(0.5) WITHIN GROUP (ORDER BY first_delta_ms)
                            FILTER (WHERE first_delta_ms IS NOT NULL),
                        percentile_cont(0.95) WITHIN GROUP (ORDER BY first_delta_ms)
                            FILTER (WHERE first_delta_ms IS NOT NULL)
                   FROM model_calls
                  WHERE team_id = $1
                    AND started_at >= clock_timestamp() - make_interval(days => $2::int)
                  GROUP BY model
                  ORDER BY count(*) DESC, model",
                &[&team.id, &days],
            )
            .await?;

        let model_totals = client
            .query_one(
                "SELECT count(*)::bigint,
                        coalesce(sum(cost_micros), 0)::bigint,
                        percentile_cont(0.5) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (finished_at - started_at)) * 1000)
                            FILTER (WHERE finished_at IS NOT NULL),
                        percentile_cont(0.95) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (finished_at - started_at)) * 1000)
                            FILTER (WHERE finished_at IS NOT NULL),
                        percentile_cont(0.99) WITHIN GROUP (
                            ORDER BY extract(epoch FROM (finished_at - started_at)) * 1000)
                            FILTER (WHERE finished_at IS NOT NULL),
                        percentile_cont(0.5) WITHIN GROUP (ORDER BY first_delta_ms)
                            FILTER (WHERE first_delta_ms IS NOT NULL),
                        percentile_cont(0.95) WITHIN GROUP (ORDER BY first_delta_ms)
                            FILTER (WHERE first_delta_ms IS NOT NULL)
                   FROM model_calls
                  WHERE team_id = $1
                    AND started_at >= clock_timestamp() - make_interval(days => $2::int)",
                &[&team.id, &days],
            )
            .await?;

        Ok(json!({
            "window_days": days,
            "tools": tools.iter().map(|row| json!({
                "tool": row.get::<_, String>(0),
                "calls": row.get::<_, i64>(1),
                "ok": row.get::<_, i64>(2),
                "failed": row.get::<_, i64>(3),
                "uncertain": row.get::<_, i64>(4),
                "denied": row.get::<_, i64>(5),
                "pending": row.get::<_, i64>(6),
                "approved": row.get::<_, i64>(7),
                "p50_ms": row.get::<_, Option<f64>>(8),
                "p95_ms": row.get::<_, Option<f64>>(9),
            })).collect::<Vec<_>>(),
            "models": models.iter().map(|row| json!({
                "model": row.get::<_, String>(0),
                "calls": row.get::<_, i64>(1),
                "ok": row.get::<_, i64>(2),
                "errors": row.get::<_, i64>(3),
                "input_tokens": row.get::<_, i64>(4),
                "output_tokens": row.get::<_, i64>(5),
                "cache_read_tokens": row.get::<_, i64>(6),
                "cache_write_tokens": row.get::<_, i64>(7),
                "cost_micros": row.get::<_, i64>(8),
                "p50_ms": row.get::<_, Option<f64>>(9),
                "p95_ms": row.get::<_, Option<f64>>(10),
                "p99_ms": row.get::<_, Option<f64>>(11),
                "first_delta_p50_ms": row.get::<_, Option<f64>>(12),
                "first_delta_p95_ms": row.get::<_, Option<f64>>(13),
            })).collect::<Vec<_>>(),
            "tool_totals": {
                "calls": totals.get::<_, i64>(0),
                "denied": totals.get::<_, i64>(1),
                "approved": totals.get::<_, i64>(2),
                "pending": totals.get::<_, i64>(3),
                "p50_ms": totals.get::<_, Option<f64>>(4),
                "p95_ms": totals.get::<_, Option<f64>>(5),
            },
            "model_totals": {
                "calls": model_totals.get::<_, i64>(0),
                "cost_micros": model_totals.get::<_, i64>(1),
                "p50_ms": model_totals.get::<_, Option<f64>>(2),
                "p95_ms": model_totals.get::<_, Option<f64>>(3),
                "p99_ms": model_totals.get::<_, Option<f64>>(4),
                "first_delta_p50_ms": model_totals.get::<_, Option<f64>>(5),
                "first_delta_p95_ms": model_totals.get::<_, Option<f64>>(6),
            }
        }))
    }
}
