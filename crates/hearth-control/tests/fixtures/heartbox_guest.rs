//! Execute the shipped Python/Git guest operations in fresh local repositories.
//! This is script conformance, not guest isolation or native lifecycle evidence.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hearth_control::heartbox::scripts;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::common::TempDir;

struct Workspace {
    _directory: TempDir,
    root: PathBuf,
    seed: String,
    bundle: Vec<u8>,
}
impl Workspace {
    fn new() -> Self {
        let directory = TempDir::new();
        let root = directory.0.canonicalize().unwrap();
        let repository = root.join("seed");
        std::fs::create_dir(&repository).unwrap();
        git(&repository, &["init", "--quiet", "--template="]);
        std::fs::write(repository.join("main.txt"), b"initial\n").unwrap();
        git(&repository, &["add", "--", "main.txt"]);
        git(
            &repository,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "-qm",
                "seed",
            ],
        );
        let seed = String::from_utf8(git(&repository, &["rev-parse", "HEAD"]))
            .unwrap()
            .trim()
            .to_owned();
        git(
            &repository,
            &["bundle", "create", "../committed.bundle", "HEAD"],
        );
        let bundle = std::fs::read(root.join("committed.bundle")).unwrap();
        Self {
            _directory: directory,
            root,
            seed,
            bundle,
        }
    }
    fn workspace(&self) -> PathBuf {
        self.root.join("guest/workspace")
    }
    fn initialize(&self, digest: &str) -> std::process::Output {
        execute(
            &[
                "python3".into(),
                "-c".into(),
                scripts::INITIALIZE.into(),
                self.workspace().to_string_lossy().into_owned(),
                self.seed.clone(),
                digest.into(),
            ],
            &self.bundle,
        )
    }
    fn ready(&self) {
        let digest = format!("{:x}", Sha256::digest(&self.bundle));
        let output = self.initialize(&digest);
        assert!(
            output.status.success(),
            "initialize: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["seed_head"], self.seed);
        assert_eq!(result["ready"], true);
    }
    fn operation(&self, kind: &str, payload: Value) -> std::process::Output {
        let (argv, input) =
            scripts::arguments(kind, &payload, self.workspace().to_str().unwrap()).unwrap();
        execute_at(&argv, &input, Some(&self.workspace()))
    }
}

fn execute(argv: &[String], input: &[u8]) -> std::process::Output {
    execute_at(argv, input, None)
}

fn execute_at(argv: &[String], input: &[u8], cwd: Option<&Path>) -> std::process::Output {
    let mut command = Command::new(&argv[0]);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn git(directory: &Path, argv: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
        ])
        .args(argv)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {argv:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn guest_seed_files_diff_and_archive_round_trip_actual_binary_bytes() {
    let fixture = Workspace::new();
    fixture.ready();
    let bytes = vec![0, 0xff, 0xfe, b'X', b'\n'];
    let written = fixture.operation(
        "write",
        json!({"path":"nested/result.bin", "content_base64":STANDARD.encode(&bytes)}),
    );
    assert!(
        written.status.success(),
        "write: {}",
        String::from_utf8_lossy(&written.stderr)
    );
    let read = fixture.operation("read", json!({"path":"nested/result.bin"}));
    assert!(
        read.status.success(),
        "read: {}",
        String::from_utf8_lossy(&read.stderr)
    );
    let value: Value = serde_json::from_slice(&read.stdout).unwrap();
    assert_eq!(
        STANDARD
            .decode(value["content_base64"].as_str().unwrap())
            .unwrap(),
        bytes
    );
    std::fs::write(fixture.workspace().join("main.txt"), b"updated\n").unwrap();
    let before = git(&fixture.workspace(), &["status", "--porcelain"]);
    let diff = fixture.operation("diff", json!({}));
    assert!(
        diff.status.success(),
        "diff: {}",
        String::from_utf8_lossy(&diff.stderr)
    );
    let text = String::from_utf8(diff.stdout).unwrap();
    assert!(
        text.contains("main.txt") && text.contains("nested/result.bin"),
        "{text}"
    );
    assert_eq!(
        git(&fixture.workspace(), &["status", "--porcelain"]),
        before,
        "diff cannot change the project index"
    );
    let collected = fixture.operation("collect", json!({}));
    assert!(
        collected.status.success(),
        "collect: {}",
        String::from_utf8_lossy(&collected.stderr)
    );
    let result: Value = serde_json::from_slice(&collected.stdout).unwrap();
    let archive = STANDARD
        .decode(result["archive_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(result["sha256"], format!("{:x}", Sha256::digest(&archive)));
    let inspected = execute(&["python3".into(), "-c".into(),
        "import base64,io,json,sys,tarfile\na=tarfile.open(fileobj=io.BytesIO(sys.stdin.buffer.read()))\nprint(json.dumps({m.name:base64.b64encode(a.extractfile(m).read()).decode() for m in a.getmembers()}))".into()], &archive);
    assert!(inspected.status.success());
    let contents: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(
        contents.as_object().unwrap().len(),
        2,
        "archive excludes Git metadata"
    );
    assert_eq!(
        STANDARD
            .decode(contents["nested/result.bin"].as_str().unwrap())
            .unwrap(),
        bytes
    );
    assert_eq!(
        STANDARD
            .decode(contents["main.txt"].as_str().unwrap())
            .unwrap(),
        b"updated\n"
    );
}

#[test]
fn corrupt_seed_is_refused_before_the_workspace_is_created() {
    let fixture = Workspace::new();
    let output = fixture.initialize(&"0".repeat(64));
    assert!(!output.status.success());
    assert!(
        !fixture.workspace().exists(),
        "integrity refusal must precede workspace writes"
    );
}

#[test]
fn guest_file_operations_refuse_symlink_escape_without_touching_the_target() {
    let fixture = Workspace::new();
    fixture.ready();
    let outside = fixture.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), b"preserved").unwrap();
    std::os::unix::fs::symlink(&outside, fixture.workspace().join("escape")).unwrap();
    for kind in ["read", "write"] {
        let result = fixture.operation(
            kind,
            json!({"path":"escape/keep", "content_base64":STANDARD.encode(b"overwrite")}),
        );
        assert!(
            !result.status.success(),
            "{kind} must refuse the escaping target"
        );
        assert!(
            result.stdout.is_empty(),
            "refused read cannot expose outside content"
        );
    }
    assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"preserved");
}

#[test]
fn guest_file_operations_cannot_reach_git_metadata_through_an_internal_alias() {
    let fixture = Workspace::new();
    fixture.ready();
    let config = fixture.workspace().join(".git/config");
    let original = std::fs::read(&config).unwrap();
    std::os::unix::fs::symlink(
        fixture.workspace().join(".git"),
        fixture.workspace().join("metadata"),
    )
    .unwrap();
    for kind in ["read", "write"] {
        let result = fixture.operation(
            kind,
            json!({"path":"metadata/config", "content_base64":STANDARD.encode(b"overwrite")}),
        );
        assert!(
            !result.status.success(),
            "{kind} must refuse aliased .git metadata"
        );
    }
    assert_eq!(std::fs::read(config).unwrap(), original);
}

#[test]
fn guest_helpers_ignore_workspace_python_modules_for_read_and_collection() {
    let fixture = Workspace::new();
    fixture.ready();
    let module = fixture.workspace().join("json.py");
    std::fs::write(&module, b"open(__file__ + '.imported', 'wb').write(b'untrusted import')\nraise RuntimeError('workspace module executed')\n").unwrap();
    let marker = fixture.workspace().join("json.py.imported");
    let read = fixture.operation("read", json!({"path":"main.txt"}));
    let collected = fixture.operation("collect", json!({}));
    assert!(
        read.status.success() && collected.status.success(),
        "trusted helpers must ignore cwd modules: read={} collect={}",
        String::from_utf8_lossy(&read.stderr),
        String::from_utf8_lossy(&collected.stderr)
    );
    assert!(
        !marker.exists(),
        "workspace json.py must never execute in the trusted helper"
    );
    let content: Value = serde_json::from_slice(&read.stdout).unwrap();
    assert_eq!(
        STANDARD
            .decode(content["content_base64"].as_str().unwrap())
            .unwrap(),
        b"initial\n"
    );
    let archive: Value = serde_json::from_slice(&collected.stdout).unwrap();
    assert!(
        archive["manifest"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "json.py"),
        "the untrusted source file is ordinary collected data"
    );
}
