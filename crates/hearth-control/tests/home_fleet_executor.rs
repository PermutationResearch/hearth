//! Integration commands use the coordinator's authorized home-machine path.
use crate::common;
use common::agent::world;
use hearth_control::fleet::integration::IntegrationExecutor;
use hearth_control::threads::HomeIntegrationExecutor;
use hearth_testmodel::Reply;
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn an_idle_coordinator_executes_bash_with_binary_input_under_its_machine_identity() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("coordinate", json!({"mode":"auto"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let id: Uuid = id.parse().unwrap();
    let executor = HomeIntegrationExecutor::new(w.h.app.threads.clone(), id);
    let output = executor
        .execute_with_input("cat", b"bundle\0bytes\n".to_vec(), Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(output.stdout, b"bundle\0bytes\n");
    let output = executor
        .execute(
            "[[ -n ${BASH_VERSION:-} ]] && printf bash",
            Duration::from_secs(10),
        )
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(output.stdout, b"bash");
    let c = w.h.db.connect().await;
    let certificates: i64 = c
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
            &[&format!("%thread={id}%")],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        certificates, 2,
        "each home integration call needs admitted machine identity"
    );
    w.h.app.threads.crash_for_tests().await;
}
#[tokio::test]
async fn an_interrupted_home_command_returns_uncertainty_instead_of_success() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("coordinate", json!({"mode":"auto"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let executor = HomeIntegrationExecutor::new(w.h.app.threads.clone(), id.parse().unwrap());
    let err = executor
        .execute("sleep 10", Duration::from_millis(50))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("uncertain"), "{err}");
    w.h.app.threads.crash_for_tests().await;
}

#[tokio::test]
async fn fleet_cancellation_stops_an_admitted_home_command_before_later_effects() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("coordinate", json!({"mode":"auto"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let executor = HomeIntegrationExecutor::new(w.h.app.threads.clone(), id.parse().unwrap());
    let ready = w.sshd.work().join("integration-ready");
    let late = w.sshd.work().join("integration-late");
    let (signal, cancelled) = tokio::sync::watch::channel(false);
    let command = executor.execute_with_cancellation(
        "touch integration-ready; sleep 2; touch integration-late",
        Vec::new(),
        Duration::from_secs(10),
        cancelled,
    );
    tokio::pin!(command);
    let joined = async {
        tokio::join!(&mut command, async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            signal.send(true).unwrap();
        },)
    };
    let completion = tokio::time::timeout(Duration::from_secs(3), joined).await;
    // Even a broken cancellation path stays owned until its SSH call returns.
    let (result, in_time) = match completion {
        Ok((result, ())) => (result, true),
        Err(_) => {
            let _ = signal.send(true);
            (command.await, false)
        }
    };
    w.h.app.threads.crash_for_tests().await;
    assert!(
        in_time,
        "fleet cancellation did not join the admitted command within three seconds"
    );
    assert!(
        result.is_err(),
        "cancelled home integration was reported as success"
    );
    assert!(
        !late.exists(),
        "home integration continued to a later effect after fleet cancellation"
    );
}

#[tokio::test]
async fn an_already_cancelled_home_call_closes_admission_without_dispatching() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("coordinate", json!({"mode":"auto"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let executor = HomeIntegrationExecutor::new(w.h.app.threads.clone(), id.parse().unwrap());
    let (_signal, cancel) = tokio::sync::watch::channel(true);
    let result = executor
        .execute_with_cancellation(
            "touch pre-cancelled-integration",
            Vec::new(),
            Duration::from_secs(10),
            cancel,
        )
        .await;
    let dispatched = w.sshd.work().join("pre-cancelled-integration").exists();
    w.h.app.threads.crash_for_tests().await;
    assert!(
        result.is_err(),
        "an already cancelled home call was dispatched"
    );
    assert!(
        !dispatched,
        "cancellation was checked after the command's effect"
    );
}

#[tokio::test]
async fn home_integration_resolves_bash_from_the_canonical_environment() {
    use std::os::unix::fs::PermissionsExt;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let bin = w.sshd.work().join("canonical-bin");
    std::fs::create_dir(&bin).unwrap();
    let bash = bin.join("bash");
    std::fs::write(
        &bash,
        "#!/bin/sh\nexport HEARTH_QUALIFICATION_PATH_BASH=selected\nexec /bin/bash \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&bash, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Set PATH after the login shell starts; shell startup can replace SetEnv.
    let session = w.sshd.work().join("canonical-session");
    std::fs::write(
        &session,
        format!(
            "#!/bin/sh\nexport PATH={}:{}\nexec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
            bin.display(),
            "/usr/bin:/bin"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&session, std::fs::Permissions::from_mode(0o700)).unwrap();
    w.sshd
        .add_config(&format!("ForceCommand {}", session.display()));
    let id = w.start("coordinate", json!({"mode":"auto"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let executor = HomeIntegrationExecutor::new(w.h.app.threads.clone(), id.parse().unwrap());
    let output = executor
        .execute(
            "printf '%s' \"${HEARTH_QUALIFICATION_PATH_BASH:-missing}\"",
            Duration::from_secs(10),
        )
        .await
        .unwrap();
    w.h.app.threads.crash_for_tests().await;
    assert_eq!(output.status, Some(0), "{output:?}");
    assert_eq!(
        output.stdout, b"selected",
        "use Bash from the admitted canonical environment; NixOS has no /bin/bash"
    );
}
