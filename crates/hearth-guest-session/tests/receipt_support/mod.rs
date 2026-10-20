use hearth_guest_session::*;
use uuid::Uuid;
pub fn binding() -> LaunchBinding {
    let run = Uuid::new_v4();
    LaunchBinding {
        team: Uuid::new_v4(),
        person: Uuid::new_v4(),
        machine: Uuid::new_v4(),
        thread: Uuid::new_v4(),
        run,
        epoch: 1,
        uid: GuestUid::new(25000).unwrap(),
        login: "receiptfixture".into(),
        workspace: "/home/receiptfixture/project".into(),
        state_directory: format!("/home/receiptfixture/.local/state/hearth/{run}"),
        artifact: Artifact {
            name: "native-fixture".into(),
            sha256: "ab".repeat(32),
        },
        policy_sha256: "cd".repeat(32),
        model_route: "fixture-model".into(),
    }
}
pub fn handle(binding: &LaunchBinding) -> SessionHandle {
    binding.handle()
}
pub fn claims(binding: LaunchBinding) -> RootReceiptClaims {
    let handle = handle(&binding);
    RootReceiptClaims {
        version: 1,
        machine: binding.machine,
        boot_id: Uuid::new_v4(),
        binding,
        handle: handle.clone(),
        challenge: RootChallenge {
            nonce: "ef".repeat(32),
            issued_at: 100,
            expires_at: 130,
        },
        issued_at: 101,
        payload: RootReceiptPayload::Stopped {
            report: ExitReport {
                unit: format!("hearth-provider-test-{}-e1.service", handle.run().simple()),
                handle,
                status: Status::Stopped,
                local_exit: Some(0),
                stderr_bytes: 0,
                cleanup: CleanupReport {
                    cgroup_empty: true,
                    leader_reaped: true,
                    ipc_closed: true,
                },
            },
        },
    }
}
