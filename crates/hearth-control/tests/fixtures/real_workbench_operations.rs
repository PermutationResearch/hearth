//! Public standalone runtime, publication, retained contracts and cancellation.
use super::lab::{Lab, complete, guest_run};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hearth_control::fleet::heartbox::HeartboxHost;
use hearth_control::heartbox::{
    Command, CommandKind, Heartboxes, NewSession, OperationRequest, Session,
};
use hearth_control::sshexec::quote;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

pub async fn qualify(lab: &mut Lab) {
    let runtime = lab.runtime();
    let who = lab.who.clone();
    let session = create(lab).await;
    let identity = format!(
        r#"python3 -I - <<'NATIVE_IDENTITY'
import os,pwd,socket
assert os.getuid()=={uid}
assert pwd.getpwuid(os.getuid()).pw_name=={login:?}
assert any(line.split()==['NoNewPrivs:','1'] for line in open('/proc/self/status'))
assert not any(os.environ.get(k) for k in ['OPENAI_API_KEY','ANTHROPIC_API_KEY','CLAUDE_CODE_OAUTH_TOKEN','GITHUB_TOKEN','GH_TOKEN'])
# A failed reserved-address probe does not establish egress isolation.
probe=socket.socket(); probe.settimeout(2)
try:
    probe.connect(('198.51.100.1',443))
except OSError:
    print('reserved-address-probe-unsuccessful=1')
else:
    raise SystemExit('reserved-address probe unexpectedly succeeded')
finally:
    probe.close()
print('uid='+str(os.getuid())+' no-new-privs=1 no-secrets=1')
print('boot='+open('/proc/sys/kernel/random/boot_id').read().strip())
NATIVE_IDENTITY"#,
        uid = session.uid,
        login = session.login
    );
    let command = submit(
        &runtime,
        &who,
        session.id,
        CommandKind::Exec,
        json!({"argv":["bash","--noprofile","--norc","-c",identity]}),
    )
    .await;
    assert!(
        String::from_utf8(STANDARD.decode(&command.stdout_base64).unwrap())
            .unwrap()
            .contains("no-new-privs=1")
    );
    let native_identity =
        String::from_utf8(STANDARD.decode(&command.stdout_base64).unwrap()).unwrap();
    let canonical_boot =
        String::from_utf8(lab.command("cat /proc/sys/kernel/random/boot_id").await).unwrap();
    let guest_boot = native_identity
        .lines()
        .find_map(|line| line.strip_prefix("boot="))
        .expect("native standalone boot ID");
    assert_ne!(
        guest_boot,
        canonical_boot.trim(),
        "standalone and canonical guests have independent boots"
    );
    lab.evidence.checkpoint(
        "native_standalone_identity",
        json!({"session":session,"command":command}),
    );
    let selected = b"formatter native result\n";
    let binary = b"\0\xffnative\0payload";
    for (path, bytes) in [
        ("selected.txt", selected.as_slice()),
        ("payload.bin", binary.as_slice()),
    ] {
        submit(
            &runtime,
            &who,
            session.id,
            CommandKind::Write,
            json!({"path":path,"content_base64":STANDARD.encode(bytes)}),
        )
        .await;
        let read = submit(
            &runtime,
            &who,
            session.id,
            CommandKind::Read,
            json!({"path":path}),
        )
        .await;
        let receipt: Value = serde_json::from_slice(&STANDARD.decode(&read.stdout_base64).unwrap())
            .expect("native read stdout is a JSON receipt");
        assert_eq!(receipt["path"].as_str(), Some(path));
        assert_eq!(receipt["bytes"].as_u64(), Some(bytes.len() as u64));
        assert_eq!(
            STANDARD
                .decode(
                    receipt["content_base64"]
                        .as_str()
                        .expect("native read receipt contains base64 file content")
                )
                .unwrap(),
            bytes,
            "exact native file bytes"
        );
    }
    let diff = submit(&runtime, &who, session.id, CommandKind::Diff, json!({})).await;
    let captured = String::from_utf8(STANDARD.decode(diff.stdout_base64).unwrap()).unwrap();
    assert!(
        captured.contains("selected.txt") && captured.contains("payload.bin"),
        "{captured}"
    );
    let reviewed = submit(
        &runtime,
        &who,
        session.id,
        CommandKind::Review,
        json!({"paths":["selected.txt","payload.bin"]}),
    )
    .await;
    let package = runtime
        .reviews
        .package(&who, session.id, reviewed.id)
        .await
        .unwrap();
    let selected_change = package
        .files
        .iter()
        .find(|f| f.path == "selected.txt")
        .unwrap();
    assert_eq!(
        selected_change.before.as_ref().unwrap().content().unwrap(),
        b"seed\n"
    );
    assert_eq!(
        selected_change.after.as_ref().unwrap().content().unwrap(),
        selected
    );
    let binary_change = package
        .files
        .iter()
        .find(|f| f.path == "payload.bin")
        .unwrap();
    assert!(binary_change.before.is_none());
    assert_eq!(
        binary_change.after.as_ref().unwrap().content().unwrap(),
        binary
    );
    let exported = runtime
        .reviews
        .content_chunk(&who, session.id, reviewed.id, 0, 65536)
        .await
        .unwrap();
    let exported_bytes = STANDARD
        .decode(exported["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&exported_bytes).unwrap(),
        serde_json::to_value(&package).unwrap()
    );
    lab.evidence.checkpoint("selected_review_export",json!({"session":session.id,"review":reviewed.id,"sha256":format!("{:x}",Sha256::digest(&exported_bytes)),"metadata":runtime.reviews.get(&who,session.id,reviewed.id).await.unwrap()}));
    let publication = runtime
        .publications
        .import(
            &who,
            session.id,
            reviewed.id,
            Uuid::new_v4(),
            "native",
            runtime
                .reviews
                .get(&who, session.id, reviewed.id)
                .await
                .unwrap()["manifest_sha256"]
                .as_str()
                .unwrap(),
        )
        .await
        .unwrap();
    let published = publication_wait(&runtime, &who, session.id, publication.id).await;
    assert_eq!(published.state, "published", "{published:?}");
    let root = quote(&lab.repository);
    let proof=lab.command(&format!("python3 -I -c 'import pathlib,sys; p=pathlib.Path(sys.argv[1]); assert (p/\"selected.txt\").read_bytes()==b\"formatter native result\\n\"; assert (p/\"payload.bin\").read_bytes()==b\"\\0\\xffnative\\0payload\"' {root}\ngit -C {root} status --porcelain\ngit -C {root} rev-parse HEAD")).await;
    let imported_head = String::from_utf8(proof).unwrap().trim().to_string();
    assert_ne!(imported_head, lab.base);
    let reverse = runtime
        .publications
        .undo(&who, session.id, publication.id, Uuid::new_v4())
        .await
        .unwrap();
    let reversed = publication_wait(&runtime, &who, session.id, reverse.id).await;
    assert_eq!(reversed.state, "published", "{reversed:?}");
    lab.command(&format!("test \"$(cat {root}/selected.txt)\" = seed\ntest ! -e {root}/payload.bin\ntest -z \"$(git -C {root} status --porcelain)\"\ngit -C {root} merge-base --is-ancestor {} HEAD",quote(&imported_head))).await;
    lab.evidence.checkpoint(
        "verified_import_and_undo",
        json!({"import":published,"reverse":reversed,"imported_head":imported_head}),
    );
    let collected = submit(&runtime, &who, session.id, CommandKind::Collect, json!({})).await;
    let artifact = collected
        .artifact_id
        .expect("native collection has retained artifact");
    let before = runtime
        .store
        .artifact_chunk(&who, session.id, artifact, 0, 65536)
        .await
        .unwrap();
    runtime.destroy(&who, session.id, false).await.unwrap();
    wait_session(&runtime, &who, session.id, "destroyed").await;
    lab.absent(session.resource_id).await;
    assert_eq!(
        runtime
            .store
            .artifact_chunk(&who, session.id, artifact, 0, 65536)
            .await
            .unwrap(),
        before
    );
    assert_eq!(
        runtime
            .reviews
            .content_chunk(&who, session.id, reviewed.id, 0, 65536)
            .await
            .unwrap(),
        exported
    );
    let output = runtime
        .store
        .output_chunk(&who, session.id, command.id, "stdout", 0, 65536)
        .await
        .unwrap();
    assert_eq!(output["data_base64"], command.stdout_base64);
    lab.evidence.checkpoint("destroyed_with_retained_results",json!({"session":session.id,"artifact":artifact,"review":reviewed.id,"resource_presence":false}));
    cancellation(lab).await;
    contracts(lab).await;
}

pub async fn create(lab: &mut Lab) -> Session {
    let id = Uuid::new_v4();
    lab.sessions.push(id);
    let runtime = lab.runtime();
    runtime
        .create(
            &lab.who,
            NewSession {
                id,
                team: lab.team.clone(),
                seed_head: lab.base.clone(),
                bundle: lab.bundle.clone(),
            },
        )
        .await
        .unwrap();
    wait_session(&runtime, &lab.who, id, "ready").await
}
pub async fn submit(
    runtime: &Arc<Heartboxes>,
    who: &hearth_control::principal::Principal,
    session: Uuid,
    kind: CommandKind,
    payload: Value,
) -> Command {
    let id = Uuid::new_v4();
    runtime
        .submit(
            who,
            session,
            OperationRequest {
                id,
                kind,
                payload,
                timeout_secs: 180,
            },
        )
        .await
        .unwrap();
    let done = wait_command(runtime, who, session, id).await;
    assert_eq!(done.state, "completed", "{done:?}");
    assert_eq!(done.exit_code, Some(0), "{done:?}");
    // Normal exits do not request group cleanup; the later cancellation check
    // separately requires its authenticated cleanup confirmation.
    assert!(
        !done.timed_out && !done.cancelled && done.dropped_bytes == 0,
        "{done:?}"
    );
    done
}
pub async fn wait_command(
    runtime: &Arc<Heartboxes>,
    who: &hearth_control::principal::Principal,
    session: Uuid,
    id: Uuid,
) -> Command {
    tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            let command = runtime.store.command(who, session, id).await.unwrap();
            if !matches!(command.state.as_str(), "queued" | "running") {
                return command;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native standalone command did not settle")
}
pub async fn wait_session(
    runtime: &Arc<Heartboxes>,
    who: &hearth_control::principal::Principal,
    id: Uuid,
    state: &str,
) -> Session {
    tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            let session = runtime.store.get(who, id).await.unwrap();
            if session.state == state {
                return session;
            }
            assert!(
                !matches!(session.state.as_str(), "uncertain" | "failed"),
                "native session failed before {state}: {session:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native standalone lifecycle did not settle")
}
async fn publication_wait(
    runtime: &Arc<Heartboxes>,
    who: &hearth_control::principal::Principal,
    session: Uuid,
    id: Uuid,
) -> hearth_control::heartbox::publication_types::Publication {
    tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            let p = runtime
                .publications
                .store
                .get(who, session, id)
                .await
                .unwrap();
            if !p.busy() {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("native verified publication did not settle")
}
async fn cancellation(lab: &mut Lab) {
    let session = create(lab).await;
    let runtime = lab.runtime();
    let app = lab.app();
    let id = Uuid::new_v4();
    let marker = format!("{}/entered-native-cancel", session.workdir());
    let script = format!("printf 'entered\\n' >{}; exec sleep 120", quote(&marker));
    runtime
        .submit(
            &lab.who,
            session.id,
            OperationRequest {
                id,
                kind: CommandKind::Exec,
                payload: json!({"argv":["bash","--noprofile","--norc","-c",script]}),
                timeout_secs: 180,
            },
        )
        .await
        .unwrap();
    let machine = app
        .observe(lab.who.user_id().unwrap(), &lab.team, session.resource_id)
        .await
        .unwrap()
        .expect("real cancellation guest exists");
    let (_signal, mut cancel) = watch::channel(false);
    let probe = format!(
        "for i in $(seq 1 120); do if test -f {}; then exit 0; fi; sleep 0.25; done; exit 91",
        quote(&marker)
    );
    let output = guest_run(
        &app.control,
        &lab.key,
        &lab.who,
        &lab.team,
        &machine.name,
        &probe,
        40,
        &mut cancel,
    )
    .await;
    complete(&output);
    runtime.cancel(&lab.who, session.id, id).await.unwrap();
    let cancelled = wait_command(&runtime, &lab.who, session.id, id).await;
    assert!(
        cancelled.cancelled && cancelled.group_started && cancelled.cleanup_confirmed,
        "{cancelled:?}"
    );
    runtime.destroy(&lab.who, session.id, true).await.unwrap();
    wait_session(&runtime, &lab.who, session.id, "destroyed").await;
    lab.absent(session.resource_id).await;
    lab.evidence.checkpoint(
        "post_dispatch_cancel_joined",
        json!({"session":session.id,"command":cancelled,"resource_presence":false}),
    );
}
async fn contracts(lab: &mut Lab) {
    let app = lab.app();
    let thread = lab
        .thread("Retain the project contracts; do not modify anything.")
        .await;
    lab.wait_thread(thread, "idle").await;
    let workdir = app
        .threads
        .show(&app.control, &lab.who, thread)
        .await
        .unwrap()
        .workdir;
    let path = quote(&format!("{workdir}/SPEC.md"));
    for body in ["initial native contract", "edited native contract"] {
        let content = format!(
            "+++\nid = \"native\"\ntype = \"contract\"\ntitle = \"Native project\"\nstatus = \"active\"\n+++\n{body}\n"
        );
        lab.command(&format!("printf %s {} > {path}", quote(&content)))
            .await;
        let event = app
            .threads
            .refresh_specs(&app.control, &lab.who, thread)
            .await
            .unwrap();
        let stored = app
            .threads
            .recorded_specs(&app.control, &lab.who, thread)
            .await
            .unwrap();
        assert_eq!(stored["snapshot"]["seq"], event.seq);
        let snapshot =
            hearth_control::specs::check_snapshot(&stored["snapshot"]["snapshot"]).unwrap();
        let queried =
            hearth_control::specs::query(&snapshot, "spec_get", &json!({"id":"native"})).unwrap();
        assert!(queried["body"].as_str().unwrap().contains(body));
        lab.evidence.checkpoint(
            if body.starts_with("initial") {
                "native_specs_first"
            } else {
                "native_specs_edited"
            },
            json!({"thread":thread,"snapshot":stored,"query":queried}),
        );
    }
}
