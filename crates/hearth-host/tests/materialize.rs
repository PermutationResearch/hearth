//! Materializing a staged artifact, and recovering imports (host/images.rs):
//! the host checks its own copy of an artifact against the manifest digest
//! it was given and against this host's system before it creates anything;
//! an import removes only what it made; an interrupted one is finished or
//! rolled back; asking again returns the same receipt.
mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TempDir;
use hearth_host::artifact::Receipt;
use hearth_host::host::{CreateRequest, Host, HostConfig, Recovery, RootfsSource};
use hearth_host::sys::{FakeSys, Sys};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const X86_64: u16 = 62;
const AARCH64: u16 = 183;

fn host(tmp: &TempDir) -> Host<FakeSys> {
    Host::new(
        HostConfig {
            root: tmp.0.join("state"),
            pool: "tank".into(),
            firecracker: "firecracker".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        FakeSys::new(),
    )
    .unsafe_direct_development()
}

#[test]
fn unstage_preserves_artifact_when_import_inventory_cannot_be_read() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let id = "a".repeat(32);
    let staged = host.layout().staged(&id);
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join("data"), b"keep").unwrap();
    fs::write(host.layout().imports_dir(), b"not a directory").unwrap();

    assert!(host.unstage(&id).is_err());
    assert_eq!(fs::read(staged.join("data")).unwrap(), b"keep");
}

/// The next probe for image `name`'s dataset finds none.
fn absent(host: &Host<FakeSys>, name: &str) {
    host.sys().fail_next(
        &format!("zfs list -H -o name tank/images/{name}"),
        "dataset does not exist",
        1,
    );
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An ext4 filesystem as far as its superblock magic goes.
fn ext4() -> Vec<u8> {
    let mut bytes = vec![0u8; 4096];
    bytes[1080] = 0x53;
    bytes[1081] = 0xEF;
    bytes
}

/// A 64-bit little-endian ELF executable header for `machine`.
fn elf(machine: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes.extend_from_slice(b"kernel text");
    bytes
}

/// A build's output directory for image `name`: an ext4 rootfs, an x86_64
/// kernel, and the manifest naming them (returned, not yet written).
fn build(tmp: &TempDir, name: &str) -> (PathBuf, Value) {
    let dir = tmp.0.join(format!("build-{name}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("rootfs.ext4"), ext4()).unwrap();
    fs::write(dir.join("vmlinux"), elf(X86_64)).unwrap();
    let manifest = json!({
        "version": 1,
        "image": {"name": name, "os": "nixos", "size_gib": 2},
        "system": "x86_64-linux",
        "rootfs": {"file": "rootfs.ext4", "format": "ext4", "sha256": sha(&ext4())},
        "kernel": {"file": "vmlinux", "sha256": sha(&elf(X86_64))},
        "provenance": {
            "source_revision": "a".repeat(40),
            "guest_lock_sha256": "b".repeat(64),
            "tools": {"nix": "2.34.9"},
            "outputs": {"rootfs": format!("/nix/store/{}-rootfs", "c".repeat(32))},
            "signatures": ["hearth-builder-1:c2lnbmF0dXJl"],
            "verification": ["nix copy --from verified the signature"],
        },
    });
    (dir, manifest)
}

/// Write `manifest` into `dir`; its digest, as the build would hand it on.
fn write_manifest(dir: &Path, manifest: &Value) -> String {
    let bytes = serde_json::to_vec_pretty(manifest).unwrap();
    fs::write(dir.join("manifest.json"), &bytes).unwrap();
    sha(&bytes)
}

/// Stage image `name`'s build: (artifact id, manifest digest, manifest).
fn staged(host: &Host<FakeSys>, tmp: &TempDir, name: &str) -> (String, String, Value) {
    let (dir, manifest) = build(tmp, name);
    let digest = write_manifest(&dir, &manifest);
    let id = host.stage_image(&dir).expect("stage");
    (id, digest, manifest)
}

fn materialized(host: &Host<FakeSys>, tmp: &TempDir, name: &str) -> (String, Receipt) {
    let (id, digest, _) = staged(host, tmp, name);
    absent(host, name);
    let receipt = host.materialize(&id, &digest).expect("materialize");
    (id, receipt)
}

fn calls_starting(host: &Host<FakeSys>, prefix: &str) -> Vec<String> {
    host.sys()
        .calls()
        .into_iter()
        .filter(|c| c.starts_with(prefix))
        .collect()
}

#[test]
fn a_staged_artifact_becomes_an_image_with_its_receipt() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let (id, digest, manifest) = staged(&host, &tmp, "nixos");
    absent(&host, "nixos");
    let receipt = host.materialize(&id, &digest).unwrap();

    assert_eq!(
        (receipt.artifact.as_str(), receipt.manifest_sha256.as_str()),
        (id.as_str(), digest.as_str())
    );
    assert_eq!(receipt.dataset, "tank/images/nixos");
    assert_eq!(receipt.system, "x86_64-linux");
    assert_eq!(
        serde_json::to_value(&receipt.provenance).unwrap(),
        manifest["provenance"],
        "the provenance is recorded as given"
    );
    // The record machines are made from, and its kernel, named for the import.
    assert_eq!(host.images().unwrap(), vec![receipt.image.clone()]);
    assert_eq!(receipt.image.os, "nixos");
    let kernel = host
        .layout()
        .images_dir()
        .join(format!("nixos.{}.vmlinux", receipt.import));
    assert_eq!(receipt.image.kernel_path, kernel);
    assert_eq!(fs::read(&kernel).unwrap(), elf(X86_64));
    // The dataset carries the import that made it.
    assert_eq!(
        calls_starting(&host, "zfs create"),
        vec![format!(
            "zfs create -s -V 2G -o hearth:import={} -o volblocksize=16K \
             -o volmode=dev -o compression=lz4 tank/images/nixos",
            receipt.import
        )]
    );
    // Done: the receipt is kept; the staged copy and the attempt are gone.
    assert_eq!(host.receipt(&id).unwrap(), receipt);
    assert!(!host.layout().staged(&id).exists());
    assert!(host.import_attempts().unwrap().is_empty());
}

#[test]
fn asking_again_returns_the_same_receipt_and_imports_nothing() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let (id, receipt) = materialized(&host, &tmp, "nixos");
    host.sys().clear_calls();
    assert_eq!(
        host.materialize(&id, &receipt.manifest_sha256).unwrap(),
        receipt
    );
    assert!(
        host.sys().calls().is_empty(),
        "nothing ran: {:?}",
        host.sys().calls()
    );
    let other = sha(b"another manifest");
    let err = host.materialize(&id, &other).unwrap_err();
    assert!(
        err.message().contains("was materialized from manifest"),
        "{err}"
    );
}

/// Each check `materialize` makes, on an artifact staged as built and then
/// changed in one way: refused with its reason, before anything is created.
#[test]
fn a_staged_artifact_is_checked_before_anything_is_created() {
    type Change = fn(&Path, &mut Value, &Host<FakeSys>, &TempDir);
    let cases: Vec<(&str, Change, &str)> = vec![
        (
            "a rootfs that is not the manifest's",
            |dir, _, _, _| fs::write(dir.join("rootfs.ext4"), [ext4(), vec![1]].concat()).unwrap(),
            "rootfs.ext4 does not match the manifest's sha256",
        ),
        (
            "a kernel that is not the manifest's",
            |dir, _, _, _| {
                let patched = [elf(X86_64), b"patched".to_vec()].concat();
                fs::write(dir.join("vmlinux"), patched).unwrap();
            },
            "vmlinux does not match the manifest's sha256",
        ),
        (
            "an artifact for another system",
            |dir, m, _, _| {
                fs::write(dir.join("vmlinux"), elf(AARCH64)).unwrap();
                m["kernel"]["sha256"] = json!(sha(&elf(AARCH64)));
                m["system"] = json!("aarch64-linux");
            },
            "is built for aarch64-linux; this host runs x86_64-linux guests",
        ),
        (
            "a kernel for another system than the manifest says",
            |dir, m, _, _| {
                fs::write(dir.join("vmlinux"), elf(AARCH64)).unwrap();
                m["kernel"]["sha256"] = json!(sha(&elf(AARCH64)));
            },
            "kernel vmlinux is built for aarch64-linux, not x86_64-linux",
        ),
        (
            "a kernel of no known format",
            |dir, m, _, _| {
                fs::write(dir.join("vmlinux"), b"not a kernel").unwrap();
                m["kernel"]["sha256"] = json!(sha(b"not a kernel"));
            },
            "cannot tell what system kernel vmlinux is for",
        ),
        (
            "a rootfs of another format than the manifest says",
            |_, m, _, _| m["rootfs"]["format"] = json!("squashfs"),
            "rootfs.ext4 is not the Squashfs filesystem the manifest names",
        ),
        (
            "an empty rootfs",
            |dir, m, _, _| {
                fs::write(dir.join("rootfs.ext4"), b"").unwrap();
                m["rootfs"]["sha256"] = json!(sha(b""));
            },
            "rootfs.ext4 is 0 bytes",
        ),
        (
            "an image name already taken",
            |_, _, host, tmp| {
                let kernel = tmp.0.join("operator-kernel");
                fs::write(&kernel, elf(X86_64)).unwrap();
                absent(host, "nixos");
                host.image_import(
                    "nixos",
                    "nixos",
                    &kernel,
                    &RootfsSource::Squashfs(tmp.0.join("x")),
                    2,
                )
                .unwrap();
            },
            "image nixos already exists",
        ),
        (
            "an image name held by an interrupted import",
            |_, _, host, tmp| {
                let kernel = tmp.0.join("operator-kernel");
                fs::write(&kernel, elf(X86_64)).unwrap();
                absent(host, "nixos");
                host.sys().crash_at("import-volume");
                let crashed = catch_unwind(AssertUnwindSafe(|| {
                    host.image_import(
                        "nixos",
                        "nixos",
                        &kernel,
                        &RootfsSource::Squashfs(tmp.0.join("x")),
                        2,
                    )
                }));
                assert!(crashed.is_err(), "the import was to crash");
            },
            "image name nixos is held by an interrupted import",
        ),
    ];
    let mut failed = Vec::new();
    for (case, change, want) in cases {
        let tmp = TempDir::new();
        let host = host(&tmp);
        let (dir, mut manifest) = build(&tmp, "nixos");
        change(&dir, &mut manifest, &host, &tmp);
        let digest = write_manifest(&dir, &manifest);
        let id = host.stage_image(&dir).expect(case);
        let attempts = host.import_attempts().unwrap();
        let images = host.images().unwrap();
        // Were a check skipped, the import would go ahead.
        absent(&host, "nixos");
        host.sys().clear_calls();
        match host.materialize(&id, &digest) {
            Ok(_) => failed.push(format!("{case}: materialized")),
            Err(err) if !err.message().contains(want) => {
                failed.push(format!("{case}: refused as {err:?}, not {want:?}"))
            }
            Err(_) => {}
        }
        let created = calls_starting(&host, "zfs create");
        if !created.is_empty() {
            failed.push(format!("{case}: created {created:?}"));
        }
        if host.images().unwrap() != images || host.import_attempts().unwrap() != attempts {
            failed.push(format!("{case}: left an image or an import behind"));
        }
        if !host.layout().staged(&id).exists() {
            failed.push(format!("{case}: the staged copy is gone"));
        }
    }
    // The digest the requester expects must be the staged manifest's.
    let tmp = TempDir::new();
    let host = host(&tmp);
    let (id, _, _) = staged(&host, &tmp, "nixos");
    absent(&host, "nixos");
    match host.materialize(&id, &sha(b"what the build wrote")) {
        Err(err) if err.message().contains("is not the one expected") => {}
        other => failed.push(format!("an unexpected manifest: {other:?}")),
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// What `stage` refuses: a manifest that is not strictly one, and payloads
/// that are not regular files named inside the artifact.
#[test]
fn staging_takes_only_a_strict_manifest_and_regular_files_inside_the_artifact() {
    type Change = fn(&Path, &mut Value);
    let cases: Vec<(&str, Change, &str)> = vec![
        (
            "an unknown manifest field",
            |_, m| m["signed_by"] = json!("someone"),
            "unknown field `signed_by`",
        ),
        (
            "a payload outside the artifact",
            |dir, m| {
                fs::write(dir.join("../outside.ext4"), ext4()).unwrap();
                m["rootfs"]["file"] = json!("../outside.ext4");
            },
            "invalid rootfs file name",
        ),
        (
            "a payload that is a symlink",
            |dir, _| {
                fs::rename(dir.join("rootfs.ext4"), dir.join("real.ext4")).unwrap();
                std::os::unix::fs::symlink(dir.join("real.ext4"), dir.join("rootfs.ext4")).unwrap();
            },
            "is not a regular file",
        ),
        (
            "a rootfs larger than the image",
            |dir, m| {
                m["image"]["size_gib"] = json!(1);
                let file = fs::File::create(dir.join("rootfs.ext4")).unwrap();
                file.set_len((1 << 30) + 1).unwrap();
            },
            "at most 1073741824",
        ),
        (
            "an unsupported system",
            |_, m| m["system"] = json!("riscv64-linux"),
            "unsupported system",
        ),
        (
            "an unknown guest os",
            |_, m| m["image"]["os"] = json!("windows"),
            "unsupported image os",
        ),
        (
            "a source revision that is not a commit",
            |_, m| m["provenance"]["source_revision"] = json!("HEAD"),
            "source_revision",
        ),
        (
            "an output outside the Nix store",
            |_, m| m["provenance"]["outputs"]["rootfs"] = json!("/tmp/rootfs"),
            "is not a Nix store path",
        ),
    ];
    let mut failed = Vec::new();
    for (case, change, want) in cases {
        let tmp = TempDir::new();
        let host = host(&tmp);
        let (dir, mut manifest) = build(&tmp, "nixos");
        change(&dir, &mut manifest);
        write_manifest(&dir, &manifest);
        match host.stage_image(&dir) {
            Ok(id) => failed.push(format!("{case}: staged as {id}")),
            Err(err) if !err.message().contains(want) => {
                failed.push(format!("{case}: refused as {err:?}, not {want:?}"))
            }
            Err(_) => {}
        }
        let left = fs::read_dir(host.layout().staging_dir())
            .map(|d| d.count())
            .unwrap_or(0);
        if left != 0 {
            failed.push(format!("{case}: left {left} staged copies"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn the_staged_copy_is_the_hosts_own() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let (dir, manifest) = build(&tmp, "nixos");
    let digest = write_manifest(&dir, &manifest);
    let id = host.stage_image(&dir).unwrap();
    // The requester changes its files in place after handing them over.
    fs::OpenOptions::new()
        .write(true)
        .open(dir.join("rootfs.ext4"))
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"changed"))
        .unwrap();
    let staged = host.layout().staged(&id);
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&host.layout().staging_dir()), 0o700);
    assert_eq!(mode(&staged.join("rootfs.ext4")), 0o444);
    absent(&host, "nixos");
    let receipt = host.materialize(&id, &digest).unwrap();
    assert_eq!(receipt.rootfs.sha256, sha(&ext4()));
}

/// A crash at each durable step of a staged import: the import stays
/// recorded and holds its name; asking again finishes it once its record
/// was written, and otherwise removes what it made and imports anew.
#[test]
fn an_interrupted_import_is_finished_or_rolled_back() {
    let steps = [
        ("import-recorded", false),
        ("import-volume", false),
        ("import-kernel", false),
        ("import-record", true),
        ("import-receipt", true),
    ];
    for (step, committed) in steps {
        let tmp = TempDir::new();
        let host = host(&tmp);
        let (id, digest, _) = staged(&host, &tmp, "nixos");
        absent(&host, "nixos");
        host.sys().crash_at(step);
        let crashed = catch_unwind(AssertUnwindSafe(|| host.materialize(&id, &digest)));
        assert!(crashed.is_err(), "{step}: the import was to crash");
        let attempts = host.import_attempts().unwrap();
        assert_eq!(attempts.len(), 1, "{step}: the import stays recorded");
        let token = attempts[0].token.clone();
        let kernel = attempts[0].image.kernel_path.clone();
        let operator = tmp.0.join("operator-kernel");
        fs::write(&operator, elf(X86_64)).unwrap();
        assert!(
            host.image_import(
                "nixos",
                "nixos",
                &operator,
                &RootfsSource::Squashfs(tmp.0.join("x")),
                2
            )
            .is_err(),
            "{step}: its name is held"
        );

        host.sys().clear_calls();
        if !committed {
            absent(&host, "nixos");
        }
        let receipt = host.materialize(&id, &digest).unwrap();
        let destroyed = calls_starting(&host, "zfs destroy");
        if committed {
            assert_eq!(
                receipt.import, token,
                "{step}: the interrupted import is finished"
            );
            assert!(destroyed.is_empty(), "{step}: {destroyed:?}");
            assert!(calls_starting(&host, "zfs create").is_empty(), "{step}");
        } else {
            assert_ne!(receipt.import, token, "{step}: imported anew");
            assert!(!kernel.exists(), "{step}: its kernel file is removed");
            let made_volume = step != "import-recorded";
            assert_eq!(
                destroyed,
                if made_volume {
                    vec!["zfs destroy -r tank/images/nixos".to_string()]
                } else {
                    vec![]
                },
                "{step}: only a volume it made is removed"
            );
        }
        assert!(host.import_attempts().unwrap().is_empty(), "{step}");
        assert_eq!(
            host.images().unwrap(),
            vec![receipt.image.clone()],
            "{step}"
        );
        assert!(!host.layout().staged(&id).exists(), "{step}");
    }
}

/// The bug this replaced: a path import whose kernel copy failed after its
/// volume existed kept the volume, and the name could not be imported again.
#[test]
fn a_path_import_that_fails_after_its_volume_removes_what_it_made() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    absent(&host, "ubuntu");
    let err = host
        .image_import(
            "ubuntu",
            "ubuntu",
            &tmp.0.join("no-such-kernel"),
            &RootfsSource::Squashfs(tmp.0.join("rootfs.squashfs")),
            2,
        )
        .unwrap_err();
    assert!(err.message().contains("could not copy kernel"), "{err}");
    assert_eq!(
        calls_starting(&host, "zfs destroy"),
        vec!["zfs destroy -r tank/images/ubuntu"]
    );
    assert!(!host.sys().has_volume("tank/images/ubuntu"));
    assert!(host.import_attempts().unwrap().is_empty());
    assert!(host.images().unwrap().is_empty());

    let kernel = tmp.0.join("vmlinux");
    fs::write(&kernel, elf(X86_64)).unwrap();
    absent(&host, "ubuntu");
    host.image_import(
        "ubuntu",
        "ubuntu",
        &kernel,
        &RootfsSource::Squashfs(tmp.0.join("rootfs.squashfs")),
        2,
    )
    .unwrap();
}

#[test]
fn a_failed_import_leaves_a_dataset_it_did_not_make() {
    for owner in [
        "hearth:import=00000000000000000000000000000abc",
        "other:tag=1",
    ] {
        let tmp = TempDir::new();
        let host = host(&tmp);
        // Made by someone else between the name check and the create.
        host.sys()
            .run(
                "zfs",
                &[
                    "create",
                    "-s",
                    "-V",
                    "2G",
                    "-o",
                    owner,
                    "tank/images/ubuntu",
                ],
            )
            .unwrap();
        absent(&host, "ubuntu");
        host.sys().fail_next(
            "zfs create -s -V 2G -o hearth:import=",
            "dataset already exists",
            1,
        );
        host.sys().clear_calls();
        let kernel = tmp.0.join("vmlinux");
        fs::write(&kernel, elf(X86_64)).unwrap();
        let err = host
            .image_import(
                "ubuntu",
                "ubuntu",
                &kernel,
                &RootfsSource::Squashfs(tmp.0.join("rootfs.squashfs")),
                2,
            )
            .unwrap_err();
        assert!(err.message().contains("dataset already exists"), "{err}");
        assert!(calls_starting(&host, "zfs destroy").is_empty(), "{owner}");
        assert!(host.sys().has_volume("tank/images/ubuntu"), "{owner}");
        assert!(host.import_attempts().unwrap().is_empty(), "{owner}");
    }
}

#[test]
fn an_uncertain_helper_keeps_the_import_until_reboot_and_reconciliation() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let rootfs = tmp.0.join("rootfs.ext4");
    fs::write(&rootfs, ext4()).unwrap();
    let kernel = tmp.0.join("vmlinux");
    fs::write(&kernel, elf(X86_64)).unwrap();
    absent(&host, "nixos");
    host.sys().fail_next("guestfs grow", "helper lost", 1);
    let err = host
        .image_import("nixos", "nixos", &kernel, &RootfsSource::Ext4(rootfs), 2)
        .unwrap_err();
    assert!(err.message().contains("keeping import"), "{err}");
    let attempts = host.import_attempts().unwrap();
    assert_eq!(attempts.len(), 1);
    assert!(host.sys().has_volume("tank/images/nixos"));
    assert!(calls_starting(&host, "zfs destroy").is_empty());

    let token = &attempts[0].token;
    assert!(
        host.recover_import(token).is_err(),
        "not before reconciliation"
    );
    assert!(host.sys().has_volume("tank/images/nixos"));
    host.sys().simulate_reboot();
    host.reconcile_filesystem().unwrap();
    assert_eq!(host.recover_import(token).unwrap(), Recovery::RolledBack);
    assert!(!host.sys().has_volume("tank/images/nixos"));
    assert!(host.import_attempts().unwrap().is_empty());
}

#[test]
fn recovery_by_token_finishes_or_rolls_back_a_path_import() {
    for (step, committed) in [("import-kernel", false), ("import-record", true)] {
        let tmp = TempDir::new();
        let host = host(&tmp);
        let kernel = tmp.0.join("vmlinux");
        fs::write(&kernel, elf(X86_64)).unwrap();
        absent(&host, "ubuntu");
        host.sys().crash_at(step);
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            host.image_import(
                "ubuntu",
                "ubuntu",
                &kernel,
                &RootfsSource::Squashfs(tmp.0.join("rootfs.squashfs")),
                2,
            )
        }));
        assert!(crashed.is_err(), "{step}");
        let attempt = host.import_attempts().unwrap().remove(0);
        let recovered = host.recover_import(&attempt.token).unwrap();
        if committed {
            assert_eq!(
                recovered,
                Recovery::Finished {
                    image: attempt.image.clone()
                }
            );
            assert_eq!(host.images().unwrap(), vec![attempt.image.clone()]);
            assert!(attempt.image.kernel_path.exists(), "{step}");
        } else {
            assert_eq!(recovered, Recovery::RolledBack);
            assert!(host.images().unwrap().is_empty());
            assert!(!attempt.image.kernel_path.exists(), "{step}");
            assert!(!host.sys().has_volume("tank/images/ubuntu"), "{step}");
        }
        assert!(host.import_attempts().unwrap().is_empty(), "{step}");
        let again = host.recover_import(&attempt.token).unwrap_err();
        assert!(again.message().contains("no interrupted import"), "{again}");
    }
}

#[test]
fn unstage_removes_a_staged_artifact_but_not_one_being_imported() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let (id, digest, _) = staged(&host, &tmp, "nixos");
    absent(&host, "nixos");
    host.sys().crash_at("import-volume");
    assert!(catch_unwind(AssertUnwindSafe(|| host.materialize(&id, &digest))).is_err());
    let err = host.unstage(&id).unwrap_err();
    assert!(err.message().contains("interrupted import"), "{err}");
    assert!(host.layout().staged(&id).exists());

    let (other, _, _) = staged(&host, &tmp, "ubuntu");
    host.unstage(&other).unwrap();
    assert!(!host.layout().staged(&other).exists());
    let err = host.unstage(&other).unwrap_err();
    assert!(err.message().contains("is not staged"), "{err}");
}

/// A materialized image is private: a machine is made from it only by a
/// request naming its artifact, and to any other it does not exist. The
/// receipt is served over RPC for the control plane to record.
#[test]
fn a_materialized_image_is_used_only_by_naming_its_artifact() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    let (id, receipt) = materialized(&host, &tmp, "nixos");
    assert_eq!(receipt.image.artifact.as_deref(), Some(id.as_str()));
    let operator = tmp.0.join("operator-kernel");
    fs::write(&operator, elf(X86_64)).unwrap();
    absent(&host, "ubuntu");
    let public = host
        .image_import(
            "ubuntu",
            "ubuntu",
            &operator,
            &RootfsSource::Squashfs(tmp.0.join("x")),
            2,
        )
        .unwrap();
    assert_eq!(public.artifact, None, "an operator's import is public");

    let create = |name: &str, image: &str, artifact: Option<&str>| {
        host.sys().fail_next(
            &format!("zfs list -H -o name tank/machines/{name}"),
            "dataset does not exist",
            1,
        );
        host.create(&CreateRequest {
            name: name.into(),
            image: image.into(),
            vcpus: 1,
            mem_mib: 512,
            disk_gib: None,
            cert_access: None,
            artifact: artifact.map(str::to_string),
        })
    };
    let missing = create("m0", "never-imported", None).unwrap_err();
    for (name, artifact) in [("m1", None), ("m2", Some("0".repeat(32)))] {
        let err = create(name, "nixos", artifact.as_deref()).unwrap_err();
        assert_eq!(
            err.message().replace("nixos", "never-imported"),
            missing.message(),
            "{name}: refused exactly as a missing image"
        );
    }
    let err = create("m3", "ubuntu", Some(&id)).unwrap_err();
    assert!(err.message().contains("no image named ubuntu"), "{err}");
    assert_eq!(create("m4", "nixos", Some(&id)).unwrap().image, "nixos");
    assert_eq!(create("m5", "ubuntu", None).unwrap().image, "ubuntu");

    let reply: Value = serde_json::from_str(&hearth_host::rpc::handle_json(
        &host,
        &json!({"op": "receipt", "artifact": id}).to_string(),
    ))
    .unwrap();
    assert_eq!(reply["result"], serde_json::to_value(&receipt).unwrap());
    let images: Value =
        serde_json::from_str(&hearth_host::rpc::handle_json(&host, r#"{"op":"images"}"#)).unwrap();
    let artifacts: Vec<&Value> = images["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["artifact"])
        .collect();
    assert_eq!(artifacts, vec![&json!(id), &Value::Null], "nixos, ubuntu");
}

#[test]
fn failed_import_inventory_is_not_treated_as_empty() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    assert!(host.import_attempts().unwrap().is_empty());
    fs::create_dir_all(tmp.0.join("state")).unwrap();
    fs::write(tmp.0.join("state/imports"), b"not a directory").unwrap();
    assert!(host.import_attempts().is_err());
    let artifact = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let staged = tmp.0.join("state/staging").join(artifact);
    fs::create_dir_all(&staged).unwrap();
    assert!(host.unstage(artifact).is_err());
    assert!(
        staged.exists(),
        "failed inventory must not delete staged data"
    );
}

#[test]
fn failed_machine_inventory_is_not_treated_as_empty() {
    let tmp = TempDir::new();
    let host = host(&tmp);
    assert!(host.list().unwrap().is_empty());
    fs::write(tmp.0.join("state/machines"), b"not a directory").unwrap();
    assert!(host.list().is_err());
}
