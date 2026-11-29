//! Shared transaction boundary for accounting and verified JWT admission.
use super::*;
use crate::db::GenericClient;
use crate::people;
use crate::threads::SessionScope;
use hearth_provider_registry::ProviderBinding;

pub(super) async fn lock_threads(client: &impl GenericClient, thread: Uuid) -> Result<()> {
    client.query("WITH RECURSIVE chain AS (
        SELECT id,parent_thread_id FROM threads WHERE id=$1 UNION ALL
        SELECT t.id,t.parent_thread_id FROM threads t JOIN chain c ON t.id=c.parent_thread_id)
        SELECT t.id FROM threads t JOIN chain c ON c.id=t.id ORDER BY t.depth DESC,t.id FOR UPDATE OF t", &[&thread]).await?;
    Ok(())
}
/// All execution and authority rows are already locked by the caller. Time
/// must be sampled separately after those locks, because their waits can outlive a lease.
async fn require_live_lease(client: &impl GenericClient, session: Uuid) -> Result<()> {
    let live: bool = client
        .query_one(
            "SELECT coalesce(clock_timestamp()<LEAST(s.expires_at,t.lease_expires_at),false)
        FROM provider_runtime_sessions s JOIN threads t ON t.id=s.thread_id WHERE s.id=$1",
            &[&session],
        )
        .await?
        .get(0);
    if !live {
        return Err(Error::Denied(
            "gateway execution authority expired while acquiring locks".into(),
        ));
    }
    Ok(())
}
impl GatewayAccounting {
    pub async fn authorize_scope(
        &self,
        lease: &SessionLease,
        ingress: Uuid,
    ) -> Result<AccountingScope> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let scope = self.authorize_scope_in(&tx, lease, ingress).await?;
        tx.commit().await?;
        Ok(scope)
    }
    pub async fn revalidate_scope(&self, scope: &AccountingScope) -> Result<()> {
        self.require_owner().await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        self.revalidate_in(&tx, scope).await?;
        tx.commit().await?;
        Ok(())
    }
    pub(crate) async fn authorize_scope_in(
        &self,
        client: &impl GenericClient,
        lease: &SessionLease,
        ingress: Uuid,
    ) -> Result<AccountingScope> {
        let scope = self
            .authorize_verified_session_in(client, lease.scope().session, ingress)
            .await?;
        let recorded_owner: String = client
            .query_one(
                "SELECT owner FROM provider_runtime_sessions WHERE id=$1",
                &[&lease.scope().session],
            )
            .await?
            .get(0);
        if scope.scope() != lease.scope() || recorded_owner != lease.owner() {
            return Err(Error::Denied("gateway lease scope changed".into()));
        }
        Ok(scope)
    }
    /// Only the sibling grant verifier may enter here after signature/audience
    /// verification. Derive identity from locked records, never supplied claims.
    pub(crate) async fn authorize_verified_session_in(
        &self,
        client: &impl GenericClient,
        session: Uuid,
        ingress: Uuid,
    ) -> Result<AccountingScope> {
        let thread: Uuid = client
            .query_opt(
                "SELECT thread_id FROM provider_runtime_sessions WHERE id=$1",
                &[&session],
            )
            .await?
            .ok_or_else(|| Error::Denied("gateway session does not exist".into()))?
            .get(0);
        lock_threads(client, thread).await?;
        let s=client.query_one("SELECT owner,expires_at,team_id,machine_id,person_id,provider,model_route,workspace,login,uid,binding_snapshot,binding_digest,run_id,run_seq,epoch,state='active' AND expires_at>clock_timestamp() AS live FROM provider_runtime_sessions WHERE id=$1 FOR UPDATE",&[&session]).await?;
        let run_owner: String = s.get("owner");
        let t=client.query_opt("SELECT t.team_id,t.machine_id,t.started_by,t.provider,t.model,t.workdir,t.provider_binding,t.requires_workspace_migration,t.requires_verify_review,u.unix_name,u.unix_uid,m.team_id AS machine_team,m.state AS machine_state,
            coalesce(t.state='running' AND t.lease_owner=$2 AND t.lease_expires_at>clock_timestamp(),false) AS parent_live,
            floor(extract(epoch FROM LEAST(t.lease_expires_at,$3::timestamptz)))::bigint AS expires
            FROM threads t JOIN users u ON u.id=t.started_by JOIN machines m ON m.id=t.machine_id WHERE t.id=$1",
            &[&thread,&run_owner,&s.get::<_,std::time::SystemTime>("expires_at")]).await?
            .ok_or_else(||Error::Denied("gateway parent or machine no longer exists".into()))?;
        let team: Uuid = s.get("team_id");
        let machine: Uuid = s.get("machine_id");
        let person: Uuid = s.get("person_id");
        if ingress != machine
            || !s.get::<_, bool>("live")
            || !t.get::<_, bool>("parent_live")
            || t.get::<_, bool>("requires_workspace_migration")
            || t.get::<_, bool>("requires_verify_review")
            || t.get::<_, Uuid>("team_id") != team
            || t.get::<_, Uuid>("machine_id") != machine
            || t.get::<_, Uuid>("started_by") != person
            || t.get::<_, Uuid>("machine_team") != team
            || t.get::<_, String>("machine_state") != "running"
            || t.get::<_, String>("provider") != s.get::<_, String>("provider")
            || t.get::<_, String>("model") != s.get::<_, String>("model_route")
            || t.get::<_, String>("workdir") != s.get::<_, String>("workspace")
            || t.get::<_, Option<String>>("unix_name").as_deref()
                != Some(s.get::<_, String>("login").as_str())
            || t.get::<_, Option<i32>>("unix_uid") != Some(s.get("uid"))
        {
            return Err(Error::Denied(
                "gateway session is stale or does not match current Hearth authority".into(),
            ));
        }
        let binding: Value = t.get("provider_binding");
        let decoded = ProviderBinding::decode(&binding.to_string())
            .map_err(|_| Error::Denied("gateway provider binding is invalid".into()))?;
        if binding != s.get::<_, Value>("binding_snapshot")
            || decoded.digest() != s.get::<_, String>("binding_digest")
            || decoded.provider().as_str() != s.get::<_, String>("provider")
            || decoded.model_route() != s.get::<_, String>("model_route")
        {
            return Err(Error::Denied("gateway provider binding changed".into()));
        }
        client
            .query_opt(
                "SELECT role FROM team_members WHERE team_id=$1 AND user_id=$2 FOR SHARE",
                &[&team, &person],
            )
            .await?
            .ok_or_else(|| Error::Denied("gateway person is no longer a team member".into()))?;
        client
            .query_opt(
                "SELECT role FROM machine_grants WHERE machine_id=$1 AND user_id=$2 FOR SHARE",
                &[&machine, &person],
            )
            .await?
            .ok_or_else(|| Error::Denied("gateway machine grant was revoked".into()))?;
        if client
            .query_opt(
                &format!("SELECT 1 FROM ({}) a WHERE user_id=$3", people::ALLOWED_SQL),
                &[&team, &machine, &person],
            )
            .await?
            .is_none()
        {
            return Err(Error::Denied(
                "gateway person may not execute on this machine".into(),
            ));
        }
        let account=client.query_opt("SELECT last_written_at IS NOT NULL AND locked_at IS NULL AS live FROM machine_accounts WHERE machine_id=$1 AND user_id=$2 FOR SHARE",&[&machine,&person]).await?
            .ok_or_else(||Error::Denied("gateway person has no installed guest account".into()))?;
        if !account.get::<_, bool>(0) || !(2000..=59999).contains(&s.get::<_, i32>("uid")) {
            return Err(Error::Denied("gateway guest account is unavailable".into()));
        }
        let current:Option<i64>=client.query_one("SELECT max(seq) FROM thread_events WHERE thread_id=$1 AND kind='turn.started'
            AND seq>(SELECT max(seq) FROM thread_events WHERE thread_id=$1 AND kind='user.message'
                AND seq>coalesce((SELECT max(seq) FROM thread_events WHERE thread_id=$1 AND kind IN ('turn.completed','turn.failed','turn.cancelled','turn.stopped')),0))",&[&thread]).await?.get(0);
        if current != Some(s.get("run_seq")) {
            return Err(Error::Denied("gateway run is no longer current".into()));
        }
        require_live_lease(client, session).await?;
        Ok(AccountingScope {
            scope: SessionScope {
                thread,
                team,
                machine,
                person,
                login: s.get("login"),
                uid: s.get("uid"),
                workspace: s.get("workspace"),
                provider: s.get("provider"),
                model_route: s.get("model_route"),
                binding_digest: s.get("binding_digest"),
                session,
                run: s.get("run_id"),
                run_seq: s.get("run_seq"),
                epoch: s.get("epoch"),
            },
            ingress_machine: ingress,
            model_api: decoded.model_api(),
            expires_at_unix: t.get("expires"),
            grant: None,
        })
    }
    pub(super) async fn revalidate_in(
        &self,
        client: &impl GenericClient,
        scope: &AccountingScope,
    ) -> Result<()> {
        let current = self
            .authorize_verified_session_in(client, scope.scope.session, scope.ingress_machine)
            .await?;
        if current.scope != scope.scope || current.model_api != scope.model_api {
            return Err(Error::Denied("gateway scope was superseded".into()));
        }
        if let Some(proof) = &scope.grant {
            // The grant's SHARE lock, through native_gateway_grant_lock (migration 49).
            let row=client.query_opt("SELECT session_id,claims_digest,floor(extract(epoch FROM expires_at))::bigint AS expiry
                FROM native_gateway_grant_lock($1, false)",&[&proof.jti]).await?
                .ok_or_else(||Error::Denied("gateway grant is not recorded".into()))?;
            if row.get::<_, Uuid>("session_id") != scope.scope.session
                || row.get::<_, String>("claims_digest") != proof.claims_digest
                || row.get::<_, i64>("expiry") != proof.expires_at_unix
                || client
                    .query_opt(
                        "SELECT 1 FROM native_gateway_grant_revocations WHERE jti=$1",
                        &[&proof.jti],
                    )
                    .await?
                    .is_some()
            {
                return Err(Error::Denied("gateway grant is expired or revoked".into()));
            }
            // The grant SHARE lock can itself wait past either deadline.
            let live: bool = client
                .query_one(
                    "SELECT issued_at<=clock_timestamp() AND expires_at>clock_timestamp()
                FROM native_gateway_grants WHERE jti=$1",
                    &[&proof.jti],
                )
                .await?
                .get(0);
            if !live {
                return Err(Error::Denied(
                    "gateway grant expired while acquiring locks".into(),
                ));
            }
            require_live_lease(client, scope.scope.session).await?;
        }
        Ok(())
    }
}
