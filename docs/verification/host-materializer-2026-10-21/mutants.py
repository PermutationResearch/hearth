# Each mutant: name, file, old, new, cargo test args, text the run must show.
I = "crates/hearth-host/src/host/images.rs"
M = ["-p", "hearth-host", "--test", "materialize"]
CHECKED = M + ["a_staged_artifact_is_checked_before_anything_is_created"]
STAGING = M + ["staging_takes_only_a_strict_manifest_and_regular_files_inside_the_artifact"]
INTERRUPTED = M + ["an_interrupted_import_is_finished_or_rolled_back"]
MUTANTS = [
    # materialize's checks, each against one case of the refusal table
    ("manifest-digest-unchecked", I,
     "        if artifact::sha256_bytes(&bytes) != manifest_sha256 {",
     "        if false && artifact::sha256_bytes(&bytes) != manifest_sha256 {",
     CHECKED, "an unexpected manifest: Ok("),
    ("system-unchecked", I,
     "        if manifest.system != system {",
     "        if false && manifest.system != system {",
     CHECKED, "an artifact for another system: materialized"),
    ("rootfs-digest-unchecked", I,
     "    if artifact::sha256_file(&mut file)? != spec.sha256 {\n"
     "        bail!(\"{} does not match the manifest's sha256\", spec.file);\n"
     "    }\n    if artifact::rootfs_format",
     "    if false && artifact::sha256_file(&mut file)? != spec.sha256 {\n"
     "        bail!(\"{} does not match the manifest's sha256\", spec.file);\n"
     "    }\n    if artifact::rootfs_format",
     CHECKED, "a rootfs that is not the manifest's: materialized"),
    ("kernel-digest-unchecked", I,
     "    if artifact::sha256_file(&mut file)? != spec.sha256 {\n"
     "        bail!(\"{} does not match the manifest's sha256\", spec.file);\n"
     "    }\n    match artifact::kernel_system",
     "    if false && artifact::sha256_file(&mut file)? != spec.sha256 {\n"
     "        bail!(\"{} does not match the manifest's sha256\", spec.file);\n"
     "    }\n    match artifact::kernel_system",
     CHECKED, "a kernel that is not the manifest's: materialized"),
    ("rootfs-format-unchecked", I,
     "    if artifact::rootfs_format(&mut file)? != Some(spec.format) {",
     "    if false && artifact::rootfs_format(&mut file)? != Some(spec.format) {",
     CHECKED, "a rootfs of another format than the manifest says: materialized"),
    ("kernel-system-unchecked", I,
     "        Some(system) if system == manifest.system => Ok(()),",
     "        Some(_) => Ok(()),",
     CHECKED, "a kernel for another system than the manifest says: materialized"),
    ("unknown-kernel-accepted", I,
     "    match artifact::kernel_system(&mut file)? {",
     "    match artifact::kernel_system(&mut file)?.or(Some(\"x86_64-linux\")) {",
     CHECKED, "a kernel of no known format: materialized"),
    ("taken-name-unchecked", I,
     "        if self.layout.image_json(name).exists() {",
     "        if false && self.layout.image_json(name).exists() {",
     CHECKED, "an image name already taken: materialized"),
    ("held-name-unchecked", I,
     "            .find(|a| a.image.name == name)",
     "            .find(|a| a.image.name == name && false)",
     CHECKED, "an image name held by an interrupted import: materialized"),
    # staging copies; it does not link
    ("staged-by-hard-link", I,
     "    let mut target = OpenOptions::new()\n        .write(true)\n        .create_new(true)\n        .mode(0o444)\n        .open(to)?;\n    let copied",
     "    fs::hard_link(from, to)?;\n    let _ = &mut source;\n    return Ok(());\n    let mut target = OpenOptions::new()\n        .write(true)\n        .create_new(true)\n        .mode(0o444)\n        .open(to)?;\n    let copied",
     M + ["the_staged_copy_is_the_hosts_own"],
     "test the_staged_copy_is_the_hosts_own ... FAILED"),
    # rollback and recovery
    ("no-rollback-after-volume", I,
     "        match self.release_import(attempt) {",
     "        match Ok::<(), Error>(()) {",
     M + ["a_path_import_that_fails_after_its_volume_removes_what_it_made"],
     "test a_path_import_that_fails_after_its_volume_removes_what_it_made ... FAILED"),
    ("dataset-created-untagged", I,
     "    ) -> Result<()> {\n        let size = format!(\"{size_gib}G\");\n"
     "        self.sh(\"zfs\", &[\"create\", \"-s\", \"-V\", &size, \"-o\", owner, dataset])?;",
     "    ) -> Result<()> {\n        let size = format!(\"{size_gib}G\");\n        let _ = owner;\n"
     "        self.sh(\"zfs\", &[\"create\", \"-s\", \"-V\", &size, dataset])?;",
     M + ["a_path_import_that_fails_after_its_volume_removes_what_it_made"],
     "test a_path_import_that_fails_after_its_volume_removes_what_it_made ... FAILED"),
    ("destroys-any-owner", I,
     "            Some(owner) if owner == attempt.token => {",
     "            Some(_) => {",
     M + ["a_failed_import_leaves_a_dataset_it_did_not_make"],
     "test a_failed_import_leaves_a_dataset_it_did_not_make ... FAILED"),
    ("kernel-file-kept", I,
     "        match fs::remove_file(&attempt.image.kernel_path) {",
     "        match Ok::<(), io::Error>(()) {",
     INTERRUPTED, "import-kernel: its kernel file is removed"),
    ("rollback-despite-uncertain-helper", I,
     "        if let Err(incomplete) = self.require_complete_filesystem() {",
     "        if let Some(incomplete) = None::<Error> {",
     M + ["an_uncertain_helper_keeps_the_import_until_reboot_and_reconciliation"],
     "test an_uncertain_helper_keeps_the_import_until_reboot_and_reconciliation ... FAILED"),
    ("committed-import-rolled-back", I,
     "        if self.committed(attempt)? {",
     "        if false && self.committed(attempt)? {",
     INTERRUPTED, "test an_interrupted_import_is_finished_or_rolled_back ... FAILED"),
    ("no-receipt-reuse", I,
     "        if let Some(receipt) = self.stored_receipt(id, manifest_sha256)? {\n            return Ok(receipt);\n        }",
     "        let _ = self.stored_receipt(id, manifest_sha256)?;",
     M + ["asking_again_returns_the_same_receipt_and_imports_nothing"],
     "test asking_again_returns_the_same_receipt_and_imports_nothing ... FAILED"),
    # the manifest's own checks (artifact.rs), through staging
    ("payload-may-leave-the-artifact", "crates/hearth-host/src/artifact.rs",
     "        && !name.starts_with('.')\n        && name != MANIFEST\n        && name\n            .bytes()\n"
     "            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));",
     "        && name != MANIFEST\n        && name\n            .bytes()\n"
     "            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));",
     STAGING, "a payload outside the artifact: staged as"),
]
