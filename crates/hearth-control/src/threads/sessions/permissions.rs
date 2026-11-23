//! Durable native permission decisions; never Hearth executor proposals.
use super::*;
use hearth_acp_client::PermissionId;
use serde::Deserialize;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativePermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativePermissionRequest {
    pub request_id: PermissionId,
    pub call_id: String,
    pub title: String,
    pub tool_kind: String,
    pub tool_input: Value,
    pub options: Vec<NativePermissionOption>,
    pub deadline_unix: i64,
}
#[derive(Clone, Debug)]
pub struct NativePermissionReply {
    pub request_id: PermissionId,
    pub option_id: String,
}
impl NativePermissionRequest {
    fn validate(&self) -> Result<()> {
        let id_valid = match &self.request_id {
            PermissionId::Number(_) => true,
            PermissionId::String(id) => printable(id, 128),
        };
        let mut ids = std::collections::HashSet::new();
        if !id_valid
            || !printable(&self.call_id, 200)
            || !printable(&self.title, 512)
            || !matches!(
                self.tool_kind.as_str(),
                "read"
                    | "edit"
                    | "delete"
                    | "move"
                    | "search"
                    | "execute"
                    | "think"
                    | "fetch"
                    | "switch_mode"
                    | "other"
            )
            || self.options.len() != 2
            || self.options.iter().any(|o| {
                !printable(&o.option_id, 200)
                    || !printable(&o.name, 512)
                    || !ids.insert(o.option_id.as_str())
            })
            || self
                .options
                .iter()
                .filter(|o| o.kind == "allow_once")
                .count()
                != 1
            || self
                .options
                .iter()
                .filter(|o| o.kind == "reject_once")
                .count()
                != 1
            || self.deadline_unix <= now()
            || self.deadline_unix > now().saturating_add(60)
        {
            return Err(Error::Invalid(
                "native permission requires a bounded exact once-only request and fresh deadline"
                    .into(),
            ));
        }
        Ok(())
    }
}
impl ProviderSessions {
    pub async fn request_permission(
        &self,
        lease: &SessionLease,
        request: NativePermissionRequest,
    ) -> Result<Uuid> {
        let publisher = self.live_publisher()?;
        request.validate()?;
        let payload = serde_json::to_value(&request)?;
        let bytes = serde_json::to_vec(&payload)?;
        if bytes.len() > 65_536 {
            return Err(Error::Invalid(
                "native permission exceeds 65536 bytes".into(),
            ));
        }
        let digest = format!("sha256:{}", hex(&Sha256::digest(&bytes)));
        let native_id = serde_json::to_value(&request.request_id)?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        self.permission_generation(&tx, lease).await?;
        let session = self.session_row(&tx, lease).await?;
        let binding =
            ProviderBinding::decode(&session.get::<_, Value>("binding_snapshot").to_string())
                .map_err(|_| Error::Conflict("native permission binding is invalid".into()))?;
        if !binding
            .capabilities()
            .contains(Capability::PermissionRequests)
        {
            return Err(Error::Conflict(
                "native permission requests are not negotiated".into(),
            ));
        }
        let fresh:bool=tx.query_one("SELECT $1>extract(epoch FROM clock_timestamp())::bigint AND $1<=extract(epoch FROM clock_timestamp())::bigint+60",&[&request.deadline_unix]).await?.get(0);
        if !fresh {
            return Err(Error::Conflict("native permission deadline expired".into()));
        }
        if let Some(row)=tx.query_opt("SELECT id,request_digest,request_payload FROM provider_native_permissions WHERE session_id=$1 AND request_id=$2",&[&lease.scope.session,&native_id]).await? {
            if row.get::<_,String>(1)!=digest || row.get::<_,Value>(2)!=payload { return Err(Error::Conflict("native request ID was reused with different content".into())); }
            return Ok(row.get(0));
        }
        let count: i64 = tx
            .query_one(
                "SELECT count(*) FROM provider_native_permissions WHERE session_id=$1",
                &[&lease.scope.session],
            )
            .await?
            .get(0);
        if count >= 4096 {
            return Err(Error::Conflict(
                "native permission lifetime limit reached".into(),
            ));
        }
        let pending:i64=tx.query_one("SELECT count(*) FROM provider_native_permissions p LEFT JOIN provider_native_permission_decisions d ON d.permission_id=p.id LEFT JOIN provider_native_permission_invalidations x ON x.permission_id=p.id WHERE p.session_id=$1 AND d.permission_id IS NULL AND x.permission_id IS NULL AND p.deadline>clock_timestamp()", &[&lease.scope.session]).await?.get(0);
        if pending >= 8 {
            return Err(Error::Conflict(
                "native pending permission limit reached".into(),
            ));
        }
        let id = Uuid::new_v4();
        tx.execute("INSERT INTO provider_native_permissions(id,session_id,request_id,call_id,request_digest,request_payload,deadline) VALUES($1,$2,$3,$4,$5,$6,to_timestamp($7::double precision))",&[&id,&lease.scope.session,&native_id,&request.call_id,&digest,&payload,&(request.deadline_unix as f64)]).await?;
        let mut event_payload = payload;
        event_payload
            .as_object_mut()
            .expect("typed request object")
            .extend(
                permission_identity(lease, id, &request.call_id)
                    .as_object()
                    .expect("identity object")
                    .clone(),
            );
        event_payload["verification"] = json!("not_verified");
        event_payload["binding_digest"] = json!(lease.scope.binding_digest);
        let event = insert_event(
            &tx,
            lease.scope.thread,
            &Principal::System,
            "provider.permission.requested",
            event_payload,
        )
        .await?;
        tx.commit().await?;
        if let Some(p) = publisher {
            p.publish(lease.scope.thread, Live::Event(event));
        }
        Ok(id)
    }

    /// People decide persisted native requests; no executor or owner replacement runs here.
    pub async fn decide_permission<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        thread: Uuid,
        permission: Uuid,
        approve: bool,
    ) -> Result<()> {
        if approve {
            who.require_browser("Approving a provider permission")?;
        }
        let publisher = self.live_publisher()?;
        let actor = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people decide native permissions".into()))?;
        let c = self.pool.get().await?;
        let row=c.query_opt("SELECT t.team_id,t.machine_id,t.started_by FROM threads t JOIN provider_native_permissions p ON p.id=$2 JOIN provider_runtime_sessions s ON s.id=p.session_id AND s.thread_id=t.id WHERE t.id=$1",&[&thread,&permission]).await?.ok_or_else(||Error::NotFound("native permission is not recorded in this thread".into()))?;
        if row.get::<_, Uuid>(2) != actor {
            return Err(Error::Denied(
                "only the thread starter may decide native permissions".into(),
            ));
        }
        drop(c);
        control
            .require_on(
                who,
                if approve {
                    Action::ApproveTool
                } else {
                    Action::DenyTool
                },
                row.get(0),
                row.get(1),
            )
            .await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock(&tx, thread).await?;
        let (lease, request) = self.permission_lease(&tx, thread, permission).await?;
        let owner_store = Self {
            owner: lease.owner.clone(),
            ..self.clone()
        };
        owner_store.permission_generation(&tx, &lease).await?;
        require_permission_live(&tx, permission).await?;
        let option = request
            .options
            .iter()
            .find(|o| o.kind == if approve { "allow_once" } else { "reject_once" })
            .ok_or_else(|| {
                Error::Conflict("native permission has no supported once-only option".into())
            })?;
        let exists=tx.query_opt("SELECT permission_id FROM provider_native_permission_decisions WHERE permission_id=$1",&[&permission]).await?.is_some();
        if exists {
            return Err(Error::Conflict(
                "native permission already has its first decision".into(),
            ));
        }
        tx.execute("INSERT INTO provider_native_permission_decisions(permission_id,approved,option_id,decided_by) VALUES($1,$2,$3,$4)",&[&permission,&approve,&option.option_id,&actor]).await?;
        let mut payload = permission_identity(&lease, permission, &request.call_id);
        payload["decision"] = json!(if approve { "allow" } else { "deny" });
        payload["option_id"] = json!(option.option_id);
        payload["decided_by"] = json!(actor);
        let event = insert_event(&tx, thread, who, "provider.permission.decided", payload).await?;
        tx.commit().await?;
        if let Some(p) = publisher {
            p.publish(thread, Live::Event(event));
        }
        Ok(())
    }

    /// Only a live undecided request returns None; every returned reply owns its
    /// already committed one-shot delivery intent.
    pub async fn permission_reply_if_decided(
        &self,
        lease: &SessionLease,
        permission: Uuid,
    ) -> Result<Option<NativePermissionReply>> {
        self.permission_delivery(lease, permission).await
    }

    /// Commit delivery intent before returning an option. A lost reply is never replayed.
    pub async fn intend_permission_delivery(
        &self,
        lease: &SessionLease,
        permission: Uuid,
    ) -> Result<NativePermissionReply> {
        self.permission_delivery(lease, permission)
            .await?
            .ok_or_else(|| {
                Error::Conflict("native permission is still waiting for a person".into())
            })
    }

    async fn permission_delivery(
        &self,
        lease: &SessionLease,
        permission: Uuid,
    ) -> Result<Option<NativePermissionReply>> {
        let publisher = self.live_publisher()?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        self.permission_generation(&tx, lease).await?;
        let (recorded, request) = self
            .permission_lease(&tx, lease.scope.thread, permission)
            .await?;
        if recorded.scope != lease.scope || recorded.owner != lease.owner {
            return Err(Error::Conflict(
                "native permission belongs to a different generation".into(),
            ));
        }
        require_permission_live(&tx, permission).await?;
        let Some(decision) = tx.query_opt(
            "SELECT approved,option_id FROM provider_native_permission_decisions WHERE permission_id=$1",
            &[&permission],
        ).await? else { return Ok(None); };
        if tx.query_opt("SELECT permission_id FROM provider_native_permission_delivery_intents WHERE permission_id=$1",&[&permission]).await?.is_some() {return Err(Error::Conflict("native permission delivery is already intended; it must never be replayed".into()));}
        let option: String = decision.get(1);
        tx.execute("INSERT INTO provider_native_permission_delivery_intents(permission_id,owner) VALUES($1,$2)",&[&permission,&self.owner]).await?;
        let mut payload = permission_identity(lease, permission, &request.call_id);
        payload["decision"] = json!(if decision.get::<_, bool>(0) {
            "allow"
        } else {
            "deny"
        });
        payload["option_id"] = json!(option);
        let event = insert_event(
            &tx,
            lease.scope.thread,
            &Principal::System,
            "provider.permission.delivery_intended",
            payload,
        )
        .await?;
        tx.commit().await?;
        if let Some(p) = publisher {
            p.publish(lease.scope.thread, Live::Event(event));
        }
        Ok(Some(NativePermissionReply {
            request_id: request.request_id,
            option_id: option,
        }))
    }

    async fn permission_generation(
        &self,
        tx: &impl GenericClient,
        lease: &SessionLease,
    ) -> Result<()> {
        self.recheck(tx, lease).await?;
        if matches!(lease.scope.provider.as_str(), "codex" | "claude_agent")
            && tx
                .query_opt(
                    "SELECT session_id FROM provider_runtime_launches WHERE session_id=$1",
                    &[&lease.scope.session],
                )
                .await?
                .is_none()
        {
            return Err(Error::Conflict(
                "native permission requires the pinned launch identity".into(),
            ));
        }
        if requested_cancel(tx, lease.scope.thread).await?.is_some() {
            return Err(Error::Conflict(
                "native permission generation has a durable cancellation request".into(),
            ));
        }
        let spent:bool=tx.query_one("SELECT coalesce(token_budget IS NOT NULL AND tokens_used>=token_budget,false) FROM threads WHERE id=$1",&[&lease.scope.thread]).await?.get(0);
        if spent {
            return Err(Error::Conflict(
                "native permission generation exhausted its token budget".into(),
            ));
        }
        Ok(())
    }

    async fn permission_lease(
        &self,
        tx: &impl GenericClient,
        thread: Uuid,
        permission: Uuid,
    ) -> Result<(SessionLease, NativePermissionRequest)> {
        let row=tx.query_opt("SELECT s.*,p.request_payload FROM provider_runtime_sessions s JOIN provider_native_permissions p ON p.session_id=s.id WHERE p.id=$1 AND s.thread_id=$2 FOR UPDATE OF s",&[&permission,&thread]).await?.ok_or_else(||Error::NotFound("native permission is not recorded in this thread".into()))?;
        let request = serde_json::from_value(row.get("request_payload"))?;
        Ok((
            SessionLease {
                scope: scope_from_row(&row),
                owner: row.get("owner"),
            },
            request,
        ))
    }

    /// Authorized read model shared by HTTP/browser/CLI; decisions remain separate routes.
    pub async fn permissions<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        thread: Uuid,
    ) -> Result<Vec<Value>> {
        let c = self.pool.get().await?;
        let t = c
            .query_opt(
                "SELECT team_id,machine_id FROM threads WHERE id=$1",
                &[&thread],
            )
            .await?
            .ok_or_else(|| Error::NotFound("thread is not recorded".into()))?;
        drop(c);
        control
            .require_on(who, Action::ViewThread, t.get(0), t.get(1))
            .await?;
        let c = self.pool.get().await?;
        let rows=c.query("SELECT p.id,p.request_payload,s.id AS session,s.run_id,s.epoch,d.approved,d.option_id,d.decided_by,i.permission_id IS NOT NULL AS intended,x.reason AS invalidated, p.deadline>clock_timestamp() AND s.state='active' AND s.expires_at>clock_timestamp() AS live FROM provider_native_permissions p JOIN provider_runtime_sessions s ON s.id=p.session_id LEFT JOIN provider_native_permission_decisions d ON d.permission_id=p.id LEFT JOIN provider_native_permission_delivery_intents i ON i.permission_id=p.id LEFT JOIN provider_native_permission_invalidations x ON x.permission_id=p.id WHERE s.thread_id=$1 ORDER BY (d.permission_id IS NULL AND x.permission_id IS NULL AND p.deadline>clock_timestamp() AND s.state='active') DESC,p.created_at DESC,p.id DESC LIMIT 128",&[&thread]).await?;
        Ok(rows.into_iter().map(|r| json!({"permission_id":r.get::<_,Uuid>("id"),"session":r.get::<_,Uuid>("session"),"run":r.get::<_,Uuid>("run_id"),"epoch":r.get::<_,i64>("epoch"),"request":r.get::<_,Value>("request_payload"),"decision":r.get::<_,Option<bool>>("approved").map(|v|if v{"allow"}else{"deny"}),"option_id":r.get::<_,Option<String>>("option_id"),"decided_by":r.get::<_,Option<Uuid>>("decided_by"),"delivery_intended":r.get::<_,bool>("intended"),"invalidated_reason":r.get::<_,Option<String>>("invalidated"),"actionable":r.get::<_,bool>("live") && r.get::<_,Option<bool>>("approved").is_none() && r.get::<_,Option<String>>("invalidated").is_none()})).collect())
    }
}
async fn require_permission_live(tx: &impl GenericClient, permission: Uuid) -> Result<()> {
    let live:bool=tx.query_one("SELECT p.deadline>clock_timestamp() AND x.permission_id IS NULL FROM provider_native_permissions p LEFT JOIN provider_native_permission_invalidations x ON x.permission_id=p.id WHERE p.id=$1",&[&permission]).await?.get(0);
    if !live {
        return Err(Error::Conflict(
            "native permission expired or was invalidated".into(),
        ));
    }
    Ok(())
}
fn permission_identity(lease: &SessionLease, id: Uuid, call: &str) -> Value {
    json!({"permission_id":id,"session":lease.scope.session,"run":lease.scope.run,"epoch":lease.scope.epoch,"call_id":call})
}

pub(super) async fn invalidate_permissions(
    tx: &impl GenericClient,
    scope: &SessionScope,
    reason: &str,
) -> Result<Vec<StoredEvent>> {
    let rows=tx.query("INSERT INTO provider_native_permission_invalidations(permission_id,reason) SELECT p.id,$2 FROM provider_native_permissions p WHERE p.session_id=$1 ON CONFLICT(permission_id) DO NOTHING RETURNING permission_id",&[&scope.session,&reason]).await?;
    let mut events = Vec::new();
    for row in rows {
        let id: Uuid = row.get(0);
        let call: String = tx
            .query_one(
                "SELECT call_id FROM provider_native_permissions WHERE id=$1",
                &[&id],
            )
            .await?
            .get(0);
        events.push(insert_event(tx,scope.thread,&Principal::System,"provider.permission.invalidated",json!({"permission_id":id,"session":scope.session,"run":scope.run,"epoch":scope.epoch,"call_id":call,"reason":reason})).await?);
    }
    Ok(events)
}
