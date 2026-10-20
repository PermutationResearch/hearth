# Guest ACP adapter integration

Fixed installed entrypoint: `hearth-acp --launch-credential /absolute/canonical/credential/path` (equivalently `node server.ts --launch-credential PATH`). ACP v1 newline-delimited JSON uses stdin/stdout (maximum frame 1 MiB); no launch bytes are consumed from the ACP stream in this mode. stderr is diagnostics only. The trusted root bootstrap binds the held workspace FD, drops UID/groups and passes only the credential path. The supervisor pins guest account/workspace/host identity and owns the complete process cgroup. Never launch this package on the control-plane filesystem. With no arguments, the entrypoint still accepts the bounded launch document on inherited fd 3, which the supervisor closes after writing.

Launch document (version 1):

Claude additionally requires `runtimeAdmission: {manifestSha256: "<root-configured SHA-256>"}` in the trusted credential. The value is exactly 64 lowercase hex characters, supplied independently by the root supervisor; it is not taken from the guest, environment, measured manifest or native initialization. Codex does not require this field. No module lists, runtime hashes, permission modes or other policy overrides are accepted in `runtimeAdmission`. See the publisher-pinned source update below; its native entrypoint qualification is pending and the frozen v2 artifacts do not contain it.

```json
{
  "version": 1,
  "provider": "codex",
  "binding": {
    "person": "person-id", "machine": "machine-id", "thread": "thread-id",
    "run": "run-id", "modelRoute": "managed-route-id", "epoch": 1,
    "policyDigest": "sha256:0000000000000000000000000000000000000000000000000000000000000000"
  },
  "workspace": "/home/alice/project",
  "stateDirectory": "/home/alice/.local/state/hearth/run-id",
  "model": "gpt-5.5",
  "gateway": {"url": "http://127.0.0.1:PORT", "token": "short-lived-hearth-grant"}
}
```

The document is secret-bearing: never log it or journal its token. It is trusted supervisor input, not repository configuration. Reject unknown fields, credential-bearing URLs, non-loopback routes, root execution, wrong cwd, symlinked state directories and reused state. The gateway must independently validate the grant/binding and enforce reserve/settle budgets; the adapter cannot prove those control-plane properties. The guest supervisor must restrict network access to the admitted gateway and fence/kill the cgroup on lease loss. A guest root user remains able to tamper with guest runtime state.

`model` is the native model ID selected by the admitted managed route; `binding.modelRoute` separately pins Hearth's route ID and is preserved in updates/permissions. The gateway independently admits that route/model pair. The adapter sees only a loopback URL inside its private network namespace and does not know or configure the upstream proxy transport. The fixed in-unit TCP↔Unix bridge connects through the root-configured host/machine-bound gateway path, preserving approved K-D2 vsock gateway/metadata identity. SSH carries ACP process traffic; it is **not** authoritative gateway machine identity. Echoed `_meta.hearth` values are consistency checks, not identity evidence: the control plane compares them to its admitted binding and authenticated transport.

Credential-file loading opens with `O_NOFOLLOW|O_NONBLOCK`, holds the descriptor, requires a canonical regular file owned by root or the admitted UID with no write bits or other-user access, checks 16 KiB before reading and enforces the byte cap again while reading. The read has a ten-second bound and closes before ACP starts. The root bootstrap must provide an immutable/read-only trusted credential mount with traversable/readable permissions for the dropped UID; these metadata checks alone do not authenticate a writable ancestor directory. Never broaden the credential to world-readable, put contents in argv/env/logs or read an untrusted credential-path environment variable. The launcher must clear inherited loader/runtime/auth variables (`NODE_OPTIONS`, `NODE_PATH`, `LD_*`, provider tokens, SSH agents) before Node starts; filtering native child environments cannot undo a loader injection that already ran in the parent process.

Only initialize, session/new, text session/prompt and session/cancel are supported. One session and one active turn per process. No attachments, client filesystem/terminal callbacks, modes/config changes, external MCP, runtime downloads, or native session load. Provider end-turn is only an attempt outcome; Hearth verification remains required before task completion.

Native tool requests become ACP `session/request_permission`, with only `allow_once` and `reject_once` options. `toolCall.rawInput` is the exact normalized native request. `_meta.hearth` binds permission/update data to launch person/machine/thread/run/epoch/policy. Persist that request in the Hearth journal before returning a selected allow; recheck access and the current epoch before granting. Unknown option IDs, cancellation, timeout and transport loss deny execution. Never map one-call approval to native session-wide approval. Use toolCallId plus native ID for durable correlation, not agent-supplied identity. Unknown native methods fail closed.

No checkpoint method is currently advertised: `loadSession=false`. The adapter refuses `session/load`; an opaque native session ID is not exported durable state. After a crash, mark the old run interrupted/uncertain and reconcile its cgroup before offering a new explicitly context-based continuation. Do not resume or replay an uncertain effect. Exact resume, native export and fork remain unsupported until version-specific artifact export/restore proofs exist.

**Production gate remains closed for both real providers.** Sampled native hook/approval probes are not complete enforcement coverage. Parent registry must expose them as unavailable until native effect coverage, managed config precedence, gateway attribution/budgets, revocation, descendant cleanup and durable recovery gates pass on the actual guest stack. Do not create an enablement flag here that substitutes for that evidence. Synthetic transport tests do not satisfy vendor enforcement gates.

Packaging and exercised qualification commands/results are recorded below as implementation proceeds. This directory owns no Rust, Cargo, root plan, Nix or machine lifecycle changes.

## Trusted launcher seam

The parent owns the root-managed transient systemd service/cgroup and installed image changes. Per-person SSH plus `setsid` is not a descendant-containment proof; no per-person sudo or user bus is assumed. PID1 `LoadCredential` delivers the secret JSON privately; the trusted bootstrap validates admission, binds the held workspace FD, drops UID/groups and invokes the fixed `--launch-credential` entrypoint. If the service's credential is root-only and cannot be read after the drop, open it before dropping privileges and pipe its contents through retained fd 3 instead. The path is not the secret and may appear as an argument; the document/token may not. No caller-controlled executable or privileged shell is accepted by the adapter.

Install the bundle at an immutable root-owned path not writable by the person or repo. Drop to the admitted Unix UID before starting Node; the adapter refuses root. No sudo grant to the person is needed. The root service must fence the binding epoch, enforce network/CPU/memory/expiry limits, kill the complete cgroup on cancellation/revocation/transport loss and report unresolved cleanup. The adapter kills/joins owned native process groups as a secondary mechanism; an escaped descendant still requires the supervisor cgroup. No guest image or installed launcher has been qualified by this package's host-side tests.

Canonical tool IDs are `run:turn-sequence:native-id`. Repeated native IDs in subsequent prompts cannot overwrite earlier tools. Approval requests and lifecycle updates share that ID. Use the **ACP JSON-RPC request ID plus run/epoch and exact normalized scope** for each individual permission decision: the same native tool can request a later, different scope. Do not reuse an allow by tool ID alone. Completed native tools and model text remain unverified claims until Hearth's independent verifier succeeds. Gateway accounting alone settles money; the adapter deliberately emits no second billing source.

## Non-Nix offline packaging

**Backing-storage gate:** Immediately before each large assembly, archive or build, record physical free space on the host APFS volume backing the VM disk **and** free space on the guest target filesystem. Budget peak additional usage while historical outputs remain retained: simultaneous staging/bundle/archive copies, build temporaries and thin-disk/copy-on-write growth. Require projected remaining space on both volumes to retain a recorded safety floor of at least 1 GiB each, or the operator's larger floor. Stop if either measurement is unavailable or insufficient; guest free space alone cannot admit a thin VM disk.

**2026-10-18 setup/storage failure:** The source-provenance assembly passed its guest-only capacity gate, then encountered host ENOSPC and guest I/O errors while archiving. This is neither a native test failure nor a successful artifact: the archive is partial, new pins and post-failure integrity/cleanup are unproved, and the planned Linux checks did not run. Preserve evidence and historical data; resume only after coordinated backing-store recovery and authorization, with integrity/cleanup checks unchanged. No guest retry or lifecycle operation is authorized by this note.

Use the exact lockfile with `npm ci --ignore-scripts --no-audit --no-fund` in the isolated build environment, never at guest first run. `node package-runtime.ts build /absolute/new/output` assembles installed SDK/vendor packages and a copy of **Node 24.21.0** for the current Linux arm64/x64 architecture. It rejects mismatched installed SDK versions, existing output paths and a Node executable linked against Nix store libraries; it does not export Nix closures. The output contains a fixed `hearth-acp` launcher, sources, dependencies, compatibility metadata, Node binary and a manifest of every regular file and relative symlink. Publication occurs only after assembly/integrity verification. `node package-runtime.ts verify OUTPUT` rejects modified, missing, extra or escaping runtime files. These content hashes are integrity evidence, not an artifact signature; the parent's trusted artifact admission/signature policy is separate.

The manifest records system dynamic-library requirements. The receiver must satisfy those requirements and run the offline canary on the exact image; a packaging target is not a qualified guest platform. `compatibility.json` therefore has an empty qualified guest matrix and both providers remain `productionAvailable: false`. No runtime `npx`, package installation, auto-update or provider login is used by the entrypoint.

For the isolated ARM64 packaging experiment, the official non-Nix Node archive was fetched over HTTPS from [Node's v24.21.0 distribution](https://nodejs.org/dist/v24.21.0/SHASUMS256.txt). `node-v24.21.0-linux-arm64.tar.xz` matched SHA-256 `6ad1325edbdb5649c379b75a237147a666c95d4f9ae8d340fef2d1575d289ad2`; the extracted Node executable is `0f8949d1028f6d61506b2d5bc57e7e6fe893d7b1997509b7847294fc9c616584`. No detached-signature verification or guest-image compatibility is claimed from this download. Final bundle assembly, byte verification and installed-launcher checks ran in the released Linux window; the exact partial qualification result is below.

Qualification commands:

```sh
npm run typecheck
npm test
npm run qualify:native
# After assembling an offline bundle, rerun actual backend/entrypoint effects:
HEARTH_ACP_BUNDLE=/absolute/bundle npm run qualify:native
```

The native runner requires Linux, a non-root invoking person and a loopback-only network namespace. A transient service enforces memory ≤1200 MiB, CPU ≤150%, tasks ≤128, a 190-second lifetime and whole-cgroup cleanup; a test reads the actual kernel cgroup ceilings. It uses a fresh credential-free HOME and explicit synthetic grants; no paid/provider-account request is permitted. The owned-backend fixture rejects requests not carrying its expected test grant and deliberately seeds forbidden inherited vendor credentials. Runtime diagnostics exclude launch documents, tokens and unbounded vendor stderr. Keep raw logs private.

## Frozen v2 qualification — 2026-10-18, 16:39 UTC

**VM build/probe window released to the parent at 16:39:50 UTC.** No further VM work is queued by this slice. Parent owns Rust/root plans, actual installed guest supervision, machine-bound vsock gateway identity, budgets/recovery and final guest end-to-end proof. Both production providers remain unavailable; this is not a release or seven-OS qualification.

| Source at frozen v2 handoff | Passed | Failed | Skipped |
|---|---:|---:|---:|
| Linux package checks | 26 | 0 | 0 |
| Linux native source matrix | 19 | 3 | 0 |
| Final installed offline launcher matrix | 19 | 3 | 0 |

Final package-local TypeScript passed. Codex's owned allow/deny/pending-cancel cases passed through the actual fixed `hearth-acp` launcher, including credential-file and fd 3 launch, actual artifact bytes/absence, exact native-model request sequences, synthetic grant authentication and a second live prompt. Installed proof ran with loopback-only networking and no dependency downloads. The matrix also includes five process-transport guards, the resource-ceiling check and ten earlier direct vendor/settings probes. Those direct probes do **not** substitute for the three failed owned Claude cases.

### Claude remains unavailable

Empty `plugins` and settings-source lists did not suppress built-ins. Supported `enabledPlugins` entries for `agents-md@builtin` and `plugin-authoring@builtin` removed those optional modules; only `cc-plugin-sec-default` remains. [Anthropic documents it as the built-in security guard](https://code.claude.com/docs/en/plugins/mods/reference#settings-and-environment-variables). The user/coordinator explicitly selected **keep the zero-plugin rule**: vendor security stays intact and the strict active-plugin refusal is unchanged. All three owned Claude cases therefore remain failed, not converted into passes or silently skipped. No configuration that disables the security guard, bypasses permissions or accepts unqualified modules was added.

### Retained regressions and limits

- Shared allow/deny/unknown and late-cancel checks inspect actual file effects. Removing the terminal approval fence made the late-allow artifact regression fail; restoring it passed. Reused native IDs cannot overwrite earlier turns' tools.
- All six credential-reader cases pass: private read-only file accepted; writable, other-readable, symlink, oversized and FIFO refused before ACP. Removing the owner-write refusal made its regression fail; restoring it passed. Wrong workspace, root/non-Linux execution, unknown launch fields and reused state are refused by the entrypoint. The macOS entrypoint refusal was also exercised with no protocol stdout; it is not Linux launch proof.
- The initial new native fixture could hang awaiting permission after the backend had already failed. Its owned group was stopped; the fixture now races that wait against the actual prompt result, retains its assertion and has a hard timeout. Earlier red logs are preserved privately.
- Unqualified: exact native checkpoint/export/load/crash resume; cancellation of an already-running effect; escaped/background descendants under the actual guest supervisor; full native tool, config/plugin/MCP/subagent coverage; actual gateway grant expiry/revocation, machine binding and reserve/settle budgets; and the installed guest-image/OS matrix. Native session IDs confer no authority and `loadSession` remains false. No uncertain effect is automatically retried.

### Frozen artifact

Candidate: `/home/cno.guest/hearth-acp-implementation.yE8FivSa`. Final bundle: its `offline-bundle-v2/`; compressed artifact: `offline-bundle-v2.tar.gz`. Archive entries have normalized timestamps and root ownership. The published runtime directory is traversable by the dropped UID; the receiver must still install it at a protected root-owned path and satisfy the recorded system-library requirements.

| Artifact | SHA-256 |
|---|---|
| `offline-bundle-v2.tar.gz` | `acd8da8cf1e075d2e643ef9537d8ab1478b22e0e3d05bb2190eff678bdf67ff0` |
| `offline-bundle-v2/manifest.json` | `94c9aa4fd7b00743d7b1cb620e78bf122c8485f7de1022bb366018247c94df5f` |
| Bundled Node executable | `0f8949d1028f6d61506b2d5bc57e7e6fe893d7b1997509b7847294fc9c616584` |

The final verifier passed again after the installed proof. Its manifest inventories 8,538 regular-file/symlink entries. All ten bundled root runtime/package inputs matched local source at the 16:39 handoff with zero mismatches. Later source preparation below does not replace that artifact or inherit its proof. These digests are not detached signatures or a production admission receipt.

Private logs in the candidate (no raw traces exported):

| Log | SHA-256 |
|---|---|
| `qualification-supported-optional-plugin-config.log` | `387790ff25b20f7a76a651dbb188d3fafa04eb294587d4953adf07df7244dc51` |
| `qualification-final-typecheck.log` | `7da07ce75ac8b5c3798f35382d37bf6904fcf2b5473c1a6daedf94f0af131b4d` |
| `qualification-final-package.log` | `7b9d6c7cb75ed756695513c34711152448ce8c9f3e1cb139a8450ce05756125d` |
| `qualification-final-installed-offline.log` | `10bbebba0307b4efa25fa7108073e6040ab9a40c252f8c46746ecdfd91a7910e` |

### Cleanup and storage

Final cleanup found no owned qualification/package units or runtime processes. Only this slice's superseded bundle, isolated source dependency installation, local adapter dependency installation and temporary Node download were removed; the first manifest and all red logs remain. No other chat's artifacts or global caches were removed. fcnest remains running without stop/resize, and no Firecracker smoke, Nix build, paid request or commit/push/release occurred.

Candidate total after cleanup: **1,331,448 KiB**. The retained final bundle measured **877,924 KiB**, the archive **331,728 KiB**. Measured free space: Mac Data **3,306,448 KiB**, VM **5,195,548 KiB**. These are the handoff measurements, not ongoing capacity guarantees.

Source and lockfiles remain, but source `node_modules` caches were removed after proof. To rerun unchanged fixtures without downloading dependencies, temporarily link the candidate's `node_modules` to `offline-bundle-v2/node_modules`; never modify the frozen bundle. Remove that temporary link and restore a fresh `npm ci` installation before repackaging changed source. Coordinate any new native run with the parent first. The durable ownership/release note is `/home/cno.guest/hearth-verification-coordination-20261018.txt`.

## Remaining-native slice — 2026-10-18, 19:59 UTC

**VM build/probe window released back to root at 19:59:33 UTC.** The coordination note records cleanup, commands and hashes. No further VM work is queued. No providers were enabled, no guest admission changed, and the frozen bundle/archive were not rebuilt or modified.

At this handoff the coordinator clarified that zero-plugin admission was a coordinator-selected implementation decision and authorized preparing a qualified treatment of the mandatory vendor guard. The frozen adapter still refused every plugin. The then-unwired `qualification/runtime-baseline.ts` compared the complete trusted artifact measurement and exact mandatory module records. Its initial local test-first run had one pass and eleven failures before the comparisons; all twelve then passed locally and on Linux. Those synthetic candidate checks were not native admission proof. The candidate and its tests were subsequently removed by the fixed publisher-pinned production cutover below; no generic policy-list interface remains.

The native SDK probe verified the frozen manifest and all bundle bytes before loading the pinned SDK/runtime. Its then-used diagnostic projection recorded only `[{"name":"cc-plugin-sec-default","path":"builtin"}]`, without a module version; it silently omitted `source`, so that was **not a complete raw module record**. The later complete-record correction below uses the same SDK `0.3.302` / runtime `2.1.302` bytes, not a vendor version change. The executable hash is `2bd4f4e5ed5cb09955b490098f745321cb5491e7ea8c752ba1e3bb010cdadb10`; the SDK package JSON hash is `1f4a8eea732e9678f25f94fc7660888c9b6a58d7323bfc50bc4a84c5cda7e850`. `qualification/fixtures/claude-artifact-20261018.json` remains historical artifact-measurement evidence, not an admission policy.

| Exercised check | Passed | Failed | Skipped |
|---|---:|---:|---:|
| Mac package checks | 35 | 0 | 5 |
| Linux candidate provenance validator | 12 | 0 | 0 |
| Installed remaining-native matrix | 4 | 3 | 0 |

The Mac check used Node 24.21.0; all five skips are existing Linux-only cases. Type checking passed using the existing pinned TypeScript 7.0.2 compiler from the console cache; the lightweight offline adapter dependency installation omits optional compiler binaries. `sh -n qualification/run-native.sh` passed. No native dependencies or paid accounts were installed on Mac.

The four native passes are Codex cancellation, stdin disconnect and adapter SIGKILL **after** a real owned shell command publishes its PID/start-time marker and blocks on an owned FIFO, plus the direct pinned Claude SDK configuration/deny probe. The command did not publish its completion artifact, its stamped process was absent or nonexecuting, model/grant sequences matched exactly, and no final answer was projected. This samples one owned foreground command, not escaped-descendant containment or durable crash resume. Cleanup also uses PID plus kernel start time rather than an arbitrary PID. The three failed owned Claude cases remain failures under unchanged zero-plugin admission; the direct SDK pass does not replace them.

The direct SDK probe uses the same explicit policy object as the adapter. It parses the seeded project settings as a positive control, validates the optional plugin fixture with the pinned CLI, denies the exact native Read request despite repository allow rules, checks the declared native tool set, and observes no repository hook/MCP/plugin marker or read-content leakage in the next model request. It collects mandatory-module provenance without deriving an allow policy from the runtime's own claims. It does not establish full optional-plugin, network, background-task, MCP or subagent coverage.

The first native attempt failed all seven cases: strict CLI validation rejected a missing fixture author, and the Codex fixture expected an unwrapped command rather than its actual fixed `/bin/bash -lc` approval scope. Both red logs are retained. Adding author metadata and checking the observed **exact** command, workspace and proposed argv corrected those fixtures without widening guest permissions or changing production code. The final result remains four passes and three failures, not seven passes.

Local ACP regressions also cover disconnect with a late allow and effect-before-ack failure: no late artifact/final projection, no repeat prompt, no session load/checkpoint and exactly one recorded effect. Native checkpoint/export/resume remains unsupported. Actual guest cgroup cleanup, epoch/revocation enforcement, machine-bound gateway authorization/accounting and durable recovery are parent-owned gates and remain unqualified by this slice.

Reproduce only in a newly coordinated exclusive window:

```sh
HEARTH_ACP_BUNDLE=/absolute/protected/bundle \
HEARTH_ACP_EXPECT_MANIFEST=94c9aa4fd7b00743d7b1cb620e78bf122c8485f7de1022bb366018247c94df5f \
  npm run qualify:remaining
```

The runner uses the existing loopback-only namespace, regular UID, 1200 MiB memory, 150% CPU, 128 tasks and whole-cgroup timeout/cleanup. It verifies the expected manifest digest before executing the installed entrypoint. The new fixtures require the frozen installed bundle; they do not silently fall back to source-only adapters.

Private evidence in the isolated candidate:

| Evidence | SHA-256 |
|---|---|
| Transferred source tar, before this report update | `07481a9bd530291cb30f4e246053351ded36a4ebfe24b29a9c85ac08810ffb0d` |
| `qualification-remaining-initial-red.log` | `664971a6a670fac3c0d37c93d89249471c735f729ea1fa636114cead727d4898` |
| `qualification-remaining-diagnostic-red.log` | `232714d8b1baf82af93104b75f89c317c6f68e44a37d3c300696058a2ce93c1b` |
| `qualification-remaining-corrected.log` | `58260f03c4500997d047321164cf09d0f2a503a109333a26b10bfcf67f7bbb76` |
| `qualification-runtime-baseline-local-red.log` | `0cd93a0ee8c3cfbd4af263de771207469576e811a42d05e88a675e3989dcf09f` |
| `qualification-runtime-baseline-green.log` | `432fa5c488abee5bd9c56ceb5d525e33a62e5b0287f2eadd8d25980d4a3cfc8f` |

Post-run checks found no owned qualification unit or candidate/fixture process. Archive and manifest SHA-256 still match the frozen v2 values above. No duplicate bundle or archive was created; the candidate's source dependencies temporarily link to the retained bundle. Earlier disk measurements remain historical; no new capacity claim is made. Raw traces stay private. Commit/push/release and Nix remain blocked; fcnest was left running without resize.

## Publisher-pinned admission — source-only update, 2026-10-18

The coordinator independently verified both official npm archive SHA-512 integrities and the relevant entry hashes; evidence is `docs/experiments/provider-registry-verification-2026-10-18/publisher-review.json`. The whole native binary hash binds its embedded mandatory security guard revision. The coordinator authorized the narrow source refinement; **both providers remain unavailable**, the new code has not run in a native VM window, and no frozen artifact was repackaged.

`runtime-admission.ts` replaced the qualification-only candidate. Before starting Claude, the backend requires Linux arm64, parses the strict credential pin, verifies the actual complete installed bundle against that independent manifest digest, measures the fixed vendor executable and SDK package, and checks publisher-pinned hashes plus SDK `0.3.302` / runtime `2.1.302`. The SDK is explicitly directed to that verified executable. At this source snapshot the strict module baseline still contained only the projected name/path fields; the later complete-record correction below adds the reviewed required source literal. Tool permissions, text and successful results remain fenced until initialization is admitted; cancellation clears admission. Optional modules, repository settings/hooks, external MCP and unmediated tools stay forbidden.

The expected manifest digest exists only in the trusted launch credential. There is no self-referential expected digest embedded in the bundle, no environment fallback and no runtime-supplied policy list. The parent must pin the digest in root configuration before generating the credential and install the verified bundle at a root-owned, immutable path; package checks do not establish that guest filesystem boundary. Other architectures are not qualified by the Linux arm64 publisher review.

`bundle.ts` is the shared integrity implementation used by runtime admission, operator packaging and qualification fixtures. Operator assembly may check its newly generated manifest without an external pin; the Claude runtime cannot, because its mandatory strict admission document supplies the independent pin. Packaging now explicitly includes `bundle.ts` and `runtime-admission.ts`. No dependency versions changed.

Three new local regressions were observed **RED: 0 passed / 3 failed**, then **GREEN: 3 passed / 0 failed**: missing trusted credential pin, mismatched pin, and tampered runtime plus rewritten internally consistent manifest. Additional fixed-schema checks reject substituted publisher versions/hashes/platforms and mandatory-module records; a self-consistent root-pinned fixture cannot substitute publisher bytes. Before the manifest v2 refinement below, local package checks were **41 passed, 0 failed, 5 existing Linux-only skips (46 total)**. Pinned TypeScript 7.0.2 and shell syntax checks passed. An actual local operator-verifier/readonly-credential smoke admitted the supplied pin and refused missing/mismatched pins without starting a provider. Its first attempt correctly refused macOS's noncanonical `/var` temporary path; the canonical-path attempt passed.

Private local RED log: `/private/tmp/hearth-acp-trusted-admission-red-20261018.log`, SHA-256 `aca99c36a94fcd57055aa336a9968f8b6f5a38dbdabe3971dd25aa3a5a26101a`. GREEN log: `/private/tmp/hearth-acp-trusted-admission-green-20261018.log`, SHA-256 `6114ab281fa5256120ed80aabe0cf657f679c7e39a2f9b0e87377e2acb9cc5e7`. Earlier native failures remain historical failures, not retroactive passes.

Prepared, **not run**: installed entrypoint missing/mismatched-pin refusals with zero upstream requests; owned Claude allow/deny/pending cancellation; running-effect cancel/disconnect/crash; and the pinned SDK config/deny probe. `qualify:remaining` now selects nine native cases, including the two admission negatives. Qualification credentials use only the independently supplied `HEARTH_ACP_EXPECT_MANIFEST` test pin after verification; the production entrypoint does not read that environment variable. A new coordinated window must build a fresh bundle, externally record its manifest digest, then exercise its actual entrypoint. Do not use the historical v2 digest for a newly assembled bundle.

No VM commands/builds, artifact repackaging, guest lifecycle changes, paid calls, Nix work, commit/push/release or root-plan edits occurred in this source-only update. Root retains the exclusive VM window. Native enforcement, guest supervision, gateway accounting and durable recovery still gate enablement.

### Manifest v2 alignment and source freeze

The parent requires manifest **`version: 2`**; launch documents remain version 1. Platform, architecture, versions, production availability and dynamic-library requirements are unchanged. `files` is now a strict discriminated union:

```ts
{path, kind: "file", sha256}
{path, kind: "symlink", target, sha256}
```

`target` is forbidden for regular files and required for symlinks. Link SHA-256 remains the UTF-8 hash of `"symlink:" + exactTarget`, without normalizing the target before hashing. Resolved links must stay inside the bundle. Entry paths are unique normalized relative POSIX paths: no absolute/parent/dot aliases, repeated or trailing separators, backslashes or NUL bytes. Manifest v1 is refused; no compatibility shim or mutation of old artifacts was added. The externally supplied manifest SHA-256 pins exact manifest bytes, independently of the parent's separate entrypoint SHA-256.

Both file↔symlink substitutions with matching leaf hashes were reproduced against the prior verifier: **0 passed / 2 failed** refusal checks before, **2 passed / 0 failed** after. The initial Mac fixture attempt hit the canonical `/var` versus `/private/var` check; that diagnostic is retained separately and is not counted as the substitution proof. Additional cases refuse legacy manifests, targets on files, missing link targets, duplicate paths and noncanonical path variants.

Current local checks: **48 passed, 0 failed, 5 existing Linux-only skips (53 total)**; pinned TypeScript 7.0.2 and shell syntax passed. The operator verifier and readonly-credential smoke also passed with a v2 manifest and without launching a provider. The new native admission fixtures and updated owned backends require a newly assembled v2 bundle; all native results for this source remain pending. `qualify:remaining` selects nine cases; `qualify:native` additionally exercises the six owned allow/deny/pending-cancel cases plus existing transport/vendor probes. Both need the new independent bundle pin for Claude.

Private canonical substitution RED log: `/private/tmp/hearth-acp-manifest-kind-canonical-red-20261018.log`, SHA-256 `ed1e0304343f9ddc3f8f283f4017c8c3083a9962ebf3bfc984e1a8e5f9c7d1e5`. GREEN log: `/private/tmp/hearth-acp-manifest-kind-green-20261018.log`, SHA-256 `e54ffe814ebf8f3d6e3c41d7a51ceb743e1c9246b7707f79d9b2e7b21f45d700`.

Production and qualification source is frozen for parent review; only this evidence update followed the local checks. Root retains the sole fcnest window. No VM commands, new bundle/archive, guest changes or enablement occurred. The old v1 frozen artifact and its historical failures remain unchanged. Actual installed-entrypoint/native enforcement and recovery still require the next explicitly granted window.

Safe source/count metadata: `/private/tmp/hearth-acp-admission-source-status-20261018.json` records runtime, packaging and fixture source hashes, local results, pending native selections and the zero-VM/no-repack boundary. It contains no launch tokens or raw traces.

Next native task is blocked on root granting a new exclusive window; it is not running. Source-map SHA-256 (sorted compact JSON of the hash mapping in the safe status record): `0a0628acaff09830285fa3f7b225e80f0db2ee4925224a1b8be3044c73492080`.

## Fresh manifest-v2 assembly — 2026-10-18, 20:55 UTC

**Assembly window released to root at 20:55:45 UTC for independent read-only review. Native execution is paused.** No matrix, provider executable or installed entrypoint ran during this assembly slice. Neither provider was enabled. Root must independently verify the new manifest/publisher entries and separately authorize the 9+22 matrices.

Candidate: `/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0`. Source: its `source/`; bundle: `bundle-manifest-v2/`; archive: `bundle-manifest-v2.tar.gz`; receipt: `assembly-receipt.json`. Safe receipt copy: `qualification/manifest-v2-assembly-20261018.json`. The receipt includes every measured vendor path/hash, source continuity, bounds, capacity and cleanup evidence; raw assembly/setup logs remain private.

| Artifact | SHA-256 |
|---|---|
| New archive | `7fe3378d8df5f8dbf10fe2bf62724ec37ae9294ca5a0b13badbffb250403c03a` |
| New manifest | `2e0257c00692f5e5def1c71c633ce0e534e8a8692ec5b6b5d72e064a73918aea` |
| Fixed `hearth-acp` entrypoint | `98235b2d2d6eb3f0162205028d4a1bb5847fa7e41fc1f647ef24b55e26e56275` |
| `source-snapshot.tar.gz` | `8f265879b7cd59c962f5cf056fb238a1814b368698f072fe1118fbbad60093cf` |
| Safe receipt bytes | `cd5ddca0f8b192a3c4f5a518e89a20b2bbd9c34432826f69ba2ed32fc8158c3b` |

The manifest is version 2, Linux arm64, with 8,540 entries: 8,536 regular files and four symlinks. All 22 frozen source hashes and all 12 bundled runtime/package inputs matched, with zero mismatches. Claude native/package hashes match the independently reviewed publisher pins; Node 24.21.0 matches the retained official non-Nix executable hash. SDK, Codex and Node measurements are fully listed in the receipt. These are measured artifact digests, not a detached signature or native-enforcement proof.

Capacity was measured before creating dependencies or bundles: Mac Data free 3,164,216 KiB; VM free 4,767,700 KiB. Fresh offline lockfile installation added 112 packages; lifecycle scripts, audit/fund and ambient npm credentials/config were disabled. The installed npm JS CLI was invoked with the explicitly pinned non-Nix Node; no Nix commands/builds ran. Package assembly and a second explicit integrity verification both passed under a systemd unit configured for 1200 MiB memory, 150% CPU, 128 tasks, 300 seconds and whole-cgroup cleanup. A normalized-owner/timestamp archive was then created.

Before receipt writes, the new candidate measured 1,966,596 KiB: dependencies 756,324 KiB, bundle 878,120 KiB, archive 331,744 KiB; VM free space was 2,800,916 KiB. No new large files were copied to Mac. The historical bundle/archive/evidence were preserved and their recorded hashes matched before assembly. Two setup-only failures (home basename incorrectly assumed as username; duplicate npm config paths) were corrected without source/security changes and retained privately; a throwaway measurement syntax error was also corrected without touching artifacts.

Cleanup found no owned `hearth-acp-*` units or candidate/unit processes. The coordination note records the explicit handoff. No further VM commands are queued until root's separate authorization. No paid calls, image/guest changes, VM stop/resize, Nix work or commit/push/release occurred. The old native failures remain historical failures, and the new v2 native matrices remain unrun.

## Approved v2 native run and complete-record correction — 2026-10-18

**VM window released back to root at 21:06:29 UTC with zero owned units/processes. No subsequent VM commands or repackaging occurred.** The independently approved `2e0257c00692f5e5def1c71c633ce0e534e8a8692ec5b6b5d72e064a73918aea` bundle, archive and 22 source hashes remained unchanged after full verification. Safe native outcome record: `qualification/manifest-v2-native-20261018.json`.

| Frozen approved-source run | Passed | Failed | Skipped |
|---|---:|---:|---:|
| Installed remaining matrix | 5 | 4 | 0 |
| Installed baseline matrix | 19 | 3 | 0 |
| Linux package checks | 53 | 0 | 0 |

Linux pinned TypeScript and shell syntax passed. The direct SDK config failure explicitly identified an unrecognized module `source` field; the six owned Claude failures returned sanitized provider-interrupted errors, not successful outcomes. They remain failed. Codex's owned allow/deny/pending-cancel and running-effect cancel/disconnect/crash cases passed. Earlier direct SDK/vendor passes do not replace owned-adapter evidence. Local foreground-process cleanup and outer resource-unit cleanup do not establish actual guest SSH/cgroup lease, revocation or durable crash recovery; exact checkpoint/resume remains unsupported. No genuine policy escape was observed.

The complete sanitized record, collected without granting any tool execution, is:

```json
{"name":"cc-plugin-sec-default","path":"builtin","source":"cc-plugin-sec-default@builtin"}
```

The pinned official SDK's `SDKControlReloadPluginsResponse.plugins[]` declares `source?: string` in `sdk.d.ts:5025-5035`; its `SDKSystemMessage.plugins[]` declaration at `6084-6092` omits the field. The type alone does not authorize arbitrary source values. Parent independently reviewed the exact complete record and authorized the source-only correction: `source` is now **required** and must equal the one fixed literal above, inside the existing strict module object. Unknown keys still fail; there is no normalization, optional fallback or policy-list input. Publisher/runtime pins and all tool permission hooks are unchanged. The native diagnostic now retains the production schema's complete parsed module rather than projecting `source` away.

Four-case provenance regression: **RED 2 passed / 2 failed**, then **GREEN 4 passed / 0 failed**. The earlier schema rejected the complete record and accepted a missing source; the corrected schema accepts the complete record and rejects changed/missing/extra provenance. It is now included in the default package suite. Current source-only Mac checks: **52 passed / 0 failed / 5 Linux-only skips (57 total)**; pinned TypeScript 7.0.2, shell syntax and a real stdin parse/round-trip smoke passed. None of these results retroactively changes the frozen native failures.

Private regression RED SHA-256: `44c21692de92c5a188d5f3ddaa50a5db4af2265237a3c838ef1011dba8de96ab`; GREEN SHA-256: `ef41814e0c3a950b9ad13e737e5b7f55416592789be2514fea7c981fd7f090aa`. Private native logs remain in the candidate: remaining `41798adaf4cf34a45ef2a37ba8dc99eb13d9118ab36e0d587df37d13b4dcc3eb`; baseline `896b263f430e1d2db792a03f8944225d88cf8ffffcbb9268a4075bba6802f89e`; Linux checks `157744d3d996a3af1d709683b0e77452fb19d0c9d9fc8497755a19f9bd4f344f`. No raw private init/trace was exported.

Updated source is frozen; safe hashes/status are in `qualification/reviewed-source-literal-20261018.json`. New 23-file source-map SHA-256: `17aa1cf609a415d0d75bda50887f06468c723b2b77c3da6d9395c7c1bd70ef78`. This code is **not in the old bundle and has not run natively**. A fresh measured bundle, independent root pin review and authorized installed reruns are still required. Root owns the VM; both providers, Nix and commit/release remain blocked.

Final safe record SHA-256: reviewed source status `d4ee154d0508842a197482c12e64327081b3441e320abe4e98076ec2282548bc`; retained native outcomes `7cb6940777098c754851dd3a0ff1ffeb727a616158ef2dc3cb13d6ad19faf9c6`. Source-only work is complete; the next fresh-artifact/native task is blocked on root's new window grant.

## Recovered source-provenance artifact — 2026-10-18

Recovery/assembly window explicitly released to root after **57/57 Linux package cases, pinned types and shell checks passed**, with zero owned units/processes. No native vendor execution occurred. Old 10 artifact/log pins, all 23 frozen source hashes, 12 bundled runtime inputs and the complete 8,526-entry real dependency inventory matched. No dependency installation or content writes occurred.

Before reclamation, a new synced failure receipt retained the zero-byte invalid manifest (`e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`). The interrupted archive was already absent after reboot, so no size/hash was invented. Only the authorized invalid `bundle-source-provenance-v2/` directory was reclaimed. Historical bundle/archive, snapshots, logs, receipts and working dependencies were preserved. Retention metadata: `qualification/storage-failure-before-recovery-20261018T214845Z.json`.

Recovered paths under `/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0/`: `bundle-source-provenance-v2/`, `bundle-source-provenance-v2.tar.gz`, `source-reviewed-literal-recovered-20261018T214845Z.tar.gz`, and `source-provenance-v2-recovered-20261018T214845Z.json`. Safe host receipt: `qualification/source-provenance-v2-recovered-20261018.json`, SHA-256 `5201c8d74bcd01ac87e699bc062bb06c469dc103cba5763883885895185c10ed`.

New manifest SHA-256: `5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50`; complete archive: `c63dbce4087adec4c241f605551d27baf994aad78af95beb1b45ae904ce811fb`; source snapshot: `f3e693a24d1fde322baf0983e96d35e3967da284bba162e0f19390aa20c16bf5`. Manifest v2 contains 8,540 entries (8,536 regular/four links). Wrapper, Node and vendor bytes remain pinned as recorded in the receipt. Build/archive filesystem sync and post-archive verification passed; independent root review remains required.

Both physical host APFS and guest capacity were measured before bundle creation and again before archiving. A **post-check capacity hold** remains: guest available space fell from 1,550,232 KiB before checks to 614,024 KiB at final measurement, below the 1 GiB floor; the additional 936,208 KiB usage is unattributed. Host available space was 7,386,728 KiB. No further large allocations or VM commands followed the compact release handoff. Root must address this hold before further native/build work. Both providers remain disabled; prior native failures are not converted to passes. No Nix, lifecycle changes, paid calls, commit/push/release or historical-data deletion occurred.

## Serialized installed-native matrices — 2026-10-18, 22:19 UTC

Both matrices ran exactly once against the independently approved recovered bundle. Before each, fresh gates passed host >=3 GiB, guest >=1 GiB and no competing compilers/native work. Existing empty credential-free HOME/environment, loopback namespace, 1200 MiB memory, zero swap, 150% CPU, 128 tasks, 190-second outer bound and 180-second inner timeout/5-second kill were unchanged. No source/test/policy/pin changes or reruns occurred.

| Installed matrix | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `qualify:remaining` | 6 | 3 | 0 |
| `qualify:native` | 22 | 0 | 0 |

All three failures are Claude cancel/disconnect/adapter-crash **after the required running marker**. Each reached the fixed harness assertion that the owned foreground command still executes. None was a timeout or turn-ended-before-effect failure; no initialization-schema or unexpected-tool gate failure was observed. The original trace does not instrument permission-callback observed/accepted booleans, so those remain unknown; no rerun was used to fill them in. This proves a local adapter running-effect cleanup failure, not actual guest managed-service/SSH/epoch/revocation recovery. Later harness and outer resource-cgroup cleanup reached zero owned work; that does not turn the three case failures into passes.

Raw logs remain private under `/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0/`: `native-source-provenance-remaining-20261018T221943Z.log` SHA-256 `bee5cfc643987c51f8618665f093ffcda8d79fcf0d5599b0d94cd05884aab9b4`; `native-source-provenance-baseline-20261018T221943Z.log` SHA-256 `537f4725c989f2aa91fc6ff37dabba236be530ea4d159ead02b7ed0de9694ab2`. Safe counts/classification only: `qualification/native-source-provenance-20261018.json`, SHA-256 `9f1313ecd19c2df2b6f53c3f1b68a6154148e570aa4c46e93dc11a4f6a7042cb`. No raw authenticated/vendor log excerpts were exported.

Full post-run verification confirmed the exact approved manifest `5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50`, 8,540 entries and complete archive `c63dbce4087adec4c241f605551d27baf994aad78af95beb1b45ae904ce811fb` unchanged. Final free space: host 7,139,528 KiB; guest 2,194,768 KiB. Cleanup observed zero owned units/processes and the VM window was explicitly released to root before documentation or any fixes. Both providers remain disabled; fixes require the parent's scoped authorization. No Nix, paid accounts, image/lifecycle changes, commit/push/release or unasked rerun occurred.

## Managed running-effect qualification helper — source only, 2026-10-18

`qualification/managed-transport.ts` is a Hearth-side qualification consumer, never an adapter/backend import. `HEARTH_MANAGED_NATIVE_PLAN` selects managed mode in `remaining-native.test.ts`; without it, the original standalone cases remain standalone. A plan selects exactly one original Claude case, labelled `managed-root-service: <original case name>` in test output. Historical standalone **6/9** remaining and **22/22** baseline results remain unchanged; these new helper checks are not native recovery proof.

The root driver supplies a canonical, root-owned, read-only regular JSON file (maximum 32 KiB) under root-owned non-writable parents:

```ts
{caseName, socket, launcher: {path, sha256}, pipeBridge: {path, sha256}, lease,
 workspace, stateDirectory, binding, gatewayPort}
```

`caseName` is the original full Claude cancel/disconnect/adapter-crash name, without the managed prefix. `lease` is the existing strict signed-lease wire object; its UID must be 25000, lifetime at most 60 seconds, and it must be current at plan admission. `binding` is the ACP launch binding, checked against the signed person/machine/thread/run/epoch/policy/model route; workspace and state directory must also match. Root remains responsible for signature verification. Unknown fields, paths with symlink/noncanonical ancestors and writable protected parents fail. Root owns workspace creation/retention/cleanup; the consumer never recursively removes a managed workspace. The frozen bundle is not repackaged; the new root-owned installation path is supplied separately through `HEARTH_ACP_BUNDLE`, with the independently approved manifest pin.

The helper verifies the root-owned launcher and Bash SHA-256 pins, protected paths and root-owned socket, then invokes a fixed qualification FIFO bridge in an empty environment and detached owned process group. `pipeBridge.path` must equal `/usr/bin/bash`; the fixed supervisor program uses `-o pipefail -c`, a catching TERM/reap trap and the background pipeline `/usr/bin/cat <&3 3<&- | "$1" relay --socket "$2" 3<&- | /usr/bin/cat 3<&-`, with only positional launcher/socket arguments. It explicitly saves and closes stdin fd3 as detailed below. No caller-supplied shell text or PATH resolution is accepted. First stdin frame: `{op:"launch", lease, launch_document}` (maximum 16 KiB). First stdout frame: bounded 64 KiB `{accepted:true, handle, ready}`, with matching `handle:{thread,run,epoch}` in both locations. Required ready fields are `workspace_device`, `workspace_inode`, `payload_pid`, `payload_start_time` (required decimal string), and `gateway_url`. Coalesced bytes following the ACK remain ACP input. Native binding/model/command assertions are unchanged; the root bootstrap supplies the private-namespace gateway URL in the admitted credential.

Management uses a separate invocation of the same pinned relay. Requests are `{op:"wait_stopped",handle}` or `{op:"stop_and_wait",handle,reason:"Cancelled"|"Shutdown"}`. The response must be `{stopped:true,report:{handle,unit,status:"Stopped",local_exit,stderr_bytes,cleanup:{cgroup_empty:true,leader_reaped:true,ipc_closed:true}}}` with exact handle equality; request acceptance, uncertain status or any missing/false proof is failure. ACK/receipt/relay waits are bounded at 35 seconds each, covering the root API's <=25-second completion bound. The existing 45-second case and outer driver bounds still apply; exhausting either is failure, never cleanup proof. Root must support waiting on an already stopped handle. Raw relay EOF, including EOF after daemon death, is transport evidence only; it cannot replace the required root receipt.

Cancellation obtains the original ACP cancelled result and preserves its unsupported new/load/checkpoint checks, then requests root StopAndWait before the original owned-command assertion. Disconnect awaits actual relay stdout EOF plus process exit, then root WaitStopped. Actor-crash injection checks the ACK payload PID against `/proc` start time and all four UID values before SIGKILL; it explicitly refuses the relay PID. A separate ACP-facing stream prevents SDK cancellation from destroying the raw relay stream and confusing pipe close with EOF. The original kernel-stamped command, missing completion artifact, exact approved scope, gateway attribution, no-final-answer and unchanged-marker assertions remain in place. Root-owned full-cgroup cleanup is the product mechanism; the fixture does not replace it with PID scans or sleeps.

The scripted gateway accepts an optional explicit loopback listen port so the root-owned fixed Unix bridge can reach it. This is a synthetic upstream, **not** production gateway identity/accounting evidence. Root must run the selected test as UID25000 with the existing empty credential-free environment/HOME, loopback-only namespace and resource/time bounds, forwarding `HEARTH_MANAGED_NATIVE_PLAN`, `HEARTH_ACP_BUNDLE` and `HEARTH_ACP_EXPECT_MANIFEST`. The unchanged `run-native.sh` does not forward the new plan variable; the root driver invokes the one selected test file directly.

Mac proof: seven focused helper cases pass; combined default-plus-helper selection is **59 passed / 0 failed / 5 existing Linux-only skips (64 total)**. A memory-only single-guard counterfactual accepting false cgroup-empty proof produces **6 passed / 1 failed** at the stopped-receipt assertion; repository guards were never relaxed. Real fixed-port loopback HTTP smoke returned 200 with the exact native model, offered Bash fixture and expected synthetic authorization. Existing shell syntax and pinned TypeScript 7.0.2 pass. The package-local compiler launcher initially lacked its Darwin native package; verification used the already installed same-version compiler in the isolated console snapshot, with no installation or dependency changes. All 12 bundled runtime/package source hashes match the recovered-artifact receipt.

No VM commands, root staging, native vendor execution, repackaging, backend/policy/publisher-pin changes or provider enablement occurred in this slice. Root owns managed-native integration and the next RED/staging/runtime window. Await the protected install path and explicit execution grant. Both providers, Nix and commit/push/release remain blocked. Safe source/check metadata: `qualification/managed-transport-source-20261018.json`.

### Root completion alignment — source-only follow-up

The reviewed root API sends `ready.payload_start_time` as a **required decimal string**. Numeric values are now refused rather than normalized. `WaitStopped`/`StopAndWait` may take up to 25 seconds; all helper ACK/receipt/relay bounds are now 35 seconds. The same-handle stopped receipt remains mandatory after transport EOF. There is no automatic relaunch/replay on missing receipt, daemon death, malformed data or timeout.

Focused RED with the prior numeric acceptance and short wait: **7 passed / 2 failed**; current GREEN: **9 passed / 0 failed**, with pinned TypeScript 7.0.2 passing. The timeout check advances a fake clock, not wall-clock sleeps. A separate real-stdin consumer smoke accepted the complete root receipt (exit 0) and refused clean EOF without a receipt (exit 2, cleanup unproven). All 12 bundled runtime/package source inputs remain unchanged. The earlier 64-case result above belongs to the initial helper revision; this follow-up ran the nine focused cases and types only.

Root reports the unchanged reviewed expanded bundle moved, not copied, to `/var/lib/hearth-native-cleanup-20261018/bundle`; only root has verified that VM inventory. This chat has issued no VM command or used its Node path. Actual privileged fixture account/stage creation and RED/native runs remain blocked on explicit human authorization; the idle VM window belongs to P0/root coordination. New safe source hashes/checks are in `qualification/managed-transport-root-wait-20261018.json`. No account, root stage, native test, production backend/policy/publisher-pin change, enablement, Nix or commit/release occurred here.

### Managed cancellation barrier — source only

The managed cancel case now checks the kernel-stamped owned command **immediately after root StopAndWait returns, before disconnect**: its process must be absent or in Z/X state. The existing post-disconnect assertion remains unchanged, as do all effect, gateway, completion and uncertainty assertions. Disconnect can no longer mask a failed cancellation cleanup. This qualifies **Hearth managed cancellation, including explicit root StopAndWait**; ACP `session/cancel` alone remains historically unqualified by the retained standalone failures.

Source-only focused checks: **9 passed / 0 failed / 0 skipped**; pinned TypeScript 7.0.2 passes. All 12 bundled runtime/package inputs still match the retained receipt. The strengthened native assertion has **not** executed: no VM command, native run, account/stage creation, backend/policy/publisher-pin change or enablement occurred here. Root owns the corrected startup/receipt barriers and the next actual RootService run under its serialized grant. Current frozen qualification hashes and scope: `qualification/managed-cancel-barrier-source-20261018.json`. Historical failures remain failures; commit/release and Nix stay blocked.

### Qualification FIFO bridge — source freeze

Direct Node `spawn(..., stdio:"pipe")` produces socketpair fd0/fd1 on this Mac, not the actual FIFOs required by the production SSH relay. The production FIFO and peer-UID guards are unchanged. The qualification helper now uses the pinned fixed Bash/cat pipeline above; its Linux path is `/usr/bin/bash` with `/usr/bin/cat`. Mac-only focused probes use the host's fixed `/bin/bash` and `/bin/cat`, because the `/usr/bin` paths do not exist here. No Linux/native claim is inferred from that substitution.

The controller ends wrapper stdin on disconnect/close; crash ends it immediately after SIGKILL of the ACK-identified payload; cancellation ends it only after the authenticated root StopAndWait receipt. This releases the first cat when the inner relay ends. Finite probes resume paused stdout after reading a frame before joining. Cleanup first allows one second for EOF/drain/normal close, then gives the live Bash supervisor TERM and three seconds to signal/reap its pipeline through a catching trap. Whole-group SIGKILL is only a one-second fallback while Bash remains live. After the supervisor exit event there are no further TERM/KILL signals to its PID/group; cleanup only probes for kernel-observed group absence for up to three seconds. A surviving group, EPERM, incomplete join or timeout is failure, never treated as empty. Stderr bytes are discarded; retained diagnostics are only capped byte-count/truncation metadata (4 KiB ceiling). `pipefail` preserves nonzero relay status. Cleanup failure is secondary: the original launch error remains the aggregate cause and first error.

The wrapper contains only cats/Bash/relay; it cannot stop an escaped vendor actor and is not the product fix. Actual payload containment, same-handle stopped receipts and pre-disconnect cancellation proof still belong to RootService's independently managed cgroup. The original effect/gateway/completion/uncertainty assertions and reviewed publisher/backend bytes remain unchanged.

Observable Mac RED before bridging: **9 passed / 1 failed** at the real fd0/fd1 FIFO assertion. Final focused TAP run: **15 passed / 0 failed / 0 skipped**; pinned TypeScript 7.0.2 passes. Proofs include actual FIFO descriptors, literal metacharacter-containing argv, direct socketpair counterproof, relay exit 37, capped generic stderr metadata, live whole-wrapper-group removal, executable-pin refusal and original-error preservation. Early local setup failures included the absent `/usr/bin/cat` path, finite-probe draining and an incidental error-message expectation; none is a native policy result. An early timed-out local test's exact owned worker/group were removed; no VM resources were touched. No vendor/native test ran here. Frozen hashes/checks/cleanup are recorded in `qualification/managed-fifo-bridge-source-20261018.json`. Both providers, Nix and commit/release remain blocked pending root's actual managed-native proof.

### Orderly supervisor shutdown — replacement source freeze

The `51bd689a…` helper's immediate group kill is superseded. The fixed supervisor program now installs a TERM-catching wait/reap trap and starts the same positional-argument FIFO pipeline as a background job, explicitly retaining stdin on fd3 for the first cat. It closes that extra descriptor in every pipeline child and the supervisor. Background waiting permits the trap to run promptly; the trap ignores repeated TERM in Bash, signals its own still-live group, waits/reaps and exits 143. Normal completion preserves the `pipefail` job status. The helper waits for EOF/drain first and records the supervisor's exit event; it never escalates against a group whose supervisor has exited. The final group check is a non-delivering signal-0 existence probe, not a PID scan or permission to kill a surviving/reused group.

The existing active pipeline test was strengthened, not replaced: it still requires whole-group absence and now also requires Bash's caught TERM exit `[143,null]`. A new EOF case requires normal `[0,null]` and group absence. With the old helper those two checks fail: **14 passed / 2 failed**. Current focused TAP selection: **16 passed / 0 failed / 0 skipped**; TypeScript 7.0.2 passes, with zero owned local processes after cleanup. Existing FIFO, nonzero-status, pin, error-preservation and root-receipt checks remain green. No fallback-KILL or adversarial PGID-reuse runtime proof is claimed; those paths remain bounded and fail uncertain if cleanup cannot be proved. Linux/actual RootService/vendor execution remains pending under the parent's grant, not substituted by Mac probes.

New helper SHA-256: `0c67a16b38b8b35159e5daac69510424f896ae379a10621f5a037dae955ed61f`. All 12 bundled runtime/package inputs and the original managed effect assertions are unchanged. Full source hashes, red/green evidence and bounds: `qualification/managed-fifo-orderly-source-20261018.json`. Source is frozen; no VM commands, backend/policy/vendor-pin changes, provider enablement, Nix or commit/release occurred.

## Actual managed Claude running-effect cleanup — 2026-10-19 UTC

The parent executed the three selected cases in a fresh, explicitly authorized fcnest-only locked UID/GID25000 fixture through the actual signed RootService. Sanitized final evidence and independent cleanup: [managed-native-cleanup-final-20261018.json](../../docs/experiments/provider-registry-verification-2026-10-18/managed-native-cleanup-final-20261018.json). This chat reviewed that record without issuing VM commands or rerunning tests.

| Selected managed case | Passed | Failed | Skipped |
|---|---:|---:|---:|
| Cancel, including explicit root StopAndWait | 1 | 0 | 0 |
| Controller disconnect | 1 | 0 | 0 |
| Actual ACK-identified adapter SIGKILL | 1 | 0 | 0 |

Each case reached the real running marker under UID25000, retained the missing-completion assertion and obtained an authenticated same-handle root `Stopped` receipt with `cgroup_empty`, `leader_reaped` and `ipc_closed` all true. The cancel case includes the owned-command check immediately after root StopAndWait and before disconnect, plus the existing post-disconnect check. Actor crash targets the ACK payload after PID/start-time/UID verification, not the wrapper or relay. All eight frozen qualification inputs matched, including helper `0c67a16b38b8b35159e5daac69510424f896ae379a10621f5a037dae955ed61f`.

Independent mandatory cleanup verified the fixture account/GID/home/stage and all per-case roots absent, zero UID processes and zero owned units. Compiled binary pins were unchanged; the complete archive was retained with SHA-256 `c63dbce4087adec4c241f605551d27baf994aad78af95beb1b45ae904ce811fb`. The parent explicitly released fcnest to P0. Raw traces remain private; no credential or vendor-log excerpt is reproduced here.

**Qualified scope is managed running-effect cleanup through RootService, not ACP cancellation alone.** The original standalone Claude cleanup failures remain failures. This result does not qualify the full machine-bound production gateway/accounting path, a Hearth guest boot, native checkpoint/export/resume or general native recovery. It does not enable either provider or establish market/release readiness. The source freeze is preserved; this follow-up changes documentation only. Commit/push/release, provider enablement and Nix remain blocked.

## Codex callback correlation and unsupported-event guards — 2026-10-19

This source-only slice changes Codex callback handling, not vendor/sandbox/approval settings. Native approvals, text, item events and completion now wait for the `turn/start` response and require its exact native turn ID plus the active thread/context. Early callbacks use the existing bounded native handler/request machinery; a rejected turn start rejects their readiness gate. Permission replies recheck the same context/readiness gate after the asynchronous decision, so a retired turn cannot acquire a late grant. No claimed `turn/started` notification is used as authority to bind the turn.

The prior blanket notification drop is replaced by an explicit non-authoritative telemetry set and an item-type allowlist. Unsupported item variants, including MCP/dynamic/collaboration execution, and unknown notification methods interrupt instead of silently completing. The classification is grounded in the unchanged [Codex 0.163.0 notification declarations](https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/app-server-protocol/src/protocol/common.rs#L1948-L2035) and [item variants](https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/app-server-protocol/src/protocol/v2/item.rs#L236-L433), resolved from tag `rust-v0.163.0` at commit `83086188ae0614bd882818ff1aa23f3194962012`. This static source review is not a binary-signature or native-enforcement proof. Known telemetry never grants execution, settles billing or verifies completion; unqualified future events remain refused rather than accepted through a prefix/wildcard.

The new public-seam tests run the real `CodexBackend` and `NativeProcess` against an owned scripted Node child (`qualification/codex-peer.ts`). The test intercepts only the exact vendor spawn and rejects any unexpected spawn; no Codex/vendor binary or provider endpoint executes. A permitted fixture response causes a real owned file effect. Stale approval, stale completion before a new start ACK, foreign-thread scope, rejected start and unsupported events cannot obtain approval/effect/success. Valid early approvals, existing file-change mapping and known telemetry remain usable. These are protocol/consumer regressions, not native file-change/tool-policy qualification.

Those tests also exposed `NativeProcess.fail()` followed by `close()` re-signalling an already-stopped group and masking the original refusal with a cleanup error. `close()` now skips the group signal when shutdown was already issued, while still awaiting the existing child/reader/handler joins. This is not a replacement for RootService descendant containment or its authenticated stopped receipt. The shared `stopGroup` helper, Claude backend/policy, vendor pins, launch schema and compatibility availability flags are unchanged.

Observed initial run: **3 passed / 8 failed**, including the separate repeated-close failure. After the single-stop guard, the scoped correlation/unknown-event RED is **4 passed / 7 failed (11 total)**. Final focused selection adds rejected-start teardown coverage and is **12 passed / 0 failed / 0 skipped**. The updated default package selection is **64 passed / 0 failed / 5 existing Linux-only skips (69 total)**; TypeScript 7.0.2 passes. Separate real-stdio smoke observations: valid early approval produced one decision and `turn-1` effect; stale approval was refused with zero decisions and no effect. All local scripted children were joined and the final owned-process check was zero. No VM command, npm/dependency install, bundle build, paid/provider request, Nix or release action ran.

The changed bundled inputs are `codex.ts`, `native-process.ts` and the package test command in `package.json`; the other nine recorded runtime/package inputs, including vendor lock/policy/launch files, remain unchanged. Existing archives and the three managed Claude cleanup receipts remain historical evidence, not proof of a newly packaged Codex candidate. A new measured bundle and independently supplied manifest pin plus serialized native acceptance are required before any production admission. Providers and commit/release remain blocked; real-stack proof still precedes UI. Source hashes/results are in `qualification/codex-correlation-source-20261019.json`.

Storage ownership clarification: the old `hearth-acp-implementation.yE8FivSa/offline-bundle-v2` expansion and relative candidate `node_modules` link were generated by this chat and have no queued/current user here. The parent independently reported archive/full-inventory/open-descriptor/reference checks and owns the scoped reclamation/restoration note. Preserve the `acd8da8cf1e075d2e643ef9537d8ab1478b22e0e3d05bb2190eff678bdf67ff0` archive, sources, logs, evidence and all targets. This chat has no running/queued guest npm operation and did not reclaim or inspect VM storage itself; Mac installed dependencies remain in use for the bounded checks above.
