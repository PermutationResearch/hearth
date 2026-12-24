//! Selected-file contracts through the shipped capture script and real Git.
//! The local executor is a test seam, not native VM or UID isolation evidence.
use crate::common;
#[path = "fixtures/heartbox_review_db.rs"]
mod db_fixture;
#[path = "fixtures/heartbox_publication_support.rs"]
mod fixture;
#[path = "fixtures/heartbox_review_frontdoors.rs"]
mod frontdoors;
#[path = "fixtures/heartbox_review_migration_cases.rs"]
mod migration_cases;
#[path = "fixtures/heartbox_publication_cases.rs"]
mod publication_cases;
#[path = "fixtures/heartbox_review_store_cases.rs"]
mod store_cases;
#[path = "fixtures/heartbox_review_support.rs"]
mod support;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hearth_control::heartbox::review_capture;
use hearth_control::heartbox::review_types::{self, ReviewPackage};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{World, commit, git, git_text};
use tokio::sync::watch;
use uuid::Uuid;

async fn capture(world: &World, paths: &[&str]) -> ReviewPackage {
    let paths = paths.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
    let (argv, input) =
        review_capture::arguments(world.worker.to_str().unwrap(), &world.base, &paths).unwrap();
    let (_held, mut cancel) = watch::channel(false);
    let output = world
        .executor
        .run(
            &argv,
            &input,
            Duration::from_secs(20),
            &mut cancel,
            &world.worker,
        )
        .await
        .unwrap();
    assert_eq!(
        output.status,
        Some(0),
        "capture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.timed_out && !output.cancelled && output.dropped == 0);
    let mut value: Value = serde_json::from_slice(&output.stdout).unwrap();
    value["format"] = json!(review_types::FORMAT);
    value["session_id"] = json!(Uuid::new_v4());
    value["review_id"] = json!(Uuid::new_v4());
    value["generation"] = json!(0);
    let package: ReviewPackage = serde_json::from_value(value).unwrap();
    package.validate().unwrap();
    package
}
async fn refused(world: &World, paths: Vec<String>) {
    if let Ok((argv, input)) =
        review_capture::arguments(world.worker.to_str().unwrap(), &world.base, &paths)
    {
        let (_held, mut cancel) = watch::channel(false);
        let out = world
            .executor
            .run(
                &argv,
                &input,
                Duration::from_secs(20),
                &mut cancel,
                &world.worker,
            )
            .await
            .unwrap();
        assert_ne!(
            out.status,
            Some(0),
            "selection unexpectedly accepted: {paths:?}"
        );
        assert!(
            out.stdout.is_empty(),
            "failed capture must not emit a partial package"
        );
    }
}
fn image(package: &ReviewPackage, path: &str, side: &str) -> Vec<u8> {
    package
        .selected_image(path, side)
        .unwrap()
        .content()
        .unwrap()
}
fn file<'a>(metadata: &'a Value, path: &str) -> &'a Value {
    metadata["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == path)
        .unwrap()
}

#[tokio::test]
async fn formatter_binary_delete_rename_and_mode_review_use_the_seed_without_mutating_checkout() {
    let world = World::new(&[
        ("format.rs", b"fn main(){println!(\"seed\");}\n"),
        ("data.bin", b"\0old\xff"),
        ("delete.txt", b"delete me\n"),
        ("old.txt", b"rename me\n"),
        ("run.sh", b"#!/bin/sh\nprintf seed\\n\n"),
        ("unselected", b"seed unselected\n"),
    ]);
    std::fs::write(
        world.worker.join("format.rs"),
        b"fn main(){println!(\"intermediate HEAD\");}\n",
    )
    .unwrap();
    commit(&world.worker, "workspace HEAD is not the admitted base");
    let formatted = b"fn main() {\n    println!(\"seed\");\n}\n";
    let binary = b"\0new\xff\xfe";
    std::fs::write(world.worker.join("format.rs"), formatted).unwrap();
    std::fs::write(world.worker.join("data.bin"), binary).unwrap();
    std::fs::remove_file(world.worker.join("delete.txt")).unwrap();
    std::fs::rename(world.worker.join("old.txt"), world.worker.join("new.txt")).unwrap();
    std::fs::set_permissions(
        world.worker.join("run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(world.worker.join("unselected"), b"staged unrelated edit\n").unwrap();
    git(&world.worker, &["add", "--", "unselected"]);
    let marker = world.root.join("untrusted-config-executed");
    git(
        &world.worker,
        &[
            "config",
            "filter.review.clean",
            &format!("touch '{}'; cat", marker.display()),
        ],
    );
    std::fs::write(
        world.worker.join(".gitattributes"),
        b"format.rs filter=review\n",
    )
    .unwrap();
    let before = ["HEAD", "index", "config"]
        .map(|p| std::fs::read(world.worker.join(".git").join(p)).unwrap());
    let package = capture(
        &world,
        &[
            "format.rs",
            "data.bin",
            "delete.txt",
            "old.txt",
            "new.txt",
            "run.sh",
        ],
    )
    .await;
    let metadata = package.metadata().unwrap();
    assert_eq!(package.base, world.base);
    assert_eq!(
        image(&package, "format.rs", "before"),
        b"fn main(){println!(\"seed\");}\n"
    );
    assert_eq!(image(&package, "format.rs", "after"), formatted);
    assert_eq!(image(&package, "data.bin", "after"), binary);
    assert_eq!(file(&metadata, "data.bin")["kind"], "binary");
    assert_eq!(file(&metadata, "delete.txt")["status"], "deleted");
    assert_eq!(file(&metadata, "old.txt")["status"], "deleted");
    assert_eq!(file(&metadata, "new.txt")["status"], "added");
    assert_eq!(image(&package, "new.txt", "after"), b"rename me\n");
    assert_eq!(file(&metadata, "run.sh")["before"]["mode"], 0o100644);
    assert_eq!(file(&metadata, "run.sh")["after"]["mode"], 0o100755);
    assert_eq!(
        ["HEAD", "index", "config"]
            .map(|p| std::fs::read(world.worker.join(".git").join(p)).unwrap()),
        before,
        "review must not rewrite HEAD/index/config"
    );
    assert_eq!(
        std::fs::read(world.worker.join("unselected")).unwrap(),
        b"staged unrelated edit\n"
    );
    assert!(
        !marker.exists(),
        "workspace filters cannot execute in the trusted capture"
    );
    assert!(!package.files.iter().any(|f| f.path == "unselected"));
    assert!(!metadata.to_string().contains("content_base64"));
    assert_eq!(
        metadata["sha256"],
        format!("{:x}", Sha256::digest(package.canonical_bytes().unwrap()))
    );
    let bundle = world.root.join("review.bundle");
    std::fs::write(&bundle, package.bundle().unwrap()).unwrap();
    git(
        &world.canonical,
        &["bundle", "verify", bundle.to_str().unwrap()],
    );
    assert_eq!(
        git_text(&world.canonical, &["rev-parse", "HEAD"]),
        world.base
    );
}

#[tokio::test]
async fn capture_refuses_directory_expansion_aliases_and_nonliteral_selections() {
    let world = World::new(&[("tracked", b"seed"), ("nested/file", b"nested")]);
    let outside = world.root.join("outside");
    std::fs::write(&outside, b"outside").unwrap();
    std::os::unix::fs::symlink(&outside, world.worker.join("escape")).unwrap();
    std::os::unix::fs::symlink(world.worker.join(".git"), world.worker.join("metadata")).unwrap();
    for paths in [
        vec!["nested"],
        vec!["escape"],
        vec!["metadata/config"],
        vec![".git/config"],
        vec!["../outside"],
        vec!["./tracked"],
        vec!["nested//file"],
        vec!["track*"],
        vec!["tracked", "tracked"],
        vec!["missing"],
    ] {
        refused(&world, paths.into_iter().map(str::to_owned).collect()).await;
    }
    refused(&world, (0..65).map(|n| format!("file-{n}")).collect()).await;
    assert_eq!(std::fs::read(outside).unwrap(), b"outside");
}

#[tokio::test]
async fn capture_refuses_gitlinks_and_export_limits_without_partial_packages() {
    let mut world = World::new(&[("tracked", b"seed")]);
    git(
        &world.canonical,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},vendor", world.base),
        ],
    );
    git(
        &world.canonical,
        &["commit", "-qm", "seed contains a submodule entry"],
    );
    world.base = git_text(&world.canonical, &["rev-parse", "HEAD"]);
    git(&world.worker, &["fetch", "--quiet", "origin"]);
    git(&world.worker, &["reset", "--hard", &world.base]);
    refused(&world, vec!["vendor".into()]).await;
    std::fs::write(world.worker.join("large"), vec![b'X'; 1024 * 1024 + 1]).unwrap();
    refused(&world, vec!["large".into()]).await;
    std::fs::write(world.worker.join("large"), vec![0u8; 1024 * 1024]).unwrap();
    let exact = capture(&world, &["large"]).await;
    assert_eq!(image(&exact, "large", "after").len(), 1024 * 1024);
    let bytes = vec![0u8; 400 * 1024];
    let aggregate = World::new(&[("a.bin", &bytes), ("b.bin", &bytes)]);
    for name in ["a.bin", "b.bin"] {
        std::fs::write(aggregate.worker.join(name), vec![1u8; 400 * 1024]).unwrap();
    }
    refused(&aggregate, vec!["a.bin".into(), "b.bin".into()]).await;
}

#[tokio::test]
async fn review_metadata_bounds_unicode_diff_and_classifies_exact_binary_images() {
    let before = "unchanged é line\n".repeat(1800);
    let after = "formatted β line\n".repeat(1800);
    let world = World::new(&[("long.txt", before.as_bytes()), ("binary", b"plain before")]);
    std::fs::write(world.worker.join("long.txt"), after.as_bytes()).unwrap();
    std::fs::write(world.worker.join("binary"), [0xff, 0]).unwrap();
    let package = capture(&world, &["long.txt", "binary"]).await;
    let metadata = package.metadata().unwrap();
    assert_eq!(file(&metadata, "long.txt")["kind"], "text");
    assert_eq!(file(&metadata, "long.txt")["truncated"], true);
    assert!(file(&metadata, "long.txt")["diff"].as_str().unwrap().len() <= 16 * 1024);
    assert_eq!(file(&metadata, "binary")["kind"], "binary");
    assert_eq!(image(&package, "long.txt", "after"), after.as_bytes());
    let mut another = package.clone();
    another.session_id = Uuid::new_v4();
    assert_ne!(
        another.metadata().unwrap()["manifest_sha256"],
        metadata["manifest_sha256"],
        "origin identity belongs to the immutable manifest"
    );
}

#[tokio::test]
async fn portable_package_validation_refuses_forged_identity_bytes_and_selection() {
    let world = World::new(&[("a", b"before"), ("b", b"unchanged")]);
    std::fs::write(world.worker.join("a"), b"after").unwrap();
    let package = capture(&world, &["a", "b"]).await;
    let mut variants = Vec::new();
    let mut bad = package.clone();
    bad.session_id = Uuid::nil();
    variants.push(bad);
    let mut bad = package.clone();
    bad.generation = -1;
    variants.push(bad);
    let mut bad = package.clone();
    bad.base = "A".repeat(40);
    variants.push(bad);
    let mut bad = package.clone();
    bad.files.reverse();
    variants.push(bad);
    let mut bad = package.clone();
    bad.files[1] = bad.files[0].clone();
    variants.push(bad);
    let mut bad = package.clone();
    bad.files[0].after.as_mut().unwrap().sha256 = "0".repeat(64);
    variants.push(bad);
    let mut bad = package.clone();
    bad.files[0].after.as_mut().unwrap().bytes += 1;
    variants.push(bad);
    let mut bad = package.clone();
    bad.files[0].after.as_mut().unwrap().mode = 0o120000;
    variants.push(bad);
    let mut bad = package.clone();
    bad.files[0].before = None;
    bad.files[0].after = None;
    variants.push(bad);
    for bad in variants {
        assert!(bad.validate().is_err(), "forged package unexpectedly valid");
    }
    let mut unknown = serde_json::to_value(&package).unwrap();
    unknown["unexpected"] = json!(true);
    assert!(serde_json::from_value::<ReviewPackage>(unknown).is_err());
    let decoded: ReviewPackage =
        serde_json::from_slice(&package.canonical_bytes().unwrap()).unwrap();
    assert_eq!(decoded, package);
    assert_eq!(
        STANDARD
            .decode(&package.files[0].after.as_ref().unwrap().content_base64)
            .unwrap(),
        b"after"
    );
}

#[tokio::test]
async fn exactly_sixty_four_selected_files_preserve_explicit_unchanged_entries() {
    let files = (0..64)
        .map(|n| (format!("file-{n:02}"), b"seed\n".to_vec()))
        .collect::<Vec<_>>();
    let references = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect::<Vec<_>>();
    let world = World::new(&references);
    std::fs::write(world.worker.join("file-00"), b"after\n").unwrap();
    let selected = files
        .iter()
        .map(|(path, _)| path.as_str())
        .collect::<Vec<_>>();
    let package = capture(&world, &selected).await;
    let metadata = package.metadata().unwrap();
    assert_eq!(package.files.len(), 64);
    assert_eq!(file(&metadata, "file-00")["status"], "modified");
    assert_eq!(file(&metadata, "file-63")["status"], "unchanged");
}
