//! Which host a new machine goes to, and whether its team may hold more.
//!
//! Both are decided in the transaction that records the machine, under row
//! locks taken in one order everywhere: the team, then the candidate hosts by
//! id. Two concurrent requests therefore never together exceed a host's
//! capacity or a team's quota, and never deadlock against each other.
//!
//! Capacity per host is what it reported (`{"op":"info"}`, minus
//! [`Policy::host_reserved_mem_mib`]) or what an admin set; an unknown
//! dimension does not limit placement. CPU is overcommitted by default
//! (time-shared); memory and disk are not.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::db::GenericClient;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// The host with the most memory left after placement: spreads load and
    /// limits what one host failure takes down.
    #[default]
    Spread,
    /// The fullest host that still fits: keeps other hosts free for large
    /// machines, or for powering down.
    Pack,
}

/// `[placement]` in the control plane's config.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Policy {
    pub strategy: Strategy,
    pub vcpu_overcommit: f64,
    pub mem_overcommit: f64,
    pub disk_overcommit: f64,
    /// Counted for a machine created without an explicit disk size until its
    /// host reports the real one.
    pub assumed_disk_gib: u32,
    /// Memory a host keeps for itself, out of what it reports.
    pub host_reserved_mem_mib: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            strategy: Strategy::Spread,
            vcpu_overcommit: 4.0,
            mem_overcommit: 1.0,
            disk_overcommit: 1.0,
            assumed_disk_gib: 16,
            host_reserved_mem_mib: 1024,
        }
    }
}

impl Policy {
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("vcpu_overcommit", self.vcpu_overcommit),
            ("mem_overcommit", self.mem_overcommit),
            ("disk_overcommit", self.disk_overcommit),
        ] {
            if !(value.is_finite() && (0.1..=64.0).contains(&value)) {
                return Err(Error::Invalid(format!(
                    "placement.{name} must be between 0.1 and 64"
                )));
            }
        }
        if self.assumed_disk_gib == 0 {
            return Err(Error::Invalid(
                "placement.assumed_disk_gib must be at least 1".into(),
            ));
        }
        Ok(())
    }
}

/// Resources: what machines hold, what a request needs, what a host has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Amount {
    pub machines: i64,
    pub vcpus: i64,
    pub mem_mib: i64,
    pub disk_gib: i64,
}

impl Amount {
    pub fn one(vcpus: i64, mem_mib: i64, disk_gib: i64) -> Amount {
        Amount {
            machines: 1,
            vcpus,
            mem_mib,
            disk_gib,
        }
    }
}

/// A team's caps; `None` is no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Quota {
    pub max_machines: Option<i64>,
    pub max_vcpus: Option<i64>,
    pub max_mem_mib: Option<i64>,
    pub max_disk_gib: Option<i64>,
}

/// Refuse when `used + want` exceeds any cap, naming the first one.
pub fn check_quota(team: &str, quota: &Quota, used: &Amount, want: &Amount) -> Result<()> {
    let checks = [
        ("machines", quota.max_machines, used.machines, want.machines),
        ("vCPUs", quota.max_vcpus, used.vcpus, want.vcpus),
        (
            "MiB of memory",
            quota.max_mem_mib,
            used.mem_mib,
            want.mem_mib,
        ),
        (
            "GiB of disk",
            quota.max_disk_gib,
            used.disk_gib,
            want.disk_gib,
        ),
    ];
    for (what, max, used, want) in checks {
        if let Some(max) = max
            && used + want > max
        {
            return Err(Error::Conflict(format!(
                "team {team} quota is {max} {what}; {used} in use, this needs {want}"
            )));
        }
    }
    Ok(())
}

/// A host placement may choose, with what its machines already hold.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub id: Uuid,
    pub name: String,
    pub schedulable: bool,
    pub vcpus_total: Option<i64>,
    pub mem_mib_total: Option<i64>,
    pub disk_gib_total: Option<i64>,
    pub used: Amount,
}

impl Candidate {
    /// What is left after `want`, per dimension; `None` when unknown.
    fn left(&self, policy: &Policy, want: &Amount) -> [Option<f64>; 3] {
        let left = |total: Option<i64>, factor: f64, used: i64, want: i64| {
            total.map(|t| t as f64 * factor - (used + want) as f64)
        };
        [
            left(
                self.vcpus_total,
                policy.vcpu_overcommit,
                self.used.vcpus,
                want.vcpus,
            ),
            left(
                self.mem_mib_total,
                policy.mem_overcommit,
                self.used.mem_mib,
                want.mem_mib,
            ),
            left(
                self.disk_gib_total,
                policy.disk_overcommit,
                self.used.disk_gib,
                want.disk_gib,
            ),
        ]
    }

    pub fn fits(&self, policy: &Policy, want: &Amount) -> bool {
        self.left(policy, want)
            .iter()
            .all(|l| l.is_none_or(|l| l >= 0.0))
    }
}

/// The host for `want`: among schedulable hosts it fits, by strategy on
/// memory left; hosts of unknown memory after known ones; then the host with
/// fewer machines, then by name.
pub fn choose<'a>(policy: &Policy, hosts: &'a [Candidate], want: &Amount) -> Option<&'a Candidate> {
    let mut fitting: Vec<&Candidate> = hosts
        .iter()
        .filter(|h| h.schedulable && h.fits(policy, want))
        .collect();
    fitting.sort_by(|a, b| {
        let (la, lb) = (a.left(policy, want)[1], b.left(policy, want)[1]);
        let by_memory = match (la, lb) {
            (Some(x), Some(y)) => match policy.strategy {
                Strategy::Spread => y.total_cmp(&x),
                Strategy::Pack => x.total_cmp(&y),
            },
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        by_memory
            .then(a.used.machines.cmp(&b.used.machines))
            .then(a.name.cmp(&b.name))
    });
    fitting.first().copied()
}

/// Why nothing fits, for the error a person sees.
pub fn explain(policy: &Policy, hosts: &[Candidate], want: &Amount) -> String {
    if hosts.is_empty() {
        return "no host is enrolled".into();
    }
    let open: Vec<&Candidate> = hosts.iter().filter(|h| h.schedulable).collect();
    if open.is_empty() {
        return "every host is cordoned".into();
    }
    let reasons: Vec<String> = open
        .iter()
        .map(|h| {
            let [cpu, mem, disk] = h.left(policy, want);
            let short = [("vCPUs", cpu), ("memory", mem), ("disk", disk)]
                .into_iter()
                .filter(|(_, l)| l.is_some_and(|l| l < 0.0))
                .map(|(what, _)| what)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{} lacks {short}", h.name)
        })
        .collect();
    format!(
        "no host has room for {} vCPUs, {} MiB, {} GiB ({})",
        want.vcpus,
        want.mem_mib,
        want.disk_gib,
        reasons.join("; ")
    )
}

// ---- database ----------------------------------------------------------

/// Lock the team (serializing its quota checks) and read its quota and what
/// its machines hold, leaving `except` out (a machine being resized).
pub async fn lock_team(
    tx: &impl GenericClient,
    policy: &Policy,
    team: Uuid,
    except: Option<Uuid>,
) -> Result<(Quota, Amount)> {
    tx.query_one("SELECT 1 FROM teams WHERE id = $1 FOR UPDATE", &[&team])
        .await?;
    team_holdings(tx, policy.assumed_disk_gib, team, except).await
}

/// A team's quota and what its machines hold, leaving `except` out, read
/// without the team lock: right for showing, not for deciding a placement
/// ([`lock_team`]). A machine created without a disk size counts as
/// `assumed_disk_gib`, as placement counts it.
pub async fn team_holdings(
    tx: &impl GenericClient,
    assumed_disk_gib: u32,
    team: Uuid,
    except: Option<Uuid>,
) -> Result<(Quota, Amount)> {
    let quota = tx
        .query_opt(
            "SELECT max_machines::bigint, max_vcpus::bigint, max_mem_mib, max_disk_gib
               FROM team_quotas WHERE team_id = $1",
            &[&team],
        )
        .await?
        .map(|r| Quota {
            max_machines: r.get(0),
            max_vcpus: r.get(1),
            max_mem_mib: r.get(2),
            max_disk_gib: r.get(3),
        })
        .unwrap_or_default();
    let row = tx
        .query_one(
            "SELECT count(*), coalesce(sum(vcpus), 0)::bigint, coalesce(sum(mem_mib), 0)::bigint,
                    coalesce(sum(coalesce(disk_gib, $2)), 0)::bigint
               FROM machines WHERE team_id = $1 AND id IS DISTINCT FROM $3",
            &[
                &team,
                &i32::try_from(assumed_disk_gib).unwrap_or(i32::MAX),
                &except,
            ],
        )
        .await?;
    Ok((
        quota,
        Amount {
            machines: row.get(0),
            vcpus: row.get(1),
            mem_mib: row.get(2),
            disk_gib: row.get(3),
        },
    ))
}

/// Lock and read the candidate hosts (all of them, or `only`; in `region`;
/// holding `image` or not having listed theirs), each with what its machines
/// hold apart from `except`.
pub async fn lock_hosts(
    tx: &impl GenericClient,
    policy: &Policy,
    only: Option<Uuid>,
    region: Option<&str>,
    image: Option<&str>,
    except: Option<Uuid>,
) -> Result<Vec<Candidate>> {
    let rows = tx
        .query(
            "SELECT h.id, h.name, h.schedulable, h.vcpus_total::bigint, h.mem_mib_total::bigint,
                    h.disk_gib_total::bigint
               FROM hosts h
              WHERE ($1::uuid IS NULL OR h.id = $1) AND ($2::text IS NULL OR h.region = $2)
                AND ($3::text IS NULL OR h.images IS NULL OR $3 = ANY(h.images))
              ORDER BY h.id
                FOR UPDATE",
            &[&only, &region, &image],
        )
        .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
    let usage = tx
        .query(
            "SELECT host_id, count(*), coalesce(sum(vcpus), 0)::bigint, coalesce(sum(mem_mib), 0)::bigint,
                    coalesce(sum(coalesce(disk_gib, $2)), 0)::bigint
               FROM machines WHERE host_id = ANY($1) AND id IS DISTINCT FROM $3
              GROUP BY host_id",
            &[&ids, &i32::try_from(policy.assumed_disk_gib).unwrap_or(i32::MAX), &except],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let id: Uuid = r.get(0);
            let used = usage
                .iter()
                .find(|u| u.get::<_, Uuid>(0) == id)
                .map(|u| Amount {
                    machines: u.get(1),
                    vcpus: u.get(2),
                    mem_mib: u.get(3),
                    disk_gib: u.get(4),
                })
                .unwrap_or_default();
            Candidate {
                id,
                name: r.get(1),
                schedulable: r.get(2),
                vcpus_total: r.get(3),
                mem_mib_total: r.get(4),
                disk_gib_total: r.get(5),
                used,
            }
        })
        .collect())
}

/// Record a host's own report (`{"op":"info"}`) as its capacity, unless an
/// admin set it. Returns what is now recorded.
pub async fn record_reported(
    client: &impl GenericClient,
    policy: &Policy,
    host: Uuid,
    info: &Value,
) -> Result<Value> {
    let int = |key: &str| info.get(key).and_then(Value::as_i64).filter(|v| *v > 0);
    let (Some(vcpus), Some(mem), Some(disk)) = (int("vcpus"), int("mem_mib"), int("disk_gib"))
    else {
        return Err(Error::Host(format!(
            "host capacity report is malformed: {info}"
        )));
    };
    let mem = (mem - i64::from(policy.host_reserved_mem_mib)).max(1);
    let narrow = |v: i64| i32::try_from(v).unwrap_or(i32::MAX);
    client
        .execute(
            "UPDATE hosts SET vcpus_total = $2, mem_mib_total = $3, disk_gib_total = $4,
                    capacity_source = 'reported'
              WHERE id = $1 AND capacity_source IS DISTINCT FROM 'set'",
            &[&host, &narrow(vcpus), &narrow(mem), &narrow(disk)],
        )
        .await?;
    capacity(client, policy, host).await
}

/// A host's recorded capacity and what its machines hold, as JSON.
pub async fn capacity(client: &impl GenericClient, policy: &Policy, host: Uuid) -> Result<Value> {
    let row = client
        .query_one(
            "SELECT h.name, h.schedulable, h.vcpus_total, h.mem_mib_total, h.disk_gib_total,
                    h.capacity_source,
                    count(m.id), coalesce(sum(m.vcpus), 0)::bigint, coalesce(sum(m.mem_mib), 0)::bigint,
                    coalesce(sum(coalesce(m.disk_gib, $2)), 0)::bigint
               FROM hosts h LEFT JOIN machines m ON m.host_id = h.id
              WHERE h.id = $1
              GROUP BY h.id",
            &[&host, &i32::try_from(policy.assumed_disk_gib).unwrap_or(i32::MAX)],
        )
        .await?;
    Ok(json!({
        "host": row.get::<_, String>(0),
        "schedulable": row.get::<_, bool>(1),
        "capacity": {
            "vcpus": row.get::<_, Option<i32>>(2),
            "mem_mib": row.get::<_, Option<i32>>(3),
            "disk_gib": row.get::<_, Option<i32>>(4),
            "source": row.get::<_, Option<String>>(5),
        },
        "allocated": {
            "machines": row.get::<_, i64>(6),
            "vcpus": row.get::<_, i64>(7),
            "mem_mib": row.get::<_, i64>(8),
            "disk_gib": row.get::<_, i64>(9),
        },
        "overcommit": {
            "vcpus": policy.vcpu_overcommit,
            "mem": policy.mem_overcommit,
            "disk": policy.disk_overcommit,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, mem: Option<i64>, used_mem: i64, machines: i64) -> Candidate {
        Candidate {
            id: Uuid::new_v4(),
            name: name.into(),
            schedulable: true,
            vcpus_total: Some(8),
            mem_mib_total: mem,
            disk_gib_total: Some(500),
            used: Amount {
                machines,
                vcpus: machines * 2,
                mem_mib: used_mem,
                disk_gib: machines * 10,
            },
        }
    }

    #[test]
    fn spread_takes_the_most_memory_left_pack_the_least_that_fits() {
        let hosts = vec![
            host("a", Some(16_000), 12_000, 3),
            host("b", Some(16_000), 2_000, 1),
            host("c", Some(16_000), 15_500, 4),
        ];
        let want = Amount::one(2, 1_024, 10);
        let spread = Policy::default();
        assert_eq!(choose(&spread, &hosts, &want).unwrap().name, "b");
        let pack = Policy {
            strategy: Strategy::Pack,
            ..Policy::default()
        };
        assert_eq!(
            choose(&pack, &hosts, &want).unwrap().name,
            "a",
            "c has 500 MiB left: too little"
        );
    }

    #[test]
    fn cordoned_full_and_overcommitted_hosts_are_skipped() {
        let mut cordoned = host("a", Some(64_000), 0, 0);
        cordoned.schedulable = false;
        let full = host("b", Some(4_000), 3_500, 2);
        let mut cpu_bound = host("c", Some(64_000), 0, 16);
        cpu_bound.used.vcpus = 31;
        let want = Amount::one(2, 1_024, 10);
        let hosts = vec![cordoned, full, cpu_bound];
        assert!(choose(&Policy::default(), &hosts, &want).is_none());
        let why = explain(&Policy::default(), &hosts, &want);
        assert!(
            why.contains("b lacks memory") && why.contains("c lacks vCPUs"),
            "{why}"
        );
        // 8 vCPUs x 4 = 32 allowed; 31 + 2 does not fit, 31 + 1 does.
        assert!(hosts[2].fits(&Policy::default(), &Amount::one(1, 1_024, 10)));
    }

    #[test]
    fn unknown_capacity_does_not_limit_but_ranks_after_known() {
        let hosts = vec![host("a", None, 0, 0), host("b", Some(2_048), 0, 5)];
        let want = Amount::one(1, 1_024, 10);
        assert_eq!(choose(&Policy::default(), &hosts, &want).unwrap().name, "b");
        let big = Amount::one(1, 4_096, 10);
        assert_eq!(choose(&Policy::default(), &hosts, &big).unwrap().name, "a");
    }

    #[test]
    fn quotas_name_the_cap_that_would_be_exceeded() {
        let quota = Quota {
            max_vcpus: Some(8),
            ..Quota::default()
        };
        let used = Amount {
            machines: 3,
            vcpus: 6,
            mem_mib: 3_000,
            disk_gib: 30,
        };
        assert!(check_quota("acme", &quota, &used, &Amount::one(2, 1_024, 10)).is_ok());
        let err = check_quota("acme", &quota, &used, &Amount::one(4, 1_024, 10)).unwrap_err();
        assert_eq!(
            err.message(),
            "team acme quota is 8 vCPUs; 6 in use, this needs 4"
        );
        assert!(
            check_quota(
                "acme",
                &Quota::default(),
                &used,
                &Amount::one(64, 1 << 20, 1 << 20)
            )
            .is_ok()
        );
    }

    #[test]
    fn policies_outside_sane_bounds_are_refused() {
        assert!(Policy::default().validate().is_ok());
        for bad in [0.0, -1.0, f64::NAN, 100.0] {
            let p = Policy {
                mem_overcommit: bad,
                ..Policy::default()
            };
            assert!(p.validate().is_err(), "{bad}");
        }
    }
}
