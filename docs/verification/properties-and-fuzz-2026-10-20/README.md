# Property tests and fuzz targets (2026-10-20)

**Asked:** keep the core in Rust, state its properties, and fuzz them.

**Downloads (approved).** Reported with sources and sizes before fetching:

- **`proptest` 1.12.0** (default features off, `std` only), with
  `core_detect`, `rand_xorshift` and `unarray`: 254,866 bytes from
  crates.io.
- **Nightly Rust** for the Mac, minimal profile (build of 2026-10-19):
  91.5 MB from static.rust-lang.org, 454 MB installed.
- **`cargo-fuzz` 0.13.2**, built from source: about 9.9 MB of crates.
- **The fuzz workspace's crates** (`libfuzzer-sys`, `arbitrary`, and what
  the fuzzed crates need on the Mac): about 4.9 MB.

**Two downloads I had not listed:**

- **`cargo fetch` in fcnest** fetches every target platform's crates, not
  just Linux's. That came to 101 crates, 24.5 MB compressed, mostly
  Windows-only, and they unpacked to 258 MB. The unpacked copies were
  deleted, so cargo re-extracts them on demand; the compressed files
  stayed so builds still work offline. fcnest's free space went from
  728 MB to 447 MB, then back to 704 MB.
- **rustup updated itself** from 1.29.0 to 1.29.1 when nightly was
  installed.

## Properties (proptest, 256 cases by default)

| Property | Where | What it says |
|---|---|---|
| `edits_apply_exactly_or_not_at_all` | `tests/properties.rs` | A language server's edits to text with multi-byte characters are refused (out of range, inside a character, overlapping), or give exactly a reference splice. Never a panic. |
| `a_portable_schema_has_no_bounds_and_keeps_the_rest` | `tests/properties.rs` | No numeric `maxLength`/`maxItems` survives at any depth; everything else is kept; a second pass changes nothing. |
| `any_quoted_string_reaches_the_shell_unchanged` | `tests/properties.rs` | `sshexec::quote` of any string without NUL goes through a real `sh` unchanged (64 cases). |
| `one_file_has_one_key` | `threads/calls.rs` | `tree_key` gives one absolute, resolved key for a file however it is written (`./`, `x/..`, `//`, absolute), and re-keying a key changes nothing. |
| `frames_do_not_depend_on_chunking`, `any_bytes_decode_the_same_however_cut` | `provider-http/src/generic.rs` | An SSE stream decodes to the same frames, or the same refusal, however the network cut it. |
| `only_an_exact_marker_names_a_group` | `sshexec.rs` | A process group is taken only from an exact `hearth-pgid=<n>` first line with n > 1, and no other stderr byte is lost. |

**Every property also passed twice at 2,000 cases**
(`PROPTEST_CASES=2000`).

### Red proofs (`mutants.py`, `mutants.json`): 6/6 red, each with a shrunk counterexample

| Mutant | Counterexample |
|---|---|
| edits inside a character are allowed | text `"🙂\n\n"` and an edit ending at byte 1 (inside 🙂): a panic |
| arrays in a schema are not made portable | `[{"maxLength":0}]` keeps its bound |
| quotes are not escaped | the text `'`: "Unterminated quoted string" |
| `..` is not resolved | `w = "/a", p = "a", x = "a"` |
| one frame per chunk | a two-frame stream |
| any group id is accepted | a marker naming group 1 or below |

**What the red proofs caught in the tests themselves:**

- **The group-id mutant first stayed green.** Ids were drawn from -5 to
  100,000, so the boundary at 1 almost never came up. The generator now
  favors ids near it.
- **That better generator then found a wrong oracle.** The test judged its
  first generated part (`hearth-pgid=1` with no newline), not the stream's
  real first line (`hearth-pgid=10`, a valid marker the code reported
  correctly). The oracle now reads the first line the way the parser does.

## Fuzz targets (`fuzz/`, cargo-fuzz with libFuzzer and AddressSanitizer)

- **`sse_frames`:** any bytes, cut anywhere, must give the same frames
  whole and cut.
- **`codecs`:** any body through the OpenAI-compatible, Anthropic and
  Responses decoders, buffered and line by line as SSE data, must not
  panic.
- **`provider_binding`:** any text through `ProviderBinding::decode`. A
  binding that decodes must encode, and decode back equal. It is seeded
  with two real encoded bindings (`fuzz/seeds/provider_binding`), so the
  fuzzer starts from bindings whose digests check.
- **How the targets reach the code.** They use
  `hearth_agent_provider_http::fuzzing`, a hidden module compiled only under
  `--cfg fuzzing`, which `cargo fuzz` sets. Normal builds are unchanged;
  the crate declares the cfg (`unexpected_cfgs`).

**Two minutes each on the Mac (aarch64-apple-darwin, nightly 2026-10-19):
no crash.**

| Target | Inputs run | Per second | Coverage | Corpus |
|---|---|---|---|---|
| `sse_frames` | 3,505,664 | ~29,000 | 320 edges | 445 inputs, 214 KB |
| `codecs` | 6,035,296 | ~50,000 | 1,622 edges | 2,005 inputs, 509 KB |
| `provider_binding` | 22,335,009 | ~185,000 | 3,406 edges | 3,420 inputs, 1.1 MB |

### Red proofs (`fuzz_mutants.py`, `fuzz_mutants.json`): 3/3 found

| Planted bug | Target | Found |
|---|---|---|
| the framer drops one byte after each record | `sse_frames` | frames differed whole vs cut (9-byte input) |
| the OpenAI decoder unwraps `usage.total_tokens` | `codecs` | panic on a 4-byte input |
| the binding decoder panics on a bad model name | `provider_binding` | panic on a mutated seed |

Each was found while the fuzzer replayed the corpus from the two-minute
runs, before any new input. That corpus, built on the correct code, already
holds inputs that expose these bugs. The crashing inputs are in
`mutant-artifacts/`, the logs in `mutant-logs/`.

## Whole tree (aarch64 `fcnest`)

- `cargo fmt --all -- --check` and
  `cargo clippy --workspace --all-targets -- -D warnings`: clean. The
  `fuzzing` module is not compiled there.
- `cargo test --workspace --no-fail-fast`: 1,012 passed, 0 failed, 32
  ignored (166 suites), the eight properties among them.
- `hearth-control` as `hearth_app`: 407 passed, 0 failed, 5 ignored.
- **Disk.** fcnest ran out of disk twice on the way:
  - Adding `proptest` changed the dependency hashes, so every test binary
    was built anew beside its old copy.
  - The role run (`-p hearth-control`) builds its own variant of each
    binary.
  - Removing older duplicate test executables freed 2.4 GB each time. They
    are build output and are rebuilt when needed.

## Running them

```bash
cargo test -p hearth-control --test properties
```

```bash
PROPTEST_CASES=2000 cargo test -p hearth-agent-provider-http --lib sse_properties
```

```bash
cd fuzz && cargo +nightly fuzz run provider_binding corpus/provider_binding seeds/provider_binding -- -max_total_time=120
```

- **After a mutant run in fcnest,** the files had to be touched before
  building again: syncing from the Mac set their times back, and cargo
  reused the mutated build. That happened once here: an SSE property
  "failed" with the mutant's exact behavior. Fixed later the same day: the
  sync now merges by content
  ([lima-sync-rebuilds](../lima-sync-rebuilds-2026-10-20/README.md)).

## Not covered

- **Most of `hearth-control` is not fuzzed.** Its dependencies (Postgres,
  axum, tokio) are too heavy for a sanitizer build on this disk. Its pure
  pieces are covered by the properties above.
- **Fuzzing ran on macOS, not Linux.** The fuzzed crates are platform
  neutral.
- **No fuzz run in CI.** CI is billing-blocked; the targets run by hand.
- **Some properties named earlier are not written yet:** the memory log as
  a function of the journal, and budget admission. Both need a database or
  a run; they stay example-tested.
