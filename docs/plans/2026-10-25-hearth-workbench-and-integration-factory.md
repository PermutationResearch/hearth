# Hearth workbench and integration factory implementation plan

> **For Hermes:** Use subagent-driven-development skill to implement this plan task-by-task.

**Goal:** Add project contracts, review feedback linked to existing tasks, and reusable deterministic browser integrations to Hearth.

**Architecture:** Reuse person-bound machine execution and the immutable thread journal for observed specs and review feedback. Keep existing task state and verified publication authoritative. A separate local MCP integration factory lets an existing coding agent explore public read-only sites, produce a bounded plan and typed wrapper, then serve an explicitly approved immutable artifact without model calls.

**Tech Stack:** Existing Rust/axum/PostgreSQL/toml modules; React/TypeScript console; Node ESM and the existing pinned Playwright version. No new application database tables, model runtime, IDE engine, extension marketplace or live deployment.

## Baseline and boundaries

Start at `6818c27` in `/Users/cno/hearth-wt/heartbox-standalone`. Phase 2 is committed separately: 124 software tests, current CLI/Control builds and staged hooks passed. Native VM qualification is still pending. Preserve `/Users/cno/hearth` and all private evidence/history. Use one Cargo build at a time in the private target, with a 1 GiB free-space reserve. Reuse available Node/browser dependencies read-only after checking their provenance; do not download a browser or mutate shared dependencies.

The user explicitly added generated browser integrations to this implementation. This first factory supports public read-only pages, GET/HEAD network requests, stable role/name/test-ID locators, URL/input parameterization and bounded extraction. Login/2FA, external writes, arbitrary generated executable source, HTTP reverse engineering, hosted browsers and automatic model repair are later contracts. Failure never automatically replays a possibly dispatched browser action.

## Task 1: Project contract graph

**Files:** Create `crates/hearth-control/src/specs/{mod.rs,graph.rs,http.rs,scan.py}`, `src/tools/specs.rs`, `src/threads/specs.rs`, `tests/project_specs.rs`, `docs/operations/project-specs.md`. Root wires `lib.rs`, `tools.rs`, `threads/{mod.rs,calls.rs}` and `http.rs`.

1. Write public core tests for metadata/body preservation, duplicate IDs, missing parents/dependencies and cycles; run before implementation and retain the actual failure.
2. Use Markdown `SPEC.md` files beside code and Markdown under `docs/specs/`, with TOML frontmatter using the existing parser:

```markdown
+++
id = "orders"
type = "contract"
title = "Order publication"
status = "active"
parent = "architecture"
depends_on = ["authorization"]
tags = ["orders"]
+++
Only verified candidates may publish.
```

3. Implement a bounded Python3 `-I` scan, ignoring Git/dependency/build/scratch trees, symlinks and nonregular files. Report limits/malformed documents explicitly. Do not execute project code, hooks or filters. Return raw path/content files; Rust owns parsing, SHA-256, graph and validation. Define documented byte/file/count caps; do not return partial success without a truncation marker.
4. Add `spec_refresh` as an inside/read-only machine tool (`Replay::Safe`). Its validated complete result becomes `specs.snapshot` in the journal atomically alongside tool completion; the agent gets a compact summary. Local `spec_list`, `spec_get`, `spec_search`, `spec_graph`, `spec_validate` query the retained snapshot and state its age. No automatic remote scan on viewing.
5. HTTP contract:
   - `GET /api/v1/threads/{id}/specs` → `{snapshot:null | {seq,at,byPerson,snapshot:{format,nodes,issues,truncated,...}}}`.
   - `POST /api/v1/threads/{id}/specs/refresh` → new retained snapshot; editor-only explicit person-bound refresh, close/join before propagating errors.
6. Add an accessible Specs section to the existing changes/workspace surface. Show retained nodes, dependencies, validation issues and Markdown content; editor Refresh action. Empty/error/truncated states must be visible.
7. Verify real scanner fixture behavior including edited files, bounds and Python import isolation; restricted PostgreSQL/HTTP viewer/editor behavior; targeted console tests and typecheck. No claim of native transport qualification.

## Task 2: Anchored review and task visibility

**Files:** Create `src/review/{mod.rs,types.rs,anchors.rs,http.rs}`, `src/threads/review.rs`, `tests/workspace_reviews.rs`; console `src/components/ReviewFeedback.tsx`, `src/workbench.ts`, `tests/workbench.test.tsx`. Modify `diff.ts`, `DiffReview.tsx`, `ThreadView.tsx`, query/types and task details as needed. Root owns shared module/route registration.

1. Add failing public tests for valid line anchors, forged hashes/quotes, stale/redacted sources and authorization.
2. Use the existing immutable `changes.snapshot` event as the anchor source. Authorized historical redaction is an exception: validate the current visible payload, not only its original journal digest. Current source SHA is server-derived canonical JSON SHA-256. Anchor exact path, side, line range and quote; unsupported/binary/unplaced text is refused clearly. Do not relocate a stale anchor.

```ts
type ReviewAnchor = {
  snapshot_seq: number;
  snapshot_sha256: string;
  path: string;
  side: "before" | "after";
  line_start: number;
  line_end: number;
  quote: string;
};
```

3. Persist `review.comment` and resolution events in the existing journal, with stable comment UUIDs. Follow journal ancestry/thread-lock → machine-counter order. Same-ID/same-payload retry is idempotent; changed payload conflicts. Viewers read; editors comment; author/thread starter may resolve subject to current editor access. Validate optional task ID using the existing same-machine task scope.
4. HTTP routes under `/api/v1/threads/{id}/review`: GET `?source_seq=N`, POST `/comments` `{id,anchor,body,task_id}`, POST `/comments/{comment}/resolve` `{resolved}`, POST `/context` `{ids}`. Context returns a bounded structured draft for selected open, placed comments. It does not run an agent or mark anything sent.
5. Extend diff parsing with old/new line coordinates, including hunks/deletions/context. Add accessible per-line comment selection and a feedback list. Show stale/unavailable/resolved status and task links. Both duplicated responsive/profile mounts share server-backed state.
6. **Add feedback to message** appends/previews server-derived context in the existing controlled composer, preserving any draft. Only the starter can use the message composer; normal Send remains explicit and retains existing approval/spend behavior. No new submission admission or idempotency claim about `message_turn`.
7. Project recent review links into optional `TaskDetail.review_feedback`; show source/thread/status links without creating or closing task state. Agent-reported `todo` remains separate from verified task outcomes.
8. Verify journal retention, cross-person/machine refusal, retry semantics, redaction, context bounds, parser coordinates, draft preservation and task links. Prove meaningful guard regressions red then restored green. No remote machine access on read.

## Task 3: Local integration factory

**Files:** Create `tools/hearth-integrations/` with `package.json`, ESM modules under `src/`, Node public tests and local fixture pages, generated TypeScript template and `README.md`; add focused operator documentation and client configuration examples. Worker owns this entire package and its docs, not Rust/UI files.

1. Write failing public CLI/MCP/artifact tests before implementation. Use Node's built-in test runner and lazy Playwright loading. MCP initialize/tools-list must need neither browser nor model credential.
2. Expose a minting MCP harness to an existing Hearth/Codex/Claude agent: begin draft, navigate/inspect public page, fill/click within its approved read-only network envelope, write/validate a parameterized plan, inspect its canonical digest and diagnostics. Browser actions run only on explicit tool calls. Origin/GET-HEAD policy and locator/schema rules are enforced in the host before dispatch; browser network routes also enforce the envelope.
3. Durable artifact `hearth.integration.v1`: canonical JSON plan, strict input/output schemas, exact origins, stable locator actions, parameter bindings, bounded extraction, generated `src/operation.ts` wrapper, MCP launcher/config, and review/provenance metadata. Do not evaluate arbitrary model JavaScript. The JSON plan is authoritative; the typed wrapper is generated and reviewable.
4. Guardian validates every operation before browser dispatch and validates final source/plan/fixtures. A model review is not authority. Publication/serve approval must bind an explicit operator-supplied digest; mint tools cannot self-approve or edit an approved version. Preserve prior versions and receipts. Document local approval's actual authority boundary and relationship to Hearth verified publication; do not fabricate a remote sealed publication receipt.
5. Runtime/MCP serve accepts only the approved artifact digest, verifies all artifact inputs against it, validates parameters and outputs, runs the fixed plan interpreter with Playwright, and returns bounded structured results. There is no model/provider code, key or auto-reasoning path in runtime execution. No automatic retries/healing. Cancellation owns/joins browser work and returns explicit uncertain/failed completion with local diagnostics.
6. Run a genuine local fixture journey: model-facing browser inspection/draft calls → candidate artifact → Guardian refusal cases → explicit digest approval → deterministic MCP calls for multiple different inputs → schema-correct results. Include selector/site breakage diagnostics, origin/non-GET refusal, altered approved artifact refusal and cancellation/cleanup. This qualifies local browser fixtures, not a real external-site/login integration.
7. Provide commands to mint/inspect/check/approve/serve and add the generated server to Hearth and other clients. No installation into user clients, paid inference, external login or serving deployment is implicit.

### Direct built-in runtime access

Final source inspection found that Hearth Control has no generic stdio MCP client. The local MCP factory alone does not fulfill direct generated-server access from the built-in agent. Add a dedicated `integration_run` tool through the existing person-bound machine command seam, with an operator-configured factory command and explicit artifact/input arguments. Classify it Outside, changing and never replayable, preserving normal approval. The factory's CLI `call` command starts and joins the generated `serve` subprocess, performs MCP initialization/list/call, and returns its validated response. No generic client registry, browser minter bridge or dependency installer is added. Interactive browser minting remains available through MCP-capable clients; live guest dependencies and native transport remain separate qualification gates.

## Integration and review

Implement independent backend/package slices in separate owned files, preserving others' edits. Root integrates shared registration and console. Run spec-compliance review before independent code-quality review, then final integration review. Fix concrete findings and retain failed/interrupted evidence. Every touched Rust source stays under 1,000 lines where newly created; split deeper modules where needed.

Use private Cargo runner, targeted Node/Vitest suites, console typecheck/build and local fixture browser tests. Re-run broad checks only for new source, failures or unresolved concerns. Before each commit inspect staged scope and run `bash scripts/check-before-commit.sh`; no hook bypass/config weakening. Final source/binary/evidence hashes, exact check counts, skipped native/paid/site gates and remaining limitations go in a new delivery receipt. Run parent red-squigglies and shared-tree doctor before leaving. No push or live deployment.
