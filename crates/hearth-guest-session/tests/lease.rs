use ed25519_dalek::SigningKey;
use hearth_guest_session::*;
use uuid::Uuid;
fn key() -> SigningKey {
    SigningKey::from_bytes(&[42; 32])
}
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}
fn artifact() -> Artifact {
    Artifact {
        name: "hearth-synthetic".into(),
        sha256: "ab".repeat(32),
    }
}
fn claims() -> LeaseClaims {
    LeaseClaims {
        version: 1,
        issued_at: 100,
        expires_at: 130,
        sequence: 1,
        binding: LaunchBinding {
            team: id(1),
            person: id(2),
            machine: id(3),
            thread: id(4),
            run: id(5),
            epoch: 1,
            uid: GuestUid::new(2000).unwrap(),
            login: "alice".into(),
            workspace: "/home/alice/project".into(),
            state_directory: format!("/home/alice/.local/state/hearth/{}", id(5)),
            artifact: artifact(),
            policy_sha256: "cd".repeat(32),
            model_route: "synthetic-route".into(),
        },
    }
}
fn signed(claims: LeaseClaims) -> SignedLease {
    SignedLease::sign(claims, &key()).unwrap()
}
fn supervisor() -> Supervisor {
    Supervisor::new(
        id(3),
        key().verifying_key(),
        vec![artifact()],
        Limits::default(),
    )
    .unwrap()
}
fn clean() -> CleanupReport {
    CleanupReport {
        cgroup_empty: true,
        leader_reaped: true,
        ipc_closed: true,
    }
}
fn next(mut c: LeaseClaims) -> LeaseClaims {
    c.binding.epoch += 1;
    c.binding.run = id(6);
    c.binding.state_directory = format!("/home/alice/.local/state/hearth/{}", id(6));
    c
}

#[test]
fn admits_and_renews_exact_identity_and_binding() {
    let mut s = supervisor();
    let c = claims();
    let handle = s
        .admit(2000, &signed(c.clone()), 101)
        .expect("valid signed guest lease admitted");
    s.authorize(2000, &handle, 102).unwrap();
    let mut renewed = c;
    renewed.sequence = 2;
    renewed.issued_at = 110;
    renewed.expires_at = 140;
    s.renew(2000, &handle, &signed(renewed), 110).unwrap();
    s.authorize(2000, &handle, 139).unwrap();
    assert_eq!(s.status(&handle).unwrap(), Status::Active);
}
#[test]
fn signature_and_observed_peer_identity_are_required() {
    let mut s = supervisor();
    let mut bad = signed(claims());
    bad.claims.binding.person = id(9);
    assert_eq!(s.admit(2000, &bad, 101), Err(Error::Signature));
    assert_eq!(s.admit(2001, &signed(claims()), 101), Err(Error::WrongPeer));
    assert!(GuestUid::new(0).is_err());
}
#[test]
fn workspace_and_machine_scope_are_bounded() {
    for workspace in [
        "/etc",
        "/home/alice/../bob",
        "/home/alice/project/.",
        "/home/alice//project",
        "relative",
    ] {
        let mut c = claims();
        c.binding.workspace = workspace.into();
        assert!(
            matches!(
                supervisor().admit(2000, &signed(c), 101),
                Err(Error::Invalid(_))
            ),
            "{workspace}"
        );
    }
    let mut c = claims();
    c.binding.machine = id(99);
    assert_eq!(
        supervisor().admit(2000, &signed(c), 101),
        Err(Error::WrongMachine)
    );
    let mut c = claims();
    c.binding.artifact.sha256 = "ef".repeat(32);
    assert_eq!(
        supervisor().admit(2000, &signed(c), 101),
        Err(Error::UntrustedArtifact)
    );
}
#[test]
fn renewal_cannot_change_workspace_or_policy() {
    let mut s = supervisor();
    let c = claims();
    let handle = s.admit(2000, &signed(c.clone()), 101).unwrap();
    for change in ["workspace", "policy", "route"] {
        let mut changed = c.clone();
        changed.sequence = 2;
        changed.issued_at = 102;
        if change == "workspace" {
            changed.binding.workspace = "/home/alice/other".into();
        } else if change == "route" {
            changed.binding.model_route = "other-route".into();
        } else {
            changed.binding.policy_sha256 = "ef".repeat(32);
        }
        assert_eq!(
            s.renew(2000, &handle, &signed(changed), 102),
            Err(Error::ImmutableBinding)
        );
    }
}
#[test]
fn expiry_denies_execution_and_requires_root_observed_cleanup() {
    let mut s = supervisor();
    let c = claims();
    let handle = s.admit(2000, &signed(c.clone()), 101).unwrap();
    assert_eq!(s.authorize(2000, &handle, 130), Err(Error::Expired));
    let mut replacement = next(c);
    replacement.issued_at = 130;
    replacement.expires_at = 160;
    assert_eq!(
        s.admit(2000, &signed(replacement.clone()), 130),
        Err(Error::StopUnproven)
    );
    assert_eq!(
        s.acknowledge_stopped(
            &handle,
            CleanupReport {
                cgroup_empty: false,
                ..clean()
            }
        )
        .unwrap(),
        Status::CleanupUncertain
    );
    assert_eq!(
        s.admit(2000, &signed(replacement), 130),
        Err(Error::StopUnproven)
    );
    assert_eq!(
        s.acknowledge_stopped(&handle, clean()).unwrap(),
        Status::Stopped
    );
}
#[test]
fn new_epochs_wait_for_cleanup_and_fence_old_handles() {
    let mut s = supervisor();
    let c = claims();
    let handle = s.admit(2000, &signed(c.clone()), 101).unwrap();
    s.cancel(2000, &handle).unwrap();
    assert_eq!(s.authorize(2000, &handle, 102), Err(Error::NotActive));
    assert_eq!(
        s.admit(2000, &signed(next(c.clone())), 102),
        Err(Error::StopUnproven)
    );
    s.acknowledge_stopped(&handle, clean()).unwrap();
    let newer = s.admit(2000, &signed(next(c.clone())), 102).unwrap();
    assert_eq!(newer.epoch(), 2);
    assert_eq!(s.authorize(2000, &handle, 102), Err(Error::StaleEpoch));
    assert_eq!(s.admit(2000, &signed(c), 102), Err(Error::StaleEpoch));
}
#[test]
fn replayed_and_overlong_leases_are_rejected() {
    let mut s = supervisor();
    let c = claims();
    let handle = s.admit(2000, &signed(c.clone()), 101).unwrap();
    assert_eq!(s.renew(2000, &handle, &signed(c), 102), Err(Error::Replay));
    let mut c = claims();
    c.expires_at = 161;
    assert!(matches!(
        supervisor().admit(2000, &signed(c), 101),
        Err(Error::Invalid(_))
    ));
}
#[test]
fn restore_never_implicitly_resumes_an_active_process() {
    let mut s = supervisor();
    let c = claims();
    let handle = s.admit(2000, &signed(c.clone()), 101).unwrap();
    let snapshot = s.snapshot();
    let mut restored = Supervisor::restore(
        id(3),
        key().verifying_key(),
        vec![artifact()],
        Limits::default(),
        snapshot,
    )
    .unwrap();
    assert_eq!(restored.status(&handle).unwrap(), Status::CleanupUncertain);
    assert_eq!(
        restored.authorize(2000, &handle, 102),
        Err(Error::NotActive)
    );
    restored.acknowledge_stopped(&handle, clean()).unwrap();
    assert_eq!(
        restored.admit(2000, &signed(c), 102),
        Err(Error::StaleEpoch)
    );
}

#[test]
fn raw_json_signatures_cannot_cross_the_lease_domain() {
    use ed25519_dalek::Signer;
    let c = claims();
    let signature = key()
        .sign(&serde_json::to_vec(&c).unwrap())
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        supervisor().admit(
            2000,
            &SignedLease {
                claims: c,
                signature
            },
            101
        ),
        Err(Error::Signature)
    );
}
#[test]
fn future_and_expired_leases_never_admit() {
    assert_eq!(
        supervisor().admit(2000, &signed(claims()), 99),
        Err(Error::Future)
    );
    assert_eq!(
        supervisor().admit(2000, &signed(claims()), 130),
        Err(Error::Expired)
    );
}
#[test]
fn watchdog_expiry_requests_stop_without_prompt_activity() {
    let mut s = supervisor();
    let handle = s.admit(2000, &signed(claims()), 101).unwrap();
    let stops = s.expire(130).unwrap();
    assert_eq!(
        stops,
        vec![StopDirective {
            handle: handle.clone(),
            reason: StopReason::LeaseExpired
        }]
    );
    assert_eq!(
        s.status(&handle).unwrap(),
        Status::Stopping(StopReason::LeaseExpired)
    );
    assert_eq!(s.authorize(2000, &handle, 130), Err(Error::NotActive));
}

#[test]
fn expired_active_lease_cannot_be_revived_by_a_fresh_signed_renewal() {
    let mut s = supervisor();
    let c = claims();
    let handle = s.admit(2000, &signed(c.clone()), 101).unwrap();
    let mut renewed = c;
    renewed.sequence = 2;
    renewed.issued_at = 130;
    renewed.expires_at = 160;
    assert_eq!(
        s.renew(2000, &handle, &signed(renewed), 130),
        Err(Error::Expired)
    );
    assert_eq!(
        s.status(&handle).unwrap(),
        Status::Stopping(StopReason::LeaseExpired)
    );
    assert_eq!(s.authorize(2000, &handle, 130), Err(Error::NotActive));
}
