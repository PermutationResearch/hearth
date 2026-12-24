use crate::common;

use common::{FakeRpc, TempDir, TestDb, World, inspect_certificate, user_key};
use hearth_control::Error;
use hearth_control::authz::MachineRole;
use hearth_control::service::{Control, NewMachine};

fn dev(name: &str) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

#[tokio::test]
async fn an_editor_gets_a_five_minute_certificate_for_that_machine_only() {
    let w = World::new().await;
    let tmp = TempDir::new();
    let m = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();

    let issued = w
        .control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &user_key(&tmp, "bob"))
        .await
        .unwrap();

    // One person on one machine (K-D1 B): bob's account on this machine only.
    assert_eq!(issued.principal, format!("{}.bob", m.host_machine_name));
    assert_eq!(issued.login, "bob");
    assert_eq!(issued.host_alias, "dev.acme.hearth");
    assert_eq!(issued.host_key, m.guest_host_key);
    let text = inspect_certificate(&tmp, &issued.certificate);
    assert!(
        text.contains(&format!(
            "Principals: \n                {}.bob\n",
            m.host_machine_name
        )),
        "{text}"
    );
    assert!(
        text.contains("Key ID: \"hearth user=bob@test machine=acme/dev"),
        "{text}"
    );
    assert!(
        text.contains(&format!("Serial: {}", issued.serial)),
        "{text}"
    );
    // Signed by this control plane's CA and nobody else's.
    let ca_fp = {
        let p = tmp.0.join("ca.pub");
        std::fs::write(&p, &w.ca_public).unwrap();
        let out = std::process::Command::new("ssh-keygen")
            .arg("-l")
            .arg("-f")
            .arg(&p)
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_string()
    };
    assert!(
        text.contains(&format!("Signing CA: ED25519 {ca_fp}")),
        "{text}"
    );
    let window = issued.valid_before_unix
        - (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64);
    assert!(
        (290..=305).contains(&window),
        "valid for {window}s from now"
    );

    // The certificate itself, not just our record, must say six minutes:
    // one back for clock skew, five ahead.
    let valid = text
        .lines()
        .find(|l| l.trim_start().starts_with("Valid:"))
        .unwrap();
    let mut times = valid.split_whitespace().filter(|w| w.contains('T'));
    let parse = |t: &str| -> i64 {
        let (date, time) = t.split_once('T').unwrap();
        let d: Vec<i64> = date.split('-').map(|x| x.parse().unwrap()).collect();
        let h: Vec<i64> = time.split(':').map(|x| x.parse().unwrap()).collect();
        // Same day or adjacent: enough for a six-minute span.
        ((d[2] * 24 + h[0]) * 60 + h[1]) * 60 + h[2]
    };
    let (from, to) = (parse(times.next().unwrap()), parse(times.next().unwrap()));
    assert_eq!(to - from, 360, "{valid}");

    let client = w.db.connect().await;
    let rows: i64 = client
        .query_one("SELECT count(*) FROM ssh_certificates WHERE machine_id = $1 AND user_id = $2 AND serial = $3", &[&m.id, &w.bob_id, &(issued.serial as i64)])
        .await
        .unwrap()
        .get(0);
    assert_eq!(rows, 1, "every certificate is recorded");
    assert!(
        w.audit()
            .await
            .contains(&("machine.ssh".into(), "ok".into(), Some(w.bob_id)))
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn agent_certificates_force_the_agent_launcher_and_human_certificates_allow_interactive_dispatch()
 {
    let w = World::new().await;
    let tmp = TempDir::new();
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    let key = user_key(&tmp, "k");

    let agent = w
        .control
        .issue_agent_certificate(&w.bob, "acme", "dev", &key, uuid::Uuid::new_v4(), "c1")
        .await
        .unwrap();
    let text = inspect_certificate(&tmp, &agent.certificate);
    let critical = text.split_once("Critical Options:").unwrap().1;
    let (critical, extensions) = critical.split_once("Extensions:").unwrap();
    assert_eq!(
        critical
            .lines()
            .filter(|line| line.trim_start().starts_with("force-command "))
            .count(),
        1,
        "{text}"
    );
    // Inspect signed certificate semantics, not the source spelling of the
    // launcher. In particular user-rc, PTY and forwarding must all be absent.
    assert_eq!(
        extensions.split_whitespace().collect::<Vec<_>>(),
        ["(none)"],
        "{text}"
    );

    // Human certificates permit interactive sessions. The guest's fixed human
    // dispatcher, not a certificate option, enforces no_new_privs for that lineage.
    let person = w
        .control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &key)
        .await
        .unwrap();
    let text = inspect_certificate(&tmp, &person.certificate);
    assert!(text.contains("Critical Options: (none)"), "{text}");
    let extensions = text.split_once("Extensions:").unwrap().1;
    assert!(
        extensions
            .split_whitespace()
            .any(|extension| extension == "permit-pty"),
        "{text}"
    );
    assert!(
        extensions
            .split_whitespace()
            .any(|extension| extension == "permit-user-rc"),
        "{text}"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn viewers_and_outsiders_get_no_certificate() {
    let w = World::new().await;
    let tmp = TempDir::new();
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Viewer)
        .await
        .unwrap();
    let key = user_key(&tmp, "k");

    let viewer = w
        .control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &key)
        .await
        .unwrap_err();
    let outsider = w
        .control
        .issue_ssh_certificate(&w.carol, "acme", "dev", &key)
        .await
        .unwrap_err();
    assert!(matches!(viewer, Error::Denied(_)), "{viewer}");
    assert!(matches!(outsider, Error::Denied(_)), "{outsider}");
    let client = w.db.connect().await;
    let rows: i64 = client
        .query_one("SELECT count(*) FROM ssh_certificates", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(rows, 0);
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_malformed_public_key_is_refused_before_signing() {
    let w = World::new().await;
    let tmp = TempDir::new();
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let good = user_key(&tmp, "k");
    for bad in [
        format!("{good}\n{good}"),
        "ssh-dss AAAAB3NzaC1kc3MAAACBAP1abcdefgh".to_string(),
        "not a key".to_string(),
    ] {
        let err = w
            .control
            .issue_ssh_certificate(&w.alice, "acme", "dev", &bad)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{bad:?}: {err}");
    }
    w.db.drop_db().await;
}

#[tokio::test]
async fn machines_and_their_clones_trust_the_ca_and_give_root_no_principal() {
    let w = World::new().await;
    let m = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let copy = w
        .control
        .clone_machine(&w.alice, "acme", "dev", "dev2")
        .await
        .unwrap();

    let calls = w.control.rpc().calls();
    let create = calls.iter().find(|c| c["op"] == "create").unwrap();
    assert_eq!(create["cert_access"]["user_ca"], w.ca_public.as_str());
    // People's principals come with their accounts at every start; no
    // certificate logs in as root.
    assert!(create["cert_access"].get("principals").is_none());
    let clone = calls.iter().find(|c| c["op"] == "clone").unwrap();
    assert_eq!(clone["cert_access"]["user_ca"], w.ca_public.as_str());
    assert!(clone["cert_access"].get("principals").is_none());
    assert_ne!(m.host_machine_name, copy.host_machine_name);
    w.db.drop_db().await;
}

#[tokio::test]
async fn certificate_records_cannot_be_changed_or_removed() {
    let w = World::new().await;
    let tmp = TempDir::new();
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .issue_ssh_certificate(&w.alice, "acme", "dev", &user_key(&tmp, "k"))
        .await
        .unwrap();
    let client = w.db.connect().await;
    for sql in [
        "UPDATE ssh_certificates SET principal = 'm-000000000000'",
        "DELETE FROM ssh_certificates",
    ] {
        let err = client.execute(sql, &[]).await.unwrap_err();
        assert!(
            err.as_db_error().unwrap().message().contains("append-only"),
            "{sql}: {err}"
        );
    }
    w.db.drop_db().await;
}

#[tokio::test]
async fn without_a_ca_no_certificate_is_issued() {
    let db = TestDb::new().await;
    let control = Control::new(db.pool.clone(), FakeRpc::new());
    let tmp = TempDir::new();
    let err = control
        .issue_ssh_certificate(
            &hearth_control::principal::Principal::LocalAdmin,
            "acme",
            "dev",
            &user_key(&tmp, "k"),
        )
        .await
        .unwrap_err();
    assert!(err.message().contains("no SSH CA"), "{err}");
    db.drop_db().await;
}
