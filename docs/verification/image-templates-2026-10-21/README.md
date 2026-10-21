# Private image templates (2026-10-21)

**Asked:** the part of section 4 of the
[nix-grpc plan](../../plans/nix-grpc-builds.md#4-durable-jobs-and-private-template-authority)
that needs no builder:

- private image templates authorized when images are listed and when
  machines are created;
- templates selected by a team-scoped name, and image names only for public
  base images;
- durable template records, with one per-host receipt keyed by (host,
  artifact).

It builds on the host materializer
([host-materializer](../host-materializer-2026-10-21/README.md)). Build
jobs wait for the builder.

**Where:**

- **hearth-host:** `Image::artifact` and the create check (`src/model.rs`,
  `src/host.rs`), and a `receipt` RPC (`src/rpc.rs`).
- **hearth-control:**
  - migration `0035_image_templates.sql`;
  - `src/service/templates.rs`;
  - machine creation, placement, the image list and host checks
    (`src/service.rs`);
  - the routes (`src/http.rs`);
  - `Action::ManageTemplates` (`image.template`, instance admins and the
    local admin; `src/authz.rs`, `tests/authz_table.rs`).
- **Tests:** `tests/image_templates.rs`, plus a `FakeRpc` host accessor and
  a misbehaving-reply hook in `tests/common/mod.rs`.

## The rules

- **Private images.** An image a host materialized carries its artifact. The
  host creates a machine from it only for a request naming that artifact. To
  any other request it answers `no image named <name>`, word for word what
  it says for a missing image. Images an operator imported from paths carry
  none: they are the public base images.
- **Giving a template.** Only instance admins give a host's artifact to a
  team as a template, from the host's receipt. The receipt is taken only
  when it is about the artifact asked for.
  - A template is one build: its manifest digest.
  - Another host joins it only with an artifact of the same build.
  - One (host, artifact) is one template, a template is on a host at most
    once, and a team's template names are unique.
- **Using a template.** Only the team's members list its templates, and they
  create machines from them by name, within the team. Another team has no
  template of that name.
  - Such a machine is placed only on a host where the template is ready.
  - The create sends that host's image name and artifact.
- **Names.** `GET /api/v1/images` and a host check's image list
  (`hosts.images`) hold only public images. So a guessed private host image
  name meets what a name no host has meets:
  - on a checked host, a 409 from placement, "no host has image ...";
  - on an unchecked one, the host's own refusal.

  The answer is the same for the template's own team as for another.

## Tests (aarch64 `fcnest`; real Postgres, the in-process host behind `FakeRpc`)

`tests/image_templates.rs` has five tests:

- **Only its team lists a template and creates machines from it.**
  - A private image is not listed.
  - A member cannot give one.
  - Another team cannot list the template, has none of its name, and cannot
    create machines in the team.
  - The member's create sends the artifact.
  - Sending both an image and a template is a 400.
- **A private image by name is refused exactly as a missing one.** The
  checked and unchecked host, times the template's team and another team,
  all compared word for word.
- **A template is placed only where its build is ready.**
  - With the ready host cordoned, the template has nowhere to go, though a
    public image is placed on the other host.
  - Another host joins only with the same build.
  - The uniqueness rules hold.
- **A receipt about another artifact is not taken.**
- **The tables hold on a fresh and an upgraded database.** The upgraded one
  had data before migration 35; on both, nine inserts or deletes that break
  the rules are refused.

`hearth-host`'s `tests/materialize.rs` gained one test: a materialized
image is created from only by naming its artifact, and its receipt is
served over RPC.

**Results:** `--release --locked --offline -j2`.

| Run | Suites | Passed | Failed | Ignored |
|---|---|---|---|---|
| `-p hearth-control` | 87 | 449 | 0 | 5 |
| `-p hearth-control`, `HEARTH_TEST_DATABASE_ROLE=hearth_app` | 87 | 449 | 0 | 5 |
| `-p hearth-host` | 19 | 134 | 0 | 0 |

- **What the trees held.** Both hearth-control runs included another
  session's uncommitted redaction work (migration 0036) from the shared
  tree.
- **An earlier run.** It failed 10 tests in that session's files, which it
  then fixed. One of them, `journal_redaction.rs`, hard-coded the migrations
  an upgrade from 33 applies; any new migration broke it.
- **Warnings and disk.** There were no compiler warnings. fcnest ran out of
  disk during linking, twice; pruning older duplicate test executables
  (`~/prune-dups.py`) freed 1.7 GB each time.

### Red proofs (`mutants.py`, `mutants.json`): 13/13 red

Logs are in `mutant-logs/`. With these mutants applied:

| Mutant | What broke |
|---|---|
| the host takes a private image by name | a guessed private name made a machine (201) |
| a materialized image is public | the receipt no longer names the artifact, so no template can be given |
| private images listed | `GET /api/v1/images` listed `build` |
| a host check lists private images | `hosts.images` held `build` |
| a template of any team | the other team created from acme's template (201, not 404) |
| members give templates | a member gave one (201, not 403) |
| the create omits the artifact | the host refused the template's own create (502) |
| a template placed anywhere | placed on a host without it, where the host refused it (502, not a 409 from placement) |
| another build joins | a different build joined the template (200, not 409) |
| a receipt about another artifact taken | a misbehaving host's receipt was taken |
| one artifact, many templates | another team got the same artifact as a template |
| a template twice on a host | a second receipt for one template and host was stored |
| team removal cascades | a team with a template was removed |

**What the red proofs changed in the tests:** the "team removal cascades"
mutant first stayed green. The test's only template was on a host, and that
host row kept the team from being removed anyway, so the case never tested
the team's own rule. The test now also removes a team whose template is on
no host. That mutant and "a template twice on a host" were rerun after the
change. The other 11 come from the run before it, which did not change their
tests.

## Not covered

- **No build jobs.** Build requests, attempts, leased workers, cancellation
  and restart recovery are not built. Neither are the build logs and
  downloads whose denials section 4 also names: none of them exists without
  the builder.
- **No template management beyond creating.** Templates cannot be removed,
  renamed or retired, and the database refuses removing a team or host a
  template is on. Nothing yet checks that a host still holds a template's
  image after it was recorded; a create then fails at the host.
- **No console.** The console's create form still offers images only.
- **Real hosts.** This used the in-process host (`FakeSys`), not a real
  import or real SSH RPC. The `receipt` RPC and the create's `artifact`
  field travel in the same JSON `hearth-host rpc` already reads.
- **Leftover rows.** A guessed name on a host never checked still reaches
  the host, which refuses it, as it refuses any missing image. That keeps
  the existing behavior of leaving the reserved machine row in `creating`
  for reconciliation.

## Running them

```bash
cargo test -p hearth-control --test image_templates
```

```bash
python3 docs/verification/image-templates-2026-10-21/run_mutants.py
```

Run the mutants inside the VM copy, holding the VM alone.
