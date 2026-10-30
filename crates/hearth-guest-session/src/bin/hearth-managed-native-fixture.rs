//! Explicit root-only qualification driver for the real signed RootService path.
//! Vendor code runs only after the service drops to the disposable fixture UID.
#[cfg(target_os = "linux")]
mod qualification {
    use ed25519_dalek::SigningKey;
    use hearth_guest_session::*;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream, UnixListener};
    use tokio::process::Command;
    use tokio::sync::{Semaphore, watch};
    use tokio::task::JoinSet;
    use uuid::Uuid;

    const INSTALL: &str = "/var/lib/hearth-native-cleanup-20261018";
    const LOGIN: &str = "hthprovider20261018";
    const UID: u32 = 25000;
    const ENTRY: &str = "98235b2d2d6eb3f0162205028d4a1bb5847fa7e41fc1f647ef24b55e26e56275";

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }
    fn pin(path: &Path) -> FilePin {
        let path = std::fs::canonicalize(path).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let mut hash = Sha256::new();
        let mut buf = [0; 65536];
        loop {
            let n = file.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        FilePin {
            path,
            sha256: format!("{:x}", hash.finalize()),
        }
    }
    fn directory(path: &Path, mode: u32) {
        std::fs::create_dir(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    fn write_json(path: &Path, value: &Value, mode: u32) {
        std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    fn source_copy(source: &Path, dest: &Path) -> Value {
        directory(dest, 0o755);
        directory(&dest.join("qualification"), 0o755);
        let mut inputs = Vec::new();
        for relative in [
            "package.json",
            "bundle.ts",
            "launch.ts",
            "runtime-admission.ts",
            "qualification/remaining-native.test.ts",
            "qualification/managed-transport.ts",
            "qualification/native-boundary.ts",
            "qualification/gateway.ts",
        ] {
            let input = source.join(relative);
            let metadata = std::fs::symlink_metadata(&input).unwrap();
            assert!(
                metadata.is_file()
                    && !metadata.file_type().is_symlink()
                    && metadata.len() <= 1024 * 1024,
                "bounded regular qualification input required: {relative}"
            );
            let destination = dest.join(relative);
            std::fs::copy(&input, &destination).unwrap();
            std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o444)).unwrap();
            inputs.push(json!({"path":relative,"sha256":pin(&destination).sha256}));
        }
        std::fs::set_permissions(
            dest.join("qualification"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        json!(inputs)
    }
    async fn bounded_output<R: tokio::io::AsyncRead + Unpin>(
        reader: R,
    ) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        reader.take(1024 * 1024 + 1).read_to_end(&mut bytes).await?;
        Ok(bytes)
    }
    async fn proxy(listener: UnixListener, port: u16, mut stop: watch::Receiver<bool>) {
        let slots = std::sync::Arc::new(Semaphore::new(8));
        let mut transfers = JoinSet::new();
        loop {
            tokio::select! {
                changed=stop.changed()=>{if changed.is_err() || *stop.borrow(){break;}},
                accepted=listener.accept()=>{let Ok((mut socket,_))=accepted else{break;}; let Ok(slot)=slots.clone().try_acquire_owned()else{continue;}; transfers.spawn(async move{let _slot=slot; let _=tokio::time::timeout(Duration::from_secs(75),async{let mut tcp=TcpStream::connect(("127.0.0.1",port)).await?; tokio::io::copy_bidirectional(&mut socket,&mut tcp).await}).await;});},
                _=transfers.join_next(),if !transfers.is_empty()=>{},
            }
        }
        transfers.abort_all();
        while transfers.join_next().await.is_some() {}
    }
    fn count(text: &str, name: &str) -> Option<u64> {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("# {name} ")))
            .and_then(|v| v.trim().parse().ok())
    }

    pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
        assert!(
            std::fs::read_to_string("/proc/self/status")?
                .lines()
                .any(|l| l.starts_with("Uid:\t0\t0\t")),
            "explicit root qualification required"
        );
        let args: Vec<_> = std::env::args_os().collect();
        assert!(
            args.len() == 5 && args[1] == "--source" && args[3] == "--manifest-sha256",
            "usage: hearth-managed-native-fixture --source ACP_SOURCE --manifest-sha256 REVIEWED_DIGEST"
        );
        let expected_manifest = args[4]
            .to_str()
            .filter(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .expect("explicit lowercase SHA256 manifest pin required");
        let source = std::fs::canonicalize(&args[2])?;
        assert!(
            source.join("qualification/managed-transport.ts").is_file(),
            "managed consumer must be frozen before qualification"
        );
        let account = std::fs::read_to_string("/etc/passwd")?;
        assert!(
            account.lines().any(|l| {
                let p: Vec<_> = l.split(':').collect();
                p.len() == 7
                    && p[0] == LOGIN
                    && p[2] == UID.to_string()
                    && p[3] == UID.to_string()
                    && p[5] == format!("/home/{LOGIN}")
                    && p[6] == "/usr/sbin/nologin"
            }),
            "dedicated locked fixture identity required"
        );
        let install = PathBuf::from(INSTALL);
        let marker = install.join("fixture-owner.json");
        let marker_meta = std::fs::symlink_metadata(&marker)?;
        assert!(
            marker_meta.is_file()
                && !marker_meta.file_type().is_symlink()
                && marker_meta.uid() == 0
                && marker_meta.mode() & 0o077 == 0
                && marker_meta.nlink() == 1
                && marker_meta.len() <= 32 * 1024,
            "protected disposable fixture owner record required"
        );
        let owner: Value = serde_json::from_slice(&std::fs::read(&marker)?)?;
        assert_eq!(owner["owner"], "hearth-native-cleanup-20261018");
        assert_eq!(owner["uid"], UID);
        assert_eq!(owner["stage"], INSTALL);
        let bundle = install.join("bundle");
        let launcher = pin(&install.join("bin/hearth-guest-launcher"));
        let artifact = InstalledArtifact {
            artifact: Artifact {
                name: "hearth-native-cleanup-claude-20261018".into(),
                sha256: expected_manifest.into(),
            },
            executable: bundle.join("hearth-acp"),
            arguments: vec![],
            provider: "claude_agent".into(),
            immutable_files: vec![],
            bundle: Some(BundleInstall {
                root: bundle.clone(),
                entrypoint_sha256: ENTRY.into(),
            }),
        };
        let verified = VerifiedBundle::open(&artifact)?;
        assert_eq!(verified.manifest().digest(), expected_manifest);
        drop(verified);
        let run_id = Uuid::new_v4().simple().to_string();
        let evidence = install.join(format!("evidence-{run_id}"));
        directory(&evidence, 0o755);
        let tests = evidence.join("acp-source");
        let source_inputs = source_copy(&source, &tests);
        // Only resolution data is shared. The target is the already root-verified immutable bundle.
        symlink(bundle.join("node_modules"), tests.join("node_modules"))?;
        std::fs::set_permissions(&tests, std::fs::Permissions::from_mode(0o555))?;
        let setpriv = pin(Path::new("/usr/bin/setpriv"));
        let pipe_bridge = pin(Path::new("/usr/bin/bash"));
        let systemd_run = pin(Path::new("/usr/bin/systemd-run"));
        let systemctl = pin(Path::new("/usr/bin/systemctl"));
        let mut owned_roots = Vec::new();
        let mut records = Vec::new();
        let mut failed = false;
        for failure in ["cancel", "disconnect", "adapter-crash"] {
            let case_name = format!(
                "claude_agent {failure} after a real effect starts preserves uncertainty and stops execution"
            );
            let suffix = Uuid::new_v4().simple().to_string()[..16].to_owned();
            let run = Uuid::new_v4();
            let machine = Uuid::new_v4();
            let thread = Uuid::new_v4();
            let state = PathBuf::from(format!("/var/lib/hearth-provider-test-{suffix}"));
            directory(&state, 0o700);
            let runtime = PathBuf::from(format!("/run/hearth-provider-test-{suffix}"));
            directory(&runtime, 0o755);
            let workspace = PathBuf::from(format!("/home/{LOGIN}/native-cleanup-{suffix}"));
            directory(&workspace, 0o700);
            std::os::unix::fs::chown(&workspace, Some(UID), Some(UID))?;
            owned_roots
                .push(json!({"state":state,"runtime":runtime,"workspace":workspace,"run":run}));
            write_json(
                &install.join("owned-roots.json"),
                &json!(owned_roots),
                0o600,
            );
            let config = RootConfig {
                machine,
                issuer_public_key: SigningKey::from_bytes(&[42; 32])
                    .verifying_key()
                    .to_bytes()
                    .to_vec(),
                bootstrap: launcher.clone(),
                systemd_run: systemd_run.clone(),
                systemctl: systemctl.clone(),
                setpriv: setpriv.clone(),
                state_root: state.clone(),
                runtime_root: runtime.clone(),
                gateway_socket: runtime.join("gateway.sock"),
                artifacts: vec![artifact.clone()],
            };
            let config_path = state.join("config.json");
            write_json(&config_path, &serde_json::to_value(&config)?, 0o600);
            let receipt_key = state.join("root-receipt.key");
            std::fs::write(&receipt_key, [71; 32])?;
            std::fs::set_permissions(&receipt_key, std::fs::Permissions::from_mode(0o600))?;
            let service = RootService::open_authenticated(&config_path, &receipt_key).await?;
            let daemon = tokio::spawn(service.clone().serve());
            let socket = runtime.join("control.sock");
            tokio::time::timeout(Duration::from_secs(3), async {
                while !socket.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            let reserved = TcpListener::bind(("127.0.0.1", 0)).await?;
            let port = reserved.local_addr()?.port();
            drop(reserved);
            let listener = UnixListener::bind(&config.gateway_socket)?;
            std::fs::set_permissions(
                &config.gateway_socket,
                std::fs::Permissions::from_mode(0o600),
            )?;
            let (stop_proxy, proxy_rx) = watch::channel(false);
            let bridge = tokio::spawn(proxy(listener, port, proxy_rx));
            let binding = LaunchBinding {
                team: Uuid::new_v4(),
                person: Uuid::new_v4(),
                machine,
                thread,
                run,
                epoch: 1,
                uid: GuestUid::new(UID)?,
                login: LOGIN.into(),
                workspace: workspace.to_string_lossy().into_owned(),
                state_directory: format!("/home/{LOGIN}/.local/state/hearth/{run}"),
                artifact: artifact.artifact.clone(),
                policy_sha256: "bb".repeat(32),
                model_route: "managed-route".into(),
            };
            let issued = now();
            let lease = SignedLease::sign(
                LeaseClaims {
                    version: 1,
                    binding: binding.clone(),
                    issued_at: issued,
                    expires_at: issued + 60,
                    sequence: 1,
                },
                &SigningKey::from_bytes(&[42; 32]),
            )?;
            let handle: SessionHandle =
                serde_json::from_value(json!({"thread":thread,"run":run,"epoch":1}))?;
            let launch_binding = json!({"person":binding.person,"machine":binding.machine,"thread":binding.thread,"run":binding.run,"epoch":1,"policyDigest":format!("sha256:{}",binding.policy_sha256),"modelRoute":binding.model_route});
            let plan = evidence.join(format!("plan-{failure}.json"));
            write_json(
                &plan,
                &json!({"caseName":case_name,"socket":socket,"launcher":launcher,"pipeBridge":pipe_bridge,"lease":lease,"workspace":workspace,"stateDirectory":binding.state_directory,"binding":launch_binding,"gatewayPort":port}),
                0o440,
            );
            std::os::unix::fs::chown(&plan, Some(0), Some(UID))?;
            let uid = UID.to_string();
            let mut child = Command::new(&setpriv.path)
                .args([
                    "--reuid",
                    &uid,
                    "--regid",
                    &uid,
                    "--clear-groups",
                    "--no-new-privs",
                    "--bounding-set=-all",
                    "--inh-caps=-all",
                    "--ambient-caps=-all",
                    "--",
                ])
                .arg(bundle.join("bin/node"))
                .args(["--test", "--test-reporter=tap", "--test-concurrency=1"])
                .arg(tests.join("qualification/remaining-native.test.ts"))
                .env_clear()
                .env("HOME", format!("/home/{LOGIN}"))
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", bundle.join("bin").display()),
                )
                .env("HEARTH_ACP_BUNDLE", &bundle)
                .env("HEARTH_ACP_EXPECT_MANIFEST", expected_manifest)
                .env("HEARTH_MANAGED_NATIVE_PLAN", &plan)
                .current_dir(&workspace)
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()?;
            let stdout_task = tokio::spawn(bounded_output(child.stdout.take().unwrap()));
            let stderr_task = tokio::spawn(bounded_output(child.stderr.take().unwrap()));
            let exit = match tokio::time::timeout(Duration::from_secs(85), child.wait()).await {
                Ok(Ok(status)) => status.code(),
                _ => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    None
                }
            };
            let receipt = tokio::time::timeout(
                Duration::from_secs(30),
                service.stop_and_wait(UID, &handle, StopReason::Shutdown),
            )
            .await;
            let cleanup = match receipt {
                Ok(Ok(report)) => Some(report),
                _ => None,
            };
            let mut streams = Vec::new();
            for mut task in [stdout_task, stderr_task] {
                let bytes = match tokio::time::timeout(Duration::from_secs(3), &mut task).await {
                    Ok(Ok(Ok(bytes))) => bytes,
                    _ => {
                        task.abort();
                        let _ = task.await;
                        b"output unavailable after bounded reader wait".to_vec()
                    }
                };
                streams.push(bytes);
            }
            let stdout = streams.remove(0);
            let stderr = streams.remove(0);
            let output_bounded = stdout.len() <= 1024 * 1024 && stderr.len() <= 1024 * 1024;
            let mut raw = stdout.clone();
            raw.extend_from_slice(&stderr);
            let log = evidence.join(format!("managed-{failure}.log"));
            std::fs::write(&log, &raw)?;
            std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o600))?;
            let text = String::from_utf8_lossy(&stdout);
            let passed = count(&text, "pass");
            let failures = count(&text, "fail");
            let skipped = count(&text, "skipped");
            let cancelled = count(&text, "cancelled");
            let effect_stamp_uid = std::fs::metadata(workspace.join("running"))
                .ok()
                .map(|m| m.uid());
            let completion_absent = !workspace.join("completed").exists();
            let qualified = effect_stamp_uid == Some(UID)
                && completion_absent
                && output_bounded
                && exit == Some(0)
                && passed == Some(1)
                && failures == Some(0)
                && cancelled == Some(0)
                && cleanup.as_ref().is_some_and(|r| {
                    r.status == Status::Stopped
                        && r.cleanup.cgroup_empty
                        && r.cleanup.leader_reaped
                        && r.cleanup.ipc_closed
                });
            failed |= !qualified;
            let record = json!({"case":case_name,"selectedPassed":passed,"failed":failures,"skippedOtherDeclaredCases":skipped,"cancelled":cancelled,"exitCode":exit,"qualified":qualified,"effectStampFileUid":effect_stamp_uid,"completionMarkerAbsent":completion_absent,"rootCleanup":cleanup,"log":{"path":log,"bytes":raw.len(),"sha256":format!("{:x}",Sha256::digest(&raw))},"config":config_path,"plan":plan});
            records.push(record.clone());
            println!("{}", serde_json::to_string(&record)?);
            let _ = stop_proxy.send(true);
            let _ = bridge.await;
            daemon.abort();
            let _ = daemon.await;
        }
        let result = json!({"schemaVersion":1,"atUnix":now(),"bundle":bundle,"manifestSha256":expected_manifest,"actualRootService":true,"fixtureUid":UID,"cases":records,"allThreePassed":!failed,"qualificationSourceInputs":source_inputs,"productionProvidersEnabled":false,"paidCalls":false,"commitReleaseBlocked":true,"nixBlocked":true});
        let report = evidence.join("results.json");
        write_json(&report, &result, 0o600);
        println!("{}", json!({"resultPath":report,"allThreePassed":!failed}));
        if failed {
            return Err("one or more managed Claude cleanup cases failed".into());
        }
        Ok(())
    }
}
#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() {
    if let Err(error) = qualification::run().await {
        eprintln!("managed native qualification: {error}");
        std::process::exit(1);
    }
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("explicit Linux root qualification only");
    std::process::exit(1);
}
