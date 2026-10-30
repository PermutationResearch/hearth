use crate::types::Record;
use crate::*;
use ed25519_dalek::VerifyingKey;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Root-service authority state only. The root launcher supplies authenticated peer UID and time.
pub struct Supervisor {
    machine: Uuid,
    key: VerifyingKey,
    artifacts: BTreeMap<String, String>,
    limits: Limits,
    records: BTreeMap<Uuid, Record>,
    last_now: u64,
}
impl Supervisor {
    /// Creates an empty authority state for a machine and its allowed artifacts.
    ///
    /// Returns an error if the machine, limits, or artifact allowlist is invalid.
    pub fn new(
        machine: Uuid,
        key: VerifyingKey,
        artifacts: Vec<Artifact>,
        limits: Limits,
    ) -> Result<Self, Error> {
        if machine.is_nil()
            || limits.max_bindings == 0
            || limits.max_bindings > 4096
            || limits.max_lease_seconds == 0
            || limits.max_lease_seconds > 300
            || limits.max_wire_bytes < 1024
            || limits.max_wire_bytes > 65536
        {
            return Err(Error::Invalid("supervisor configuration"));
        }
        let mut allowed = BTreeMap::new();
        for artifact in artifacts {
            validate_artifact(&artifact)?;
            if allowed.insert(artifact.name, artifact.sha256).is_some() {
                return Err(Error::Invalid("duplicate artifact"));
            }
        }
        if allowed.is_empty() {
            return Err(Error::Invalid("empty artifact allowlist"));
        }
        Ok(Self {
            machine,
            key,
            artifacts: allowed,
            limits,
            records: BTreeMap::new(),
            last_now: 0,
        })
    }
    /// Admits a signed first lease and returns its session handle.
    ///
    /// The authenticated peer must match the lease UID. A replacement run requires
    /// a higher epoch, the same scope, and proof that the previous run stopped.
    /// Returns an error for invalid authority, replay, capacity, or an unsafe replacement.
    pub fn admit(
        &mut self,
        peer_uid: u32,
        lease: &SignedLease,
        now: u64,
    ) -> Result<SessionHandle, Error> {
        self.verify(peer_uid, lease, now)?;
        self.observe_time(now)?;
        let claims = &lease.claims;
        if claims.sequence != 1 {
            return Err(Error::Replay);
        }
        if let Some(old) = self.records.get(&claims.binding.thread) {
            if claims.binding.epoch <= old.claims.binding.epoch {
                return Err(Error::StaleEpoch);
            }
            if old.status != Status::Stopped {
                return Err(Error::StopUnproven);
            }
            if !same_scope(&old.claims.binding, &claims.binding) {
                return Err(Error::ImmutableBinding);
            }
            if old.claims.binding.run == claims.binding.run {
                return Err(Error::Invalid("new run required"));
            }
        } else if self.records.len() >= self.limits.max_bindings {
            return Err(Error::Capacity);
        }
        let handle = handle(&claims.binding);
        self.records.insert(
            claims.binding.thread,
            Record {
                claims: claims.clone(),
                status: Status::Active,
            },
        );
        Ok(handle)
    }
    /// Replaces an active session's lease with a later signed lease for the same binding.
    ///
    /// Returns an error for invalid authority, an inactive or expired session, or a
    /// replayed renewal. If a valid renewal arrives after the existing lease has
    /// expired, the active session transitions to stopping.
    pub fn renew(
        &mut self,
        peer_uid: u32,
        handle: &SessionHandle,
        lease: &SignedLease,
        now: u64,
    ) -> Result<(), Error> {
        self.verify(peer_uid, lease, now)?;
        self.observe_time(now)?;
        let record = self.record_mut(handle)?;
        if record.claims.binding != lease.claims.binding {
            return Err(Error::ImmutableBinding);
        }
        if record.status != Status::Active {
            return Err(Error::NotActive);
        }
        if now >= record.claims.expires_at {
            record.status = Status::Stopping(StopReason::LeaseExpired);
            return Err(Error::Expired);
        }
        if lease.claims.sequence <= record.claims.sequence
            || lease.claims.expires_at <= record.claims.expires_at
            || lease.claims.issued_at < record.claims.issued_at
        {
            return Err(Error::Replay);
        }
        record.claims = lease.claims.clone();
        Ok(())
    }
    /// Checks the peer and current lease before authorizing an active session.
    ///
    /// Returns an error for a wrong peer, inactive session, or expired lease; an
    /// expired active session transitions to stopping.
    pub fn authorize(
        &mut self,
        peer_uid: u32,
        handle: &SessionHandle,
        now: u64,
    ) -> Result<(), Error> {
        self.observe_time(now)?;
        let record = self.record_mut(handle)?;
        if peer_uid != record.claims.binding.uid.get() {
            return Err(Error::WrongPeer);
        }
        if record.status != Status::Active {
            return Err(Error::NotActive);
        }
        if now >= record.claims.expires_at {
            record.status = Status::Stopping(StopReason::LeaseExpired);
            return Err(Error::Expired);
        }
        Ok(())
    }
    /// Records cancellation for a session owned by the authenticated peer.
    ///
    /// Returns an error if the peer does not own the session or the handle is invalid.
    pub fn cancel(
        &mut self,
        peer_uid: u32,
        handle: &SessionHandle,
    ) -> Result<StopDirective, Error> {
        if self.record(handle)?.claims.binding.uid.get() != peer_uid {
            return Err(Error::WrongPeer);
        }
        self.request_stop(handle, StopReason::Cancelled)
    }
    /// Trusted root-management operation. Persist stop intent before signalling owned processes.
    pub fn request_stop(
        &mut self,
        handle: &SessionHandle,
        reason: StopReason,
    ) -> Result<StopDirective, Error> {
        let record = self.record_mut(handle)?;
        let reason = match &record.status {
            Status::Stopped => return Err(Error::NotActive),
            Status::Stopping(reason) => reason.clone(),
            _ => {
                record.status = Status::Stopping(reason.clone());
                reason
            }
        };
        Ok(StopDirective {
            handle: handle.clone(),
            reason,
        })
    }
    /// The actual root launcher must call this independently of any blocked ACP prompt.
    pub fn expire(&mut self, now: u64) -> Result<Vec<StopDirective>, Error> {
        self.observe_time(now)?;
        let mut stops = Vec::new();
        for record in self.records.values_mut() {
            if record.status == Status::Active && now >= record.claims.expires_at {
                record.status = Status::Stopping(StopReason::LeaseExpired);
                stops.push(StopDirective {
                    handle: handle(&record.claims.binding),
                    reason: StopReason::LeaseExpired,
                });
            }
        }
        Ok(stops)
    }
    /// Accept only root-observed cgroup/reap/IPC evidence, never an adapter's acknowledgement.
    pub fn acknowledge_stopped(
        &mut self,
        handle: &SessionHandle,
        proof: CleanupReport,
    ) -> Result<Status, Error> {
        let record = self.record_mut(handle)?;
        if record.status == Status::Active {
            return Err(Error::StopUnproven);
        }
        record.status = if proof.cgroup_empty && proof.leader_reaped && proof.ipc_closed {
            Status::Stopped
        } else {
            Status::CleanupUncertain
        };
        Ok(record.status.clone())
    }
    /// Returns the recorded status for the exact session handle.
    ///
    /// Returns an error when the session is unknown or the handle is stale.
    pub fn status(&self, handle: &SessionHandle) -> Result<Status, Error> {
        Ok(self.record(handle)?.status.clone())
    }
    /// Captures authority records and the last observed time for later reconciliation.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            records: self.records.values().cloned().collect(),
            last_now: self.last_now,
        }
    }
    /// Restoring evidence never revives execution. Reconcile old processes before any new run.
    pub fn restore(
        machine: Uuid,
        key: VerifyingKey,
        artifacts: Vec<Artifact>,
        limits: Limits,
        snapshot: Snapshot,
    ) -> Result<Self, Error> {
        let mut service = Self::new(machine, key, artifacts, limits)?;
        if snapshot.records.len() > service.limits.max_bindings {
            return Err(Error::Capacity);
        }
        for mut record in snapshot.records {
            service.validate(&record.claims)?;
            if record.status != Status::Stopped {
                record.status = Status::CleanupUncertain;
            }
            if service
                .records
                .insert(record.claims.binding.thread, record)
                .is_some()
            {
                return Err(Error::Invalid("duplicate snapshot thread"));
            }
        }
        service.last_now = snapshot.last_now;
        Ok(service)
    }
    fn record(&self, handle: &SessionHandle) -> Result<&Record, Error> {
        let record = self
            .records
            .get(&handle.thread)
            .ok_or(Error::UnknownSession)?;
        if &crate::supervisor::handle(&record.claims.binding) != handle {
            return Err(Error::StaleEpoch);
        }
        Ok(record)
    }
    fn record_mut(&mut self, handle: &SessionHandle) -> Result<&mut Record, Error> {
        self.record(handle)?;
        Ok(self
            .records
            .get_mut(&handle.thread)
            .expect("record checked"))
    }
    fn observe_time(&mut self, now: u64) -> Result<(), Error> {
        if now < self.last_now {
            return Err(Error::ClockRegression);
        }
        self.last_now = now;
        Ok(())
    }
    pub(crate) fn verify(&self, peer_uid: u32, lease: &SignedLease, now: u64) -> Result<(), Error> {
        self.validate(&lease.claims)?;
        if lease.signature.len() != 128 {
            return Err(Error::Signature);
        }
        if serde_json::to_vec(lease)
            .map_err(|_| Error::Invalid("lease document"))?
            .len()
            > self.limits.max_wire_bytes
        {
            return Err(Error::Invalid("lease wire bytes"));
        }
        lease.verify_signature(&self.key)?;
        if peer_uid != lease.claims.binding.uid.get() {
            return Err(Error::WrongPeer);
        }
        if lease.claims.issued_at > now {
            return Err(Error::Future);
        }
        if lease.claims.expires_at <= now {
            return Err(Error::Expired);
        }
        Ok(())
    }
    fn validate(&self, claims: &LeaseClaims) -> Result<(), Error> {
        if claims.version != 1
            || claims.sequence == 0
            || claims.issued_at >= claims.expires_at
            || claims.expires_at - claims.issued_at > self.limits.max_lease_seconds
        {
            return Err(Error::Invalid("short lease required"));
        }
        let b = &claims.binding;
        if b.epoch == 0
            || [b.team, b.person, b.machine, b.thread, b.run]
                .iter()
                .any(Uuid::is_nil)
        {
            return Err(Error::Invalid("binding identity"));
        }
        if b.machine != self.machine {
            return Err(Error::WrongMachine);
        }
        validate_artifact(&b.artifact)?;
        if self.artifacts.get(&b.artifact.name) != Some(&b.artifact.sha256) {
            return Err(Error::UntrustedArtifact);
        }
        if b.model_route.is_empty()
            || b.model_route.len() > 128
            || !b
                .model_route
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(&c))
        {
            return Err(Error::Invalid("managed model route"));
        }
        if !digest(&b.policy_sha256) {
            return Err(Error::Invalid("policy digest"));
        }
        if b.login == "root"
            || b.login.is_empty()
            || b.login.len() > 32
            || !b.login.as_bytes()[0].is_ascii_lowercase()
            || !b
                .login
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
        {
            return Err(Error::Invalid("person login"));
        }
        let home = format!("/home/{}", b.login);
        if !normal_path(&b.workspace) || !b.workspace.starts_with(&format!("{home}/")) {
            return Err(Error::Invalid("workspace scope"));
        }
        if b.state_directory != format!("{home}/.local/state/hearth/{}", b.run) {
            return Err(Error::Invalid("state directory scope"));
        }
        Ok(())
    }
}
fn handle(binding: &LaunchBinding) -> SessionHandle {
    SessionHandle {
        thread: binding.thread,
        run: binding.run,
        epoch: binding.epoch,
    }
}
fn same_scope(a: &LaunchBinding, b: &LaunchBinding) -> bool {
    let mut old = a.clone();
    old.run = b.run;
    old.epoch = b.epoch;
    old.state_directory = b.state_directory.clone();
    old == *b
}
fn normal_path(path: &str) -> bool {
    path.len() <= 4096
        && path.starts_with('/')
        && !path.bytes().any(|b| b < 32 || b == 127)
        && path
            .split('/')
            .skip(1)
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn validate_artifact(artifact: &Artifact) -> Result<(), Error> {
    if artifact.name.is_empty()
        || artifact.name.len() > 64
        || !artifact
            .name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
        || !digest(&artifact.sha256)
    {
        return Err(Error::Invalid("artifact identity"));
    }
    Ok(())
}
