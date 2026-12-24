//! Public-core and real isolated-scanner contracts for code-adjacent specifications.
use hearth_control::specs;
use hearth_control::sshexec::Output;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hearth-spec-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn put(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    fn run(&self) -> std::process::Output {
        Command::new("sh")
            .args(["-c", &specs::script(self.0.to_str().unwrap())])
            .current_dir(&self.0)
            .output()
            .unwrap()
    }
    fn snapshot(&self) -> specs::Snapshot {
        let output = self.run();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        specs::decode_scan(&output.stdout).unwrap()
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn doc(id: &str, extra: &str, body: &str) -> String {
    format!(
        "+++\nid={id:?}\ntype='feature'\ntitle='A specification'\nstatus='draft'\n{extra}+++\n{body}"
    )
}
fn scan(files: Value) -> specs::Snapshot {
    specs::decode_scan(
        &serde_json::to_vec(&json!({"format":"hearth.specs.scan.v1","files":files})).unwrap(),
    )
    .unwrap()
}

#[test]
fn source_body_hash_and_metadata_survive_a_validated_round_trip() {
    let source = doc(
        "auth",
        "tags=['security']\n",
        "# Login\n\nKeep **all** Markdown.\n",
    );
    let snapshot = scan(json!([{"path":"src/auth/SPEC.md","content":source}]));
    assert_eq!(
        snapshot.nodes[0].body,
        "# Login\n\nKeep **all** Markdown.\n"
    );
    assert_eq!(
        snapshot.nodes[0].sha256,
        hearth_control::tools::sha256_hex(source.as_bytes())
    );
    assert!(snapshot.issues.is_empty(), "{:?}", snapshot.issues);
    assert_eq!(specs::check_snapshot(&json!(snapshot)).unwrap(), snapshot);
    let mut forged = json!(snapshot);
    forged["nodes"][0]["title"] = json!("forged");
    assert!(
        specs::check_snapshot(&forged).is_err(),
        "derived fields must match preserved source"
    );
    assert!(
        specs::query(&snapshot, "spec_search", &json!({"query":"markdown"})).unwrap()["nodes"]
            .as_array()
            .unwrap()
            .len()
            == 1
    );
}

#[test]
fn malformed_documents_and_graph_failures_are_visible_without_losing_sources() {
    let snapshot = scan(json!([
        {"path":"SPEC.md","content":doc("a","parent='b'\ndepends_on=['gone']\n", "A")},
        {"path":"docs/specs/b.md","content":doc("b","depends_on=['a']\n", "B")},
        {"path":"src/SPEC.md","content":doc("a","", "duplicate")},
        {"path":"docs/specs/bad.md","content":"+++\nid = [\n+++\nbody preserved"}
    ]));
    for code in ["duplicate_id", "missing_link", "cycle", "metadata"] {
        assert!(
            snapshot.issues.iter().any(|issue| issue.code == code),
            "missing {code}: {:?}",
            snapshot.issues
        );
    }
    assert_eq!(snapshot.files, 4);
    assert_eq!(snapshot.sources.len(), 4);
    assert!(specs::query(&snapshot, "spec_get", &json!({"id":"a"})).is_err());
    assert_eq!(
        specs::query(&snapshot, "spec_validate", &json!({})).unwrap()["valid"],
        false
    );
    assert_eq!(specs::check_snapshot(&json!(snapshot)).unwrap(), snapshot);
}

#[test]
fn graph_depth_is_bounded_and_covers_both_directions() {
    let snapshot = scan(json!([
        {"path":"SPEC.md","content":doc("a","", "A")},
        {"path":"docs/specs/b.md","content":doc("b","parent='a'\n", "B")},
        {"path":"docs/specs/c.md","content":doc("c","depends_on=['b']\n", "C")}
    ]));
    let graph = specs::query(&snapshot, "spec_graph", &json!({"id":"a","depth":1})).unwrap();
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["edges"].as_array().unwrap().len(), 1);
    assert!(specs::query(&snapshot, "spec_graph", &json!({"depth":17})).is_err());
    assert!(specs::query(&snapshot, "spec_list", &json!({"path":"/"})).is_err());
}

#[test]
fn scanner_reads_edits_ignores_dependencies_and_does_not_import_project_modules() {
    let project = Project::new();
    project.put("SPEC.md", &doc("first", "", "initial"));
    project.put("pkg/SPEC.md", &doc("child", "parent='first'\n", "child"));
    project.put("docs/specs/details.md", &doc("details", "", "details"));
    for path in [
        ".git/SPEC.md",
        "node_modules/SPEC.md",
        "target/SPEC.md",
        "scratch/SPEC.md",
        "docs/ordinary.md",
    ] {
        project.put(path, "not metadata");
    }
    project.put(
        "json.py",
        "raise RuntimeError('project module must never import')",
    );
    project.put(
        "sitecustomize.py",
        "raise RuntimeError('project startup hook must never execute')",
    );
    let first = project.snapshot();
    assert_eq!(first.files, 3);
    assert!(first.issues.is_empty(), "{:?}", first.issues);
    project.put("SPEC.md", &doc("first", "", "edited"));
    let second = project.snapshot();
    assert_ne!(first.nodes[0].sha256, second.nodes[0].sha256);
    assert_eq!(
        specs::query(&first, "spec_get", &json!({"id":"first"})).unwrap()["body"],
        "initial"
    );
    assert_eq!(
        specs::query(&second, "spec_get", &json!({"id":"first"})).unwrap()["body"],
        "edited"
    );
}

#[test]
fn exceeded_file_count_and_byte_bounds_fail_without_partial_json() {
    for mode in ["count", "file", "aggregate"] {
        let project = Project::new();
        match mode {
            "count" => {
                for index in 0..65 {
                    project.put(
                        &format!("docs/specs/{index}.md"),
                        &doc(&format!("s{index}"), "", ""),
                    );
                }
            }
            "file" => project.put("SPEC.md", &"x".repeat(specs::MAX_FILE_BYTES + 1)),
            _ => {
                for index in 0..5 {
                    project.put(&format!("docs/specs/{index}.md"), &"x".repeat(30_000));
                }
            }
        }
        let output = project.run();
        assert!(!output.status.success(), "{mode} bound must fail");
        assert!(
            output.stdout.is_empty(),
            "{mode} must not emit partial success"
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("exceeds"));
    }
}

#[cfg(unix)]
#[test]
fn scanner_skips_symlink_files_directories_and_nonregular_files() {
    use std::os::unix::fs::symlink;
    let project = Project::new();
    project.put("SPEC.md", &doc("root", "", "safe"));
    let outside = Project::new();
    outside.put("SPEC.md", &doc("outside", "", "private"));
    symlink(outside.0.join("SPEC.md"), project.0.join("docs-link.md")).unwrap();
    symlink(&outside.0, project.0.join("outside")).unwrap();
    fs::create_dir(project.0.join("pkg")).unwrap();
    symlink(outside.0.join("SPEC.md"), project.0.join("pkg/SPEC.md")).unwrap();
    fs::create_dir_all(project.0.join("docs/specs")).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(project.0.join("docs/specs/FIFO.md"))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(project.snapshot().files, 1);
}

#[test]
fn incomplete_command_receipts_never_become_snapshots() {
    let bytes = serde_json::to_vec(&json!({"format":"hearth.specs.scan.v1","files":[]})).unwrap();
    let clean = Output {
        status: Some(0),
        stdout: bytes,
        ..Default::default()
    };
    assert!(specs::from_output(&clean).is_ok());
    for output in [
        Output {
            dropped: 1,
            ..clean.clone()
        },
        Output {
            timed_out: true,
            ..clean.clone()
        },
        Output {
            cancelled: true,
            ..clean.clone()
        },
        Output {
            status: None,
            ..clean.clone()
        },
        Output {
            status: Some(1),
            ..clean.clone()
        },
        Output {
            stderr: b"warning".to_vec(),
            ..clean
        },
    ] {
        assert!(specs::from_output(&output).is_err(), "{output:?}");
    }
}

use crate::common;

#[tokio::test]
async fn http_viewer_reads_retained_specs_without_machine_calls_and_cannot_refresh() {
    use axum::http::StatusCode;
    use common::agent::world;
    use hearth_testmodel::Reply;
    use std::time::Duration;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let path = format!("/api/v1/threads/{id}/specs");
    w.h.app.control.rpc().clear();
    let (status, empty) = w.call(&w.bob, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty, json!({"snapshot":null}));
    let (status, denied) = w
        .call(&w.bob, "POST", &format!("{path}/refresh"), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert!(
        w.h.app.control.rpc().calls().is_empty(),
        "viewer requests must never reach the machine"
    );
}

#[tokio::test]
async fn http_editor_refresh_retains_a_person_bound_snapshot_after_disk_edits() {
    use axum::http::StatusCode;
    use common::agent::world;
    use hearth_testmodel::Reply;
    use std::time::Duration;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    fs::write(w.sshd.work().join("SPEC.md"), doc("project", "", "first")).unwrap();
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let path = format!("/api/v1/threads/{id}/specs");
    let (status, first) = w
        .call(&w.alice, "POST", &format!("{path}/refresh"), None)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["kind"], "specs.snapshot");
    assert_eq!(first["actor_kind"], "user");
    assert_eq!(first["payload"]["nodes"][0]["body"], "first");
    fs::write(w.sshd.work().join("SPEC.md"), doc("project", "", "second")).unwrap();
    w.h.app.control.rpc().clear();
    let (status, retained) = w.call(&w.bob, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(
        retained["snapshot"]["snapshot"]["nodes"][0]["body"],
        "first"
    );
    assert!(retained["snapshot"]["byPerson"].is_string(), "{retained}");
    assert!(
        w.h.app.control.rpc().calls().is_empty(),
        "retained viewer read must not wake the machine"
    );
    let (status, second) = w
        .call(&w.alice, "POST", &format!("{path}/refresh"), None)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_eq!(second["payload"]["nodes"][0]["body"], "second");
    assert!(second["seq"].as_i64().unwrap() > first["seq"].as_i64().unwrap());
    // A failed refresh preserves the latest successful snapshot.
    fs::write(
        w.sshd.work().join("SPEC.md"),
        "x".repeat(specs::MAX_FILE_BYTES + 1),
    )
    .unwrap();
    let (status, failed) = w
        .call(&w.alice, "POST", &format!("{path}/refresh"), None)
        .await;
    assert!(!status.is_success(), "{failed}");
    let (status, retained) = w.call(&w.bob, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["snapshot"]["seq"], second["seq"]);
}

#[tokio::test]
async fn agent_refresh_journals_the_full_snapshot_and_queries_it_locally() {
    use common::agent::world;
    use hearth_testmodel::Reply;
    use std::time::Duration;
    let w = world(
        vec![
            Reply::tool("refresh", "spec_refresh", json!({})),
            Reply::tool("get", "spec_get", json!({"id":"project"})),
            Reply::tool("validate", "spec_validate", json!({})),
            Reply::text("retained specification read"),
        ],
        Duration::from_secs(30),
    )
    .await;
    fs::write(
        w.sshd.work().join("SPEC.md"),
        doc("project", "", "A body that must remain in the journal."),
    )
    .unwrap();
    let id = w
        .start("refresh and inspect the project specs", json!({}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    let snapshots: Vec<_> = events
        .iter()
        .filter(|(kind, _)| kind == "specs.snapshot")
        .collect();
    assert_eq!(snapshots.len(), 1, "{events:?}");
    specs::check_snapshot(&snapshots[0].1).unwrap();
    assert_eq!(
        snapshots[0].1["nodes"][0]["body"],
        "A body that must remain in the journal."
    );
    let results = w.results(&id).await;
    let refresh = results
        .iter()
        .find(|r| r["tool"] == "spec_refresh")
        .expect("refresh receipt");
    assert!(!refresh["is_error"].as_bool().unwrap_or(false), "{refresh}");
    let output = refresh["output"].as_str().expect("compact refresh output");
    assert!(output.contains("Project specs refreshed"), "{refresh}");
    assert!(
        !output.contains("A body that must remain"),
        "full source belongs in specs.snapshot"
    );
    let get = results
        .iter()
        .find(|r| r["tool"] == "spec_get")
        .expect("local lookup");
    let got: Value = serde_json::from_str(get["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        got["result"]["body"],
        "A body that must remain in the journal."
    );
}

#[test]
fn nul_sources_are_rejected_before_metadata_or_hash_derivation() {
    for content in [
        doc("nul", "", "valid Markdown\0hidden"),
        "not frontmatter\0hidden".into(),
    ] {
        let raw=serde_json::to_vec(&json!({"format":"hearth.specs.scan.v1","files":[{"path":"SPEC.md","content":content}]})).unwrap();
        let error = specs::decode_scan(&raw)
            .expect_err("NUL sources cannot survive the journal's string sanitization");
        assert!(error.to_string().contains("NUL"), "{error}");
    }
}

#[tokio::test]
async fn nul_refresh_is_refused_and_keeps_the_previous_retained_snapshot_usable() {
    use axum::http::StatusCode;
    use common::agent::world;
    use hearth_testmodel::Reply;
    use std::time::Duration;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    fs::write(
        w.sshd.work().join("SPEC.md"),
        doc("project", "", "previous valid body"),
    )
    .unwrap();
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let path = format!("/api/v1/threads/{id}/specs");
    let (status, previous) = w
        .call(&w.alice, "POST", &format!("{path}/refresh"), None)
        .await;
    assert_eq!(status, StatusCode::CREATED, "{previous}");
    fs::write(
        w.sshd.work().join("SPEC.md"),
        doc("project", "", "replacement\0hidden"),
    )
    .unwrap();
    let (status, refused) = w
        .call(&w.alice, "POST", &format!("{path}/refresh"), None)
        .await;
    assert!(
        !status.is_success(),
        "NUL refresh must be refused before journaling: {refused}"
    );
    assert!(
        refused["error"].as_str().unwrap().contains("NUL"),
        "{refused}"
    );
    let (status, retained) = w.call(&w.bob, "GET", &path, None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "previous snapshot must remain readable: {retained}"
    );
    assert_eq!(retained["snapshot"]["seq"], previous["seq"]);
    let snapshot = specs::check_snapshot(&retained["snapshot"]["snapshot"]).unwrap();
    assert_eq!(
        specs::query(&snapshot, "spec_get", &json!({"id":"project"})).unwrap()["body"],
        "previous valid body"
    );
    assert_eq!(
        w.events(&id)
            .await
            .iter()
            .filter(|(kind, _)| kind == "specs.snapshot")
            .count(),
        1,
        "failed refresh must not append a second snapshot"
    );
}
