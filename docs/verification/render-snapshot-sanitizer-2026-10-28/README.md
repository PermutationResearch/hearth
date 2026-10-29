# Render snapshots: the sanitizer — 2026-10-28

Source: branch `feat/render-snapshots`, from `slice-2/control-plane`
`32e73e7`; the sanitizer is commit `fdcce0b`. This is step 1 of
[HTML previews as static snapshots](../../plans/html-render-static-snapshots.md),
proof P2. Nothing in `hearth-control` uses it yet, and `html_render` stays
disabled.

## What was built

`crates/hearth-render-sanitize`, a pure crate. `sanitize(rendered)` turns
the DOM a page's scripts leave into a `Snapshot` (the page to serve), or
refuses it:

1. ammonia 4.2.4 keeps an allowlist of HTML and SVG elements and
   attributes. It removes script, frames, forms, `meta`, `base`, `link`,
   `foreignObject`, MathML and SVG animation. Links keep only `http(s)` and
   always get `target="_blank" rel="noopener noreferrer"`. `use` keeps only
   `#id` references. Images keep only `data:image/` sources.
2. The cleaning runs again until a pass changes nothing (at most 4 passes),
   or the page is refused as `Unsettled`.
3. `violations` parses the exact page to be served with html5ever 0.40,
   records every element the parser creates and checks it against the same
   lists, without ammonia's code. Anything it finds refuses the page as
   `Unsafe`.

ammonia keeps its DOM module private in 4.2.4, and there is no
`markup5ever_rcdom` for html5ever 0.40, so step 3 uses a small `TreeSink`
that records nodes and builds no tree.

## Findings while building it

- **One pass is not stable.** The first property run shrank to
  `<a href="javascript:alert(1)"><table><a href="javascript:alert(1)">`.
  Cleaned once, it gives a tree with an `<a>` inside an `<a>`, which a parser
  reads back in another shape. Pages built by script hold such trees often
  (a `<div>` appended inside a `<p>`), so step 2 was added. This is a
  stability problem, not a safety one: the check passed on both shapes.
- **What the reader sees can differ from Chromium's live DOM** for the same
  reason. P6 (screenshots) in step 4 should include a page whose script
  builds a non-conforming tree.
- The first idempotence failure was a `\n` after `<!doctype html>` in the
  wrapper, which became a text node on the second pass. Fixed.

## Checks

All on macOS (Darwin 25.5.0) with rustc 1.99.0, from a worktree outside
`$HOME` with a private `CARGO_HOME`, so no ra-jit wrapper, through the
machine build queue.

| Check | Result |
| --- | --- |
| `cargo test -p hearth-render-sanitize --offline` | 15 passed: 12 examples (`tests/sanitize.rs`), 3 properties at 4096 cases each (`tests/properties.rs`) |
| `cargo clippy -p hearth-render-sanitize --all-targets --offline -- -D warnings` | clean |
| `rustfmt --check`, and `scripts/check-before-commit.sh` on the staged files | passed |
| `cargo +nightly fuzz run render_sanitize <corpus> seeds/render_sanitize -- -max_total_time=300 -max_len=8192` | 474,940 runs in 301 s, no failure |

The properties: a page built from 64 pieces known to trouble sanitizers
(mixed-case scripts, entity-encoded URLs, namespace switches, raw-text
elements, comments, CDATA) is never refused as unsafe, and cleaning the
served page again changes nothing. Any text up to 300 characters is never
refused.

## Red proofs

Five, in `tests/mutations/render-snapshot-*`. For each one, the exact test
in its `check` passed on `fdcce0b`, failed (status 101) with `defect.patch`
applied, and its output matched `expect`. The patch was then reversed, and
`lib.rs` hashed the same as the commit.

| Mutation | Defect | Shrunk failing case |
| --- | --- | --- |
| `render-snapshot-check-catches-what-ammonia-keeps` | ammonia's tag list alone also allows `meta` | `<meta http-equiv="refresh" content="0;url=https://e.test/">`: the check finds `element <meta>` |
| `render-snapshot-urls-only-web-links-and-data-images` | the URL filter is off | `<table><a href="//e.test/">` |
| `render-snapshot-links-open-in-a-new-tab` | links no longer get `target="_blank"` | `<a href="https://ok.test/">` |
| `render-snapshot-cleaned-to-a-fixed-point` | one pass only | the nested `<a>` above changes shape on the second pass |
| `render-snapshot-check-finds-elements` | the check skips unknown elements | the worked example misses `<meta>` and `<script>` |

**Deviation:** the committed `check` scripts run through
`scripts/lima-dev.sh` in `fcnest`, as the other Rust proofs do. They were
run on macOS instead, as plain `cargo test -p hearth-render-sanitize
--test <t> -- --exact <name>` with the same selectors and `expect`. The
crate has no Linux-only code. The VM replay was not run.

## The fuzz target cannot find these defects by itself

With `render-snapshot-links-open-in-a-new-tab` applied:

- Replaying `seeds/render_sanitize/hostile.html` failed at once
  (`the allowlist left ["a link without target=_blank"]`, exit 1). The
  target's assertions work.
- Searching from an empty corpus did not find the defect: 357,646 runs in
  121 s without a dictionary, 326,591 runs in 121 s with
  `render_sanitize.dict`, and 443,369 runs in 301 s with the dictionary and
  `-len_control=0`.

So the fuzz target shows that input never crashes or panics the sanitizer.
The grammar-built properties are what catch a rule removed from the
allowlist; keep them as the guard. Run the target with its seeds and
`-dict=render_sanitize.dict`.

## Not run

- The VM replay of the five `check` scripts.
- Anything in `hearth-control`, Chromium or the console: steps 2 to 4.
