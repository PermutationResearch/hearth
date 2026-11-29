//! Durable accounting for verified, managed thread/session gateway calls.
//! This is not JWT verification or a public wire-scope constructor.
use crate::db::GenericClient;
use crate::models::Usage;
use crate::principal::Principal;
use crate::threads::{SessionLease, SessionScope};
use crate::{Error, Result};
use deadpool_postgres::Pool;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
mod scope;
mod status;

#[derive(Clone)]
pub struct GatewayAccounting {
    pool: Pool,
    owner: String,
    // A dedicated connection owns this object's liveness lock. Clones share it;
    // dropping a pooled connection would leak its session lock to the pool.
    ownership: Arc<tokio::sync::OnceCell<deadpool_postgres::ClientWrapper>>,
}
#[derive(Clone, Debug)]
pub struct AccountingScope {
    scope: SessionScope,
    ingress_machine: Uuid,
    model_api: hearth_provider_registry::ModelApi,
    expires_at_unix: i64,
    grant: Option<GrantProof>,
}
#[derive(Clone, Debug)]
struct GrantProof {
    jti: Uuid,
    claims_digest: String,
    expires_at_unix: i64,
}
impl AccountingScope {
    pub(crate) fn bind_grant(
        mut self,
        jti: Uuid,
        claims_digest: String,
        expiry: i64,
    ) -> Result<Self> {
        if claims_digest.len() != 64
            || !claims_digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || expiry <= 0
            || expiry > self.expires_at_unix
        {
            return Err(Error::Denied("invalid gateway grant proof".into()));
        }
        self.grant = Some(GrantProof {
            jti,
            claims_digest,
            expires_at_unix: expiry,
        });
        Ok(self)
    }
    pub fn scope(&self) -> &SessionScope {
        &self.scope
    }
    /// API pinned by the immutable provider binding, independent of current route configuration.
    pub fn model_api(&self) -> hearth_provider_registry::ModelApi {
        self.model_api
    }
    pub fn expires_at_unix(&self) -> i64 {
        self.grant.as_ref().map_or(self.expires_at_unix, |grant| {
            self.expires_at_unix.min(grant.expires_at_unix)
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    id: Uuid,
    model_call: i64,
    fresh: bool,
}
impl Reservation {
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn model_call(&self) -> i64 {
        self.model_call
    }
    /// False on replay: a remembered request is never permission to forward it again.
    pub fn fresh(&self) -> bool {
        self.fresh
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetRefusal {
    MissingTeamLimit,
    MissingPersonLimit,
    TeamExhausted,
    PersonExhausted,
    UnknownHistoricalCost,
    ThreadExhausted,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    Reserved(Reservation),
    Refused(BudgetRefusal),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallOutcome {
    Ok,
    Error,
    Cancelled,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalizationKind {
    Exact,
    Unknown,
    Abandoned,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finalization {
    pub kind: FinalizationKind,
    pub charged_micros: i64,
}

impl GatewayAccounting {
    /// `owner` labels this instance; a fresh database-fenced identity prevents
    /// separately constructed components (even with the same label) from
    /// taking one another's reservations. Clone to share ownership.
    pub fn new(pool: Pool, owner: &str) -> Result<Self> {
        if owner.is_empty() || owner.len() > 128 || owner.chars().any(char::is_control) {
            return Err(Error::Invalid("invalid gateway accounting owner".into()));
        }
        Ok(Self {
            pool,
            owner: format!(
                "{}:{}",
                owner.chars().take(22).collect::<String>(),
                Uuid::new_v4()
            ),
            ownership: Arc::new(tokio::sync::OnceCell::new()),
        })
    }
    pub(crate) async fn require_owner(&self) -> Result<()> {
        let client = self
            .ownership
            .get_or_try_init(|| async {
                let client = deadpool_postgres::Object::take(self.pool.get().await?);
                let held: bool = client
                    .query_one(
                        "SELECT pg_try_advisory_lock(hashtextextended($1, 484541525448))",
                        &[&self.owner],
                    )
                    .await?
                    .get(0);
                if !held {
                    return Err(Error::Conflict(
                        "gateway accounting ownership is unavailable".into(),
                    ));
                }
                Ok(client)
            })
            .await?;
        // Never reconnect this owner after losing its lock: recovery may
        // already have classified its reservations as abandoned.
        client.query_one("SELECT 1", &[]).await?;
        Ok(())
    }

    /// Team owners configure this UTC month's team or person limit.
    pub async fn set_limit(
        &self,
        who: &Principal,
        team: Uuid,
        person: Option<Uuid>,
        limit: i64,
    ) -> Result<()> {
        if limit < 0 {
            return Err(Error::Invalid("budget limit must be nonnegative".into()));
        }
        let owner = who.user_id().ok_or_else(|| {
            Error::Denied("only a team owner may configure gateway budgets".into())
        })?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let role = tx
            .query_opt(
                "SELECT role FROM team_members WHERE team_id=$1 AND user_id=$2 FOR SHARE",
                &[&team, &owner],
            )
            .await?;
        if role
            .as_ref()
            .is_none_or(|r| r.get::<_, String>(0) != "owner")
        {
            return Err(Error::Denied(
                "only a team owner may configure gateway budgets".into(),
            ));
        }
        if let Some(person) = person
            && tx
                .query_opt(
                    "SELECT 1 FROM team_members WHERE team_id=$1 AND user_id=$2 FOR SHARE",
                    &[&team, &person],
                )
                .await?
                .is_none()
        {
            return Err(Error::Denied("budget person is not a team member".into()));
        }
        let month:String=tx.query_one("INSERT INTO gateway_budgets(team_id,person_id,limit_micros) VALUES($1,$2,$3)
            ON CONFLICT(team_id,month,subject) DO UPDATE SET limit_micros=EXCLUDED.limit_micros,updated_at=clock_timestamp()
            RETURNING month::text",&[&team,&person,&limit]).await?.get(0);
        crate::audit::record(
            &tx,
            crate::audit::Event {
                actor: who,
                action: "gateway.budget.set",
                outcome: crate::audit::Outcome::Ok,
                team: Some(team),
                machine: None,
                host: None,
                detail: json!({"person":person,"month":month,"limit_micros":limit}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Record a one-time owner decision for completed historical calls without prices.
    /// Their ledger entries remain unpriced; unresolved or later calls still block admission.
    pub async fn baseline_unpriced_usage(
        &self,
        who: &Principal,
        team: Uuid,
    ) -> Result<(String, i64)> {
        let owner = who
            .user_id()
            .ok_or_else(|| Error::Denied("only a team owner may baseline unpriced usage".into()))?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let role = tx
            .query_opt(
                "SELECT role FROM team_members WHERE team_id=$1 AND user_id=$2 FOR SHARE",
                &[&team, &owner],
            )
            .await?;
        if role
            .as_ref()
            .is_none_or(|row| row.get::<_, String>(0) != "owner")
        {
            return Err(Error::Denied(
                "only a team owner may baseline unpriced usage".into(),
            ));
        }
        let row = tx.query_opt("INSERT INTO gateway_unpriced_baselines(team_id,approved_by,cutoff,unpriced_calls) SELECT $1,$2,clock_timestamp(),(SELECT count(*) FROM model_calls_accounted c WHERE c.team_id=$1 AND c.outcome='ok' AND c.finished_at IS NOT NULL AND c.cost_micros IS NULL AND c.input_tokens IS NOT NULL AND c.output_tokens IS NOT NULL AND NOT EXISTS(SELECT 1 FROM gateway_reservations r WHERE r.model_call_id=c.id) AND NOT EXISTS(SELECT 1 FROM comparison_reservations r WHERE r.model_call_id=c.id)) ON CONFLICT (team_id) DO NOTHING RETURNING cutoff::text,unpriced_calls", &[&team, &owner]).await?
            .ok_or_else(|| Error::Invalid("unpriced usage baseline already exists and cannot be changed".into()))?;
        let cutoff: String = row.get(0);
        let count: i64 = row.get(1);
        crate::audit::record(
            &tx,
            crate::audit::Event {
                actor: who,
                action: "gateway.unpriced.baseline",
                outcome: crate::audit::Outcome::Ok,
                team: Some(team),
                machine: None,
                host: None,
                detail: json!({"cutoff":cutoff,"unpriced_calls":count}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok((cutoff, count))
    }
    pub async fn reserve(
        &self,
        scope: &AccountingScope,
        key: Uuid,
        amount: i64,
        idle: Duration,
    ) -> Result<Admission> {
        if amount <= 0 || idle.subsec_nanos() != 0 || !(1..=300).contains(&idle.as_secs()) {
            return Err(Error::Invalid(
                "gateway reservation requires positive estimate and 1..300 whole idle seconds"
                    .into(),
            ));
        }
        let idle = i32::try_from(idle.as_secs())
            .map_err(|_| Error::Invalid("gateway idle limit".into()))?;
        self.require_owner().await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        self.revalidate_in(&tx, scope).await?;
        let s = scope.scope();
        if let Some(r) = tx
            .query_opt(
                "SELECT * FROM gateway_reservations WHERE id=$1 FOR UPDATE",
                &[&key],
            )
            .await?
        {
            if r.get::<_, Uuid>("session_id") != s.session
                || r.get::<_, Uuid>("thread_id") != s.thread
                || r.get::<_, Uuid>("team_id") != s.team
                || r.get::<_, Uuid>("machine_id") != s.machine
                || r.get::<_, Uuid>("person_id") != s.person
                || r.get::<_, Uuid>("run_id") != s.run
                || r.get::<_, i64>("epoch") != s.epoch
                || r.get::<_, String>("model_route") != s.model_route
                || r.get::<_, String>("provider") != s.provider
                || r.get::<_, String>("owner") != self.owner
                || r.get::<_, i64>("reserved_micros") != amount
                || r.get::<_, i32>("idle_timeout_secs") != idle
            {
                return Err(Error::Conflict(
                    "gateway request ID was reused with different content".into(),
                ));
            }
            return Ok(Admission::Reserved(Reservation {
                id: key,
                model_call: r.get("model_call_id"),
                fresh: false,
            }));
        }
        let exhausted:bool=tx.query_one("WITH RECURSIVE chain AS (
            SELECT id,parent_thread_id,token_budget,tokens_used FROM threads WHERE id=$1 UNION ALL
            SELECT t.id,t.parent_thread_id,t.token_budget,t.tokens_used FROM threads t JOIN chain c ON t.id=c.parent_thread_id)
            SELECT coalesce(bool_or(token_budget IS NOT NULL AND tokens_used>=token_budget),false) FROM chain",&[&s.thread]).await?.get(0);
        if exhausted {
            return Ok(Admission::Refused(BudgetRefusal::ThreadExhausted));
        }
        // One database-generated admission instant defines the budget period,
        // even if acquiring that period's budget locks spans a month boundary.
        let admission = tx.query_one("WITH admitted AS MATERIALIZED (SELECT clock_timestamp() AS instant)
            SELECT instant,date_trunc('month',instant AT TIME ZONE 'UTC')::date::text AS month FROM admitted", &[]).await?;
        let admitted_at: std::time::SystemTime = admission.get("instant");
        let admission_month: String = admission.get("month");
        let rows = tx
            .query(
                "SELECT person_id,limit_micros,month::text FROM gateway_budgets
            WHERE team_id=$1 AND month=$3::text::date
              AND (person_id IS NULL OR person_id=$2) ORDER BY subject FOR UPDATE",
                &[&s.team, &s.person, &admission_month],
            )
            .await?;
        let Some(team) = rows.iter().find(|r| r.get::<_, Option<Uuid>>(0).is_none()) else {
            return Ok(Admission::Refused(BudgetRefusal::MissingTeamLimit));
        };
        let Some(person) = rows
            .iter()
            .find(|r| r.get::<_, Option<Uuid>>(0) == Some(s.person))
        else {
            return Ok(Admission::Refused(BudgetRefusal::MissingPersonLimit));
        };
        let month: String = team.get(2);
        for (person, limit, refusal) in [
            (None, team.get::<_, i64>(1), BudgetRefusal::TeamExhausted),
            (
                Some(s.person),
                person.get::<_, i64>(1),
                BudgetRefusal::PersonExhausted,
            ),
        ] {
            let (used, unknown) = spending(&tx, s.team, person, &month).await?;
            if unknown {
                return Ok(Admission::Refused(BudgetRefusal::UnknownHistoricalCost));
            }
            if used + i128::from(amount) > i128::from(limit) {
                return Ok(Admission::Refused(refusal));
            }
        }
        // Budget rows can be contended longer than an execution/grant lease.
        // Check time again after acquiring them, before allocating an attempt.
        self.revalidate_in(&tx, scope).await?;
        let call = crate::ledger::start_at(
            &tx,
            crate::ledger::CallFor {
                thread: s.thread,
                team: s.team,
                machine: s.machine,
                user: s.person,
                purpose: "gateway",
                model: &s.model_route,
                owner: &self.owner,
            },
            admitted_at,
        )
        .await?;
        tx.execute("INSERT INTO gateway_reservations(id,model_call_id,session_id,thread_id,team_id,machine_id,person_id,run_id,epoch,provider,model_route,owner,reserved_micros,idle_timeout_secs,month,created_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15::text::date,$16)",
            &[&key,&call,&s.session,&s.thread,&s.team,&s.machine,&s.person,&s.run,&s.epoch,&s.provider,&s.model_route,&self.owner,&amount,&idle,&admission_month,&admitted_at]).await?;
        tx.commit().await?;
        Ok(Admission::Reserved(Reservation {
            id: key,
            model_call: call,
            fresh: true,
        }))
    }
    /// Only real stream activity may extend an idle deadline. The current
    /// session is rechecked; this never renews execution authority itself.
    pub async fn touch(&self, reservation: &Reservation, scope: &AccountingScope) -> Result<()> {
        self.require_owner().await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        self.revalidate_in(&tx, scope).await?;
        let r = locked_reservation(&tx, reservation, &self.owner).await?;
        if r.get::<_, Uuid>("session_id") != scope.scope.session
            || r.get::<_, Uuid>("run_id") != scope.scope.run
            || r.get::<_, i64>("epoch") != scope.scope.epoch
        {
            return Err(Error::Denied(
                "gateway activity scope does not match its reservation".into(),
            ));
        }
        if !r.get::<_, bool>("live") || finalization(&tx, reservation.id).await?.is_some() {
            return Err(Error::Conflict(
                "gateway activity is expired or terminal".into(),
            ));
        }
        self.revalidate_in(&tx, scope).await?;
        tx.execute(
            "UPDATE gateway_reservations SET last_activity_at=clock_timestamp() WHERE id=$1",
            &[&reservation.id],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Recording measured cost after revocation remains necessary. It grants
    /// no execution authority and never changes an existing terminal record.
    pub async fn settle(
        &self,
        reservation: &Reservation,
        outcome: CallOutcome,
        usage: Option<Usage>,
    ) -> Result<Finalization> {
        validate_usage(usage.as_ref(), None)?;
        let payload = usage_json(usage.as_ref());
        let outcome = outcome.as_str();
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let thread: Uuid = tx
            .query_opt(
                "SELECT thread_id FROM gateway_reservations WHERE id=$1",
                &[&reservation.id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("gateway reservation".into()))?
            .get(0);
        scope::lock_threads(&tx, thread).await?;
        let binding: Value = tx
            .query_one(
                "SELECT provider_binding FROM threads WHERE id=$1",
                &[&thread],
            )
            .await?
            .get(0);
        let binding = hearth_provider_registry::ProviderBinding::decode(&binding.to_string())
            .map_err(|_| Error::Denied("gateway provider binding is invalid".into()))?;
        validate_usage(usage.as_ref(), Some(binding.model_api()))?;
        let r = locked_reservation(&tx, reservation, &self.owner).await?;
        if let Some(f) = finalization(&tx, reservation.id).await? {
            if f.get::<_, String>("outcome") != outcome
                || f.get::<_, Option<Value>>("usage") != payload
            {
                return Err(Error::Conflict(
                    "gateway terminal evidence cannot change".into(),
                ));
            }
            return result_from_row(&f);
        }
        if !r.get::<_, bool>("live") {
            return Err(Error::Conflict(
                "gateway idle limit elapsed; conservative recovery is required".into(),
            ));
        }
        let exact = usage.as_ref().and_then(|u| u.cost_micros);
        let (kind, charge) = exact
            .map_or(("unknown", r.get::<_, i64>("reserved_micros")), |cost| {
                ("exact", cost)
            });
        tx.execute("INSERT INTO gateway_finalizations(reservation_id,kind,outcome,charged_micros,usage) VALUES($1,$2,$3,$4,$5)",
            &[&reservation.id,&kind,&outcome,&charge,&payload]).await?;
        crate::ledger::finish_with_first_delta(
            &tx,
            reservation.model_call,
            match outcome {
                "ok" => crate::ledger::Outcome::Ok,
                "error" => crate::ledger::Outcome::Error,
                _ => crate::ledger::Outcome::Cancelled,
            },
            usage.as_ref(),
            None,
            None,
        )
        .await?;
        if let Some(usage) = usage.filter(|u| u.input_tokens.is_some() && u.output_tokens.is_some())
        {
            tx.execute("WITH RECURSIVE chain AS (SELECT id,parent_thread_id FROM threads WHERE id=$1 UNION ALL
                SELECT t.id,t.parent_thread_id FROM threads t JOIN chain c ON t.id=c.parent_thread_id)
                UPDATE threads SET tokens_used=tokens_used+$2 WHERE id IN (SELECT id FROM chain)",&[&thread,&usage.total_tokens]).await?;
        }
        tx.commit().await?;
        Ok(Finalization {
            kind: if kind == "exact" {
                FinalizationKind::Exact
            } else {
                FinalizationKind::Unknown
            },
            charged_micros: charge,
        })
    }
    /// At most 1000 attempts per transaction; startup callers loop to zero.
    /// A different owner is dead only when its database liveness lock is free.
    /// An idle deadline remains independently terminal, including for this owner.
    pub async fn recover(&self) -> Result<u64> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let rows=tx.query("SELECT r.id,r.model_call_id,r.reserved_micros FROM gateway_reservations r
            LEFT JOIN gateway_finalizations f ON f.reservation_id=r.id WHERE f.reservation_id IS NULL
              AND (r.last_activity_at+make_interval(secs=>r.idle_timeout_secs)<=clock_timestamp()
                   OR (r.owner<>$1 AND pg_try_advisory_xact_lock(hashtextextended(r.owner, 484541525448))))
            ORDER BY r.id LIMIT 1000 FOR UPDATE OF r SKIP LOCKED",&[&self.owner]).await?;
        for r in &rows {
            let id: Uuid = r.get(0);
            let call: i64 = r.get(1);
            let amount: i64 = r.get(2);
            tx.execute("INSERT INTO gateway_finalizations(reservation_id,kind,outcome,charged_micros) VALUES($1,'abandoned','abandoned',$2)",&[&id,&amount]).await?;
            tx.execute("UPDATE model_calls SET outcome='abandoned',finished_at=clock_timestamp(),error='gateway attempt ended without measured settlement' WHERE id=$1",&[&call]).await?;
        }
        tx.commit().await?;
        Ok(rows.len() as u64)
    }
}
impl CallOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}
async fn locked_reservation(
    client: &impl GenericClient,
    reservation: &Reservation,
    owner: &str,
) -> Result<tokio_postgres::Row> {
    let row = client
        .query_opt(
            "SELECT owner,model_call_id FROM gateway_reservations WHERE id=$1 FOR UPDATE",
            &[&reservation.id],
        )
        .await?
        .ok_or_else(|| Error::NotFound("gateway reservation".into()))?;
    if row.get::<_, String>("owner") != owner
        || row.get::<_, i64>("model_call_id") != reservation.model_call
    {
        return Err(Error::Denied(
            "gateway reservation belongs to a different attempt owner".into(),
        ));
    }
    // A volatile projection in SELECT ... FOR UPDATE can be evaluated before
    // its lock wait. This second statement runs after we own the attempt lock.
    Ok(client.query_one("SELECT *,last_activity_at+make_interval(secs=>idle_timeout_secs)>clock_timestamp() AS live FROM gateway_reservations WHERE id=$1", &[&reservation.id]).await?)
}
async fn finalization(
    client: &impl GenericClient,
    id: Uuid,
) -> Result<Option<tokio_postgres::Row>> {
    Ok(client
        .query_opt(
            "SELECT * FROM gateway_finalizations WHERE reservation_id=$1",
            &[&id],
        )
        .await?)
}
fn result_from_row(row: &tokio_postgres::Row) -> Result<Finalization> {
    let kind = match row.get::<_, String>("kind").as_str() {
        "exact" => FinalizationKind::Exact,
        "unknown" => FinalizationKind::Unknown,
        "abandoned" => FinalizationKind::Abandoned,
        _ => return Err(Error::Internal("invalid gateway finalization".into())),
    };
    Ok(Finalization {
        kind,
        charged_micros: row.get("charged_micros"),
    })
}
fn usage_json(usage: Option<&Usage>) -> Option<Value> {
    usage.map(|u|json!({"input_tokens":u.input_tokens,"output_tokens":u.output_tokens,
    "cache_read_tokens":u.cache_read_tokens,"cache_write_tokens":u.cache_write_tokens,"total_tokens":u.total_tokens,"cost_micros":u.cost_micros}))
}
fn validate_usage(
    usage: Option<&Usage>,
    api: Option<hearth_provider_registry::ModelApi>,
) -> Result<()> {
    let Some(u) = usage else {
        return Ok(());
    };
    if [
        u.input_tokens,
        u.output_tokens,
        u.cache_read_tokens,
        u.cache_write_tokens,
        u.cost_micros,
    ]
    .into_iter()
    .flatten()
    .any(|n| n < 0)
        || u.total_tokens < 0
        || (u.cost_micros.is_some() && (u.input_tokens.is_none() || u.output_tokens.is_none()))
    {
        return Err(Error::Invalid(
            "incomplete or negative gateway measurement cannot claim exact cost".into(),
        ));
    }
    let input = i128::from(u.input_tokens.unwrap_or(0));
    let output = i128::from(u.output_tokens.unwrap_or(0));
    let cached = i128::from(u.cache_read_tokens.unwrap_or(0))
        + i128::from(u.cache_write_tokens.unwrap_or(0));
    let total = i128::from(u.total_tokens);
    let minimum = input + output;
    if total < minimum {
        return Err(Error::Invalid(
            "gateway total is smaller than measured input and output".into(),
        ));
    }
    if let Some(api) = api {
        let separately_cached = api == hearth_provider_registry::ModelApi::AnthropicMessages;
        let expected = minimum + if separately_cached { cached } else { 0 };
        // Optional absent cache counts mean zero in the decoder's algebra;
        // preserve None in the retained evidence rather than inventing a measurement.
        if (!separately_cached && u.input_tokens.is_some() && cached > input)
            || total < expected
            || (u.input_tokens.is_some() && u.output_tokens.is_some() && total != expected)
        {
            return Err(Error::Invalid(
                "gateway token evidence disagrees with the pinned model API".into(),
            ));
        }
    }
    Ok(())
}
pub(crate) async fn spending(
    client: &impl GenericClient,
    team: Uuid,
    person: Option<Uuid>,
    month: &str,
) -> Result<(i128, bool)> {
    let row=client.query_one("SELECT (
        coalesce((SELECT sum(c.cost_micros) FROM model_calls_accounted c WHERE c.team_id=$1 AND ($2::uuid IS NULL OR c.user_id=$2)
          AND c.started_at>=($3::text::date::timestamp AT TIME ZONE 'UTC') AND c.started_at< (($3::text::date+interval '1 month') AT TIME ZONE 'UTC')),0)
        +coalesce((SELECT sum(coalesce(f.charged_micros,r.reserved_micros)) FROM gateway_reservations r LEFT JOIN gateway_finalizations f ON f.reservation_id=r.id
          WHERE r.team_id=$1 AND r.month=$3::text::date AND ($2::uuid IS NULL OR r.person_id=$2) AND (f.reservation_id IS NULL OR f.kind<>'exact')),0)
        +coalesce((SELECT sum(r.reserved_micros) FROM comparison_reservations r JOIN model_calls c ON c.id=r.model_call_id
          WHERE c.team_id=$1 AND r.month=$3::text::date AND ($2::uuid IS NULL OR c.user_id=$2)
            AND (c.outcome IS NULL OR c.cost_micros IS NULL OR c.input_tokens IS NULL OR c.output_tokens IS NULL)),0))::text,
        EXISTS(SELECT 1 FROM model_calls_accounted c WHERE c.team_id=$1 AND ($2::uuid IS NULL OR c.user_id=$2)
          AND (c.cost_micros IS NULL OR c.cost_micros<=0 OR c.input_tokens IS NULL OR c.output_tokens IS NULL)
          AND c.started_at>=($3::text::date::timestamp AT TIME ZONE 'UTC') AND c.started_at< (($3::text::date+interval '1 month') AT TIME ZONE 'UTC')
          AND NOT EXISTS(SELECT 1 FROM gateway_reservations r WHERE r.model_call_id=c.id)
          AND NOT EXISTS(SELECT 1 FROM comparison_reservations r WHERE r.model_call_id=c.id)
          AND NOT (c.outcome IS NOT DISTINCT FROM 'ok' AND c.finished_at IS NOT NULL AND c.cost_micros IS NULL
                   AND c.input_tokens IS NOT NULL AND c.output_tokens IS NOT NULL
                   AND c.finished_at <= coalesce((SELECT cutoff FROM gateway_unpriced_baselines b WHERE b.team_id=$1), '-infinity'::timestamptz)))",&[&team,&person,&month]).await?;
    let used = row
        .get::<_, String>(0)
        .parse::<i128>()
        .map_err(|_| Error::Internal("gateway cost subtotal overflow".into()))?;
    Ok((used, row.get(1)))
}
