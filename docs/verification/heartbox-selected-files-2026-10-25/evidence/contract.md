# Phase 2 working contract

Base clean3d2606e; candidate /Users/cno/hearth-wt/heartbox-standalone. No live service/VM or shared checkout edits. Reuse private PG and serialized private Cargo target with 1GiB reserve. Apply Rust skill and source review. Preserve evidence and prove meaningful regressions.

## Selected review

POST /api/v1/heartboxes/{session}/reviews {id,paths:[exact files]} -> existing asynchronous Command, kind review, command.id==review.id. One active operation per session. Review is read-only (no generation advance). Sort paths, reject duplicates/non-normalized/directory/glob/.git/symlink/submodule paths. Max64 files, 1MiB per image, 2MiB serialized package; explicit bound failure, no partial export. Rename is explicit deletion+addition; select both paths.

Capture before bytes/mode from admitted session.seed_head and after bytes/mode from workspace, not current HEAD/index. Private Git metadata/index initialized from seed stages only selected paths, produces commit and incremental bundle (new head excluding seed). Preserve actual workspace HEAD/index/config/unselected files. Fixed helper uses python3 -I and sanitized Git; no hooks, filters or credentials. No directory expansion.

Package JSON format `hearth-heartbox-review-v1`:
{format,session_id,review_id,generation,base,head,files:[{path,before:null|{sha256,bytes,mode,content_base64},after:null|same}],bundle_base64}
Modes100644/100755 only. Changes with neither image refused; unchanged selected files may remain explicit but a wholly unchanged proposal cannot import. Types deny unknown fields. Server validates bytes/digests, IDs/base/generation, sorted exact selection, bounds and complete lowercase commit IDs; immutable canonical serde bytes persisted outside worker. Manifest digest covers identity/base/head/generation and metadata without file content; package digest covers all canonical bytes.

GET /{session}/reviews/{review} -> metadata {id,session_id,command_id,generation,base,head,manifest_sha256,sha256,total_bytes,files:[{path,status,kind,before:null|{sha256,bytes,mode},after:null|same,diff,truncated}]}.
Text/binary is based on valid UTF8 and no NUL. Text unified preview bounded16KiB, explicit truncation. GET /.../content?offset&limit -> canonical package JSON bytes (usual base64 chunk shape/sha). GET /.../file?path&side=before|after&offset&limit -> exact selected image chunks. Own historical reads survive worker deletion/revocation. No archive extraction on server/client.

## Canonical import and undo

Optional [[heartbox.projects]] with {name,machine,repository,target_ref,artifact_root,verification:{script,timeout_secs}}; [] default. Canonical machine is existing same-team non-disposable machine. Paths/branch/checks fixed by operator, not caller. Per-person canonical editor/owner access and current admitted Unix identity required at every effect; historical review read does not authorize publication.

POST /{session}/reviews/{review}/import {id,project} ->202 Publication record.
POST /{session}/publications/{original}/undo {id} ->202 reverse Publication (same target captured from original). Original must be successfully published. Undo makes a reverse proposal against original published commit (tree original parent; parent original commit), then merges onto latest target and verifies/publishes through same pipeline. No reset/rewrite. Changed overlapping content can conflict; unrelated later commits survive.
GET /{session}/publications/{id} ->record, including immutable binding, reverse_of, state, cancellation, captured evidence/receipt/error/timestamps.
POST /.../cancel ->persist cancellation and join owned execution.
POST /.../reconcile ->owned observation only for uncertain publication; no check/publish replay. Reuse Integrator.observe_recorded. Published proven ->published; definitely not published ->not_published terminal; ambiguous moved target remains uncertain/busy. Never deserialize a publishable VerifiedCandidate.

Publication state queued/preparing/verified/reconciling/uncertain/published/not_published/rejected/conflict/cancelled. Busy states queued/preparing/verified/reconciling/uncertain. Atomic queued claim once; durable deadline ->uncertain, never redispatch after restart. Exact stable-ID retries return original records; changed payload/owner refused. Store callbacks preserve ambiguous effects and receipts. Execution and authority monitoring remain concurrently polled. All runtime tasks owned and joined through shutdown.

Reuse Fleet Integrator receive_bundle/prepare/verify_outcome/publish/reconcile and filesystem flock. Generalize Proposal.task to Option<i64> (Some for Fleet, None standalone; serialized Some remains identical historical numeric value), no fake tasks/threads/Fleet rows. Shared Postgres advisory key machine:repo plus mutually visible Fleet/standalone busy rows. Do not hold SQL transaction across remote effects.

Standalone canonical PublicationHost executes fixed scripts/input as bound person/machine/operation over existing certificate/activity/SSH machinery, independent of Thread. Preserve disposable HeartboxExecution resource==attempt validation. Extract shared low-level person-machine execution rather than fabricating thread records. Production execution stays remote, no server-local shell fallback.

## CLI/MCP

review SESSION --path FILE [--path FILE] --id REVIEW; inspect via review SESSION --review REVIEW.
export SESSION REVIEW [--path FILE --side before|after] --output DEST --id EXPORT [--replace]: no path exports portable package; path exports exact selected bytes. Default create-new. Explicit replace stores local before-image first, max2MiB existing file; regular files only. Durable private export journal under XDG_STATE_HOME/hearth/heartbox-exports outside checkout. Stable IDs. undo-export EXPORT restores local before-image/removes new file only if output still matches exported postimage; preserves later edits. No unverified local repository import.
import SESSION REVIEW --project NAME --id PUBLICATION; undo SESSION PUBLICATION --id REVERSE; publication SESSION ID; cancel-publication SESSION ID; reconcile SESSION ID. Effects return IDs/poll retained completion like existing tools. No arbitrary --verify or host path at client.
MCP matching tools heartbox_review, heartbox_review_status, heartbox_review_content, heartbox_review_file, heartbox_export, heartbox_undo_export, heartbox_import, heartbox_undo, heartbox_publication_status, heartbox_publication_cancel, heartbox_publication_reconcile. Local output/replace/export IDs stay in stdio process, never HTTP. Remote effects return accepted records promptly. Existing tools unchanged.

## Ownership

Root: review package types/validation and capture; runtime/HTTP composition; canonical person transport; publication runtime; integration and docs/evidence.
Store worker: migration0062; separate review_store.rs/publication_store.rs/types module for Project/Publication; DB grants/guards/admission/retention, cross-Fleet busy checks; Proposal Option task + mechanical existing consumers. Coordinate exact interfaces before root implementation.
CLI worker: CLI/MCP frontdoors/export journal/client docs/tests only.
Validation worker: private test infrastructure/public integration/regression tests and evidence; production scripts tested as shipped. Existing tests reused; avoid redundant coverage. Serialize Cargo builds and preserve own build artifacts/logs. No native qualification claim.
