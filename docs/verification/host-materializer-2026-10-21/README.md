# Host image materializer (2026-10-21)

**Asked:** section 3 of the
[nix-grpc plan](../../plans/nix-grpc-builds.md#3-reliable-host-materialization):
a narrow materializer that takes a staged artifact ID and an expected
manifest digest, with receipts, and recovery after rootfs creation.

**Where:**

- `crates/hearth-host/src/host/images.rs`: the image import, moved out of
  `host.rs`, plus staging, materializing, receipts and recovery.
- `crates/hearth-host/src/artifact.rs`: the manifest and the payload checks.
- `crates/hearth-host/tests/materialize.rs`: the tests.
- `FakeSys`: user properties on `zfs create`, `zfs get` of one, removal on
  `zfs destroy`, a settable system, and a simulated crash at a named step.
- `hearth-host` now depends on `sha2` (already in the workspace and its
  lock).

## What it does

```text
image stage <dir>                                  -> artifact id
image materialize <id> --manifest-sha256 <hex>     -> receipt (asking again: the same one)
image receipt <id> | image recover <import> | image unstage <id>
```

**Staging** copies `manifest.json` and the two files it names into
`<root>/staging/<id>/`:

- The directory is `0700`, so only the host can reach it, and the files are
  `0444`. The filesystem helper runs as its own reserved user and reads a
  squashfs through a read-only bind, so it needs read permission.
- The payloads must be regular files, not symlinks. Each must still be the
  file that was checked when it is opened (same device and inode).
- Each payload is copied, not linked, so the requester's later writes do not
  reach the host's copy.

**The manifest** (version 1, unknown fields refused) names:

- the image (`name`, `os` of `ubuntu` or `nixos`, `size_gib`);
- `system` (`aarch64-linux` or `x86_64-linux`);
- the rootfs (a bare file name, `format`, `sha256`);
- the kernel (a bare file name, `sha256`);
- provenance: a 40- or 64-hex `source_revision`, a `guest_lock_sha256`, and
  bounded maps of tools and Nix store outputs, signatures and verification
  notes.

The provenance is recorded as given. **Nix signatures are not verified
here**; that is the transfer's job, before staging.

**Materializing** refuses, before anything is created, when:

- the staged manifest's SHA-256 is not the one the requester passed;
- the manifest's system is not this host's;
- a payload's SHA-256 is not the manifest's;
- the rootfs's superblock is not the named format (ext4 magic at byte 1080,
  or squashfs `hsqs`);
- the kernel's header is not an ELF, arm64 `Image` or bzImage for the
  manifest's system;
- the image name is taken, or held by an interrupted import.

Then it imports and writes a receipt, at `<root>/receipts/<id>.json`:

- what it holds: the artifact, the manifest digest, the import token, the
  image record, the dataset, the system, the payloads and the provenance;
- asking again returns the receipt, and a different manifest digest is
  refused;
- the staged copy is removed once the receipt is written.

## Ownership and recovery

Every import, including the operator's `image import <name> --kernel ...`,
is recorded at `<root>/imports/<token>.json` before it creates anything.

- **Ownership marks.** Its dataset is created with
  `-o hearth:import=<token>`, and its kernel file is
  `images/<name>.<token>.vmlinux`. Images imported earlier keep the paths
  their records name.
- **The commit point** is the image record.
- **A failed import** destroys its dataset only if the dataset carries its
  own tag, and removes its own kernel file. It is kept for
  `image recover <token>` when the filesystem helper's ownership is
  uncertain, or when its record was already written.
- **This fixes the old gap.** A kernel-copy or metadata failure after the
  volume existed used to leave the volume behind, and a retry was refused
  with "already exists but has no image record".

**After a crash** at each durable step, the import stays recorded and holds
its name. The next `materialize` of the same artifact, or
`image recover <token>`, does this:

| Crashed after | Recovery |
|---|---|
| the attempt record | removes the record; nothing else existed |
| the volume (`@base` taken) | destroys the tagged volume |
| the kernel copy | destroys the volume, removes the kernel file |
| the image record | finishes: writes the receipt, removes the staged copy and the attempt |
| the receipt | finishes: removes the staged copy and the attempt |

## Tests (`FakeSys`, aarch64 `fcnest`)

`tests/materialize.rs` has 11 tests:

- a staged artifact becomes an image with its receipt;
- asking again returns the same receipt and imports nothing;
- each of the nine materialize refusals, plus an unexpected manifest
  digest, leaves no dataset, image or import, and keeps the staged copy;
- staging refuses eight things: an unknown field, a payload outside the
  artifact, a symlink, a rootfs larger than the image, an unknown system, an
  unknown guest os, a non-commit revision, and a non-store output;
- the staged copy is the host's own;
- an import crashed at each of five steps is finished or rolled back;
- a path import that fails after its volume removes what it made;
- a failed import leaves a dataset it did not make (tagged by another
  import, or untagged);
- an uncertain helper keeps the import until reboot and reconciliation;
- recovery by token finishes or rolls back a path import;
- `unstage` refuses an artifact with an interrupted import.

**Results:** every run used `--release --locked --offline -j2`.

| Run | Suites | Passed | Failed | Ignored |
|---|---|---|---|---|
| `-p hearth-host` | 19 | 133 | 0 | 0 |
| `-p hearth-control` | 85 | 430 | 0 | 5 |

- The 133 include the 11 new tests. There were no compiler warnings.
- The `-p hearth-control` run is there because its tests build on
  `FakeSys` and `image_import`. Its tree held another session's uncommitted
  hearth-control changes.

### Red proofs (`mutants.py`, `mutants.json`): 18/18 red, each at its expected case

Logs are in `mutant-logs/`. With these mutants applied:

| Mutant | Fails | How |
|---|---|---|
| manifest digest unchecked | refusal table | an unexpected manifest is materialized |
| system unchecked | refusal table | an aarch64 artifact is materialized on an x86_64 host |
| rootfs digest unchecked | refusal table | a changed rootfs is materialized |
| kernel digest unchecked | refusal table | a changed (still x86_64) kernel is materialized |
| rootfs format unchecked | refusal table | an ext4 file named squashfs is materialized |
| kernel system unchecked | refusal table | an aarch64 kernel is materialized for x86_64 |
| unknown kernel accepted | refusal table | "not a kernel" is materialized |
| taken name unchecked | refusal table | an existing image's record is overwritten |
| held name unchecked | refusal table | an interrupted import's name is reused |
| payload may leave the artifact | staging table | `../outside.ext4` is staged, into the staging root |
| staged by hard link | the staged copy is the host's own | the staged file keeps the source's mode (`0664`, not `0444`) |
| no rollback after the volume | path import fails after its volume | no `zfs destroy` |
| dataset created untagged | the same | the volume is not known as the import's, so it is kept |
| destroys any owner | leaves a dataset it did not make | another import's volume is destroyed |
| kernel file kept | interrupted import | `import-kernel`: its kernel file is still there |
| rolls back despite an uncertain helper | uncertain helper keeps the import | the volume is destroyed before reconciliation |
| committed import rolled back | interrupted import | `import-record`: the retry finds "image nixos already exists" |
| no receipt reuse | asking again | the second call finds the artifact no longer staged |

**What the red proofs changed in the tests:**

- **A missing dataset probe.** The refusal table first scripted no dataset
  probe. A skipped check then fell to "dataset already exists", which
  looked like a refusal. The table now lets the import go ahead, so a
  skipped check reads as "materialized".
- **The kernel-digest case was not isolated.** It used an aarch64 kernel,
  so the system check refused it whether the digest guard ran or not. It
  now uses a different x86_64 kernel.

### Real ZFS (`zfs_ownership_probe.sh`, `zfs-probe.log`)

On a scratch file-backed pool in `fcnest`, created and destroyed by the
script:

- `zfs create -s -V 64M -o hearth:import=<token>` sets the tag, and
  `zfs get -H -o value hearth:import` returns it.
- An untagged dataset returns `-`.
- A clone of the volume's `@base` does not carry the tag.
- A missing dataset exits 1 with "dataset does not exist", the text the
  code matches.

That pins down the commands the fake stands in for.

## Not covered

- **No real import.** The import path needs the libguestfs filesystem
  helper and a provisioned host. The helper reading a `0444` staged squashfs
  is reasoned from its read-only bind, not run.
- **No coordinator or RPC.** Receipts are keyed by artifact on each host;
  (host, artifact) is the coordinator's key (plan section 4). The commands
  are CLI only.
- **No Nix signature verification.** Signatures are recorded, not checked.
- **Disk and lock costs.** Staging copies the payloads, so a rootfs takes
  its size twice until it is materialized. Hashing happens under the host
  lock, as the copy into the volume already did.

## Running them

```bash
cargo test -p hearth-host --test materialize
```

```bash
python3 docs/verification/host-materializer-2026-10-21/run_mutants.py
```

```bash
bash docs/verification/host-materializer-2026-10-21/zfs_ownership_probe.sh
```

Run the last two inside the VM copy (`scripts/lima-dev.sh shell ...`). The
mutant runner edits files there, so hold the VM alone while it runs: a
build from the same copy can compile a mutant.
