//! MCP schemas for immutable reviews, local exports and configured publication.
use super::mcp::{chunk, string, tool, uuid};
use serde_json::{Value, json};

pub fn tools() -> Vec<Value> {
    let mut tools = vec![
        tool(
            "heartbox_review",
            "Capture 1–64 exact selected files against the admitted seed. Returns operation id == review id promptly; poll heartbox_status, then review_status. No paths expand directories or globs.",
            json!({"session_id":uuid(),"id":uuid(),"paths":{"type":"array","items":string(),"minItems":1,"maxItems":64,"uniqueItems":true}}),
            &["session_id", "id", "paths"],
        ),
        tool(
            "heartbox_review_status",
            "Inspect immutable selected-file metadata and bounded text previews. Historical reads remain available after guest deletion.",
            json!({"session_id":uuid(),"review_id":uuid()}),
            &["session_id", "review_id"],
        ),
        tool(
            "heartbox_review_content",
            "Read one canonical review package JSON chunk. Follow next_offset and verify sha256. Does not apply files or publish.",
            chunk(json!({"session_id":uuid(),"review_id":uuid()})),
            &["session_id", "review_id"],
        ),
        tool(
            "heartbox_review_file",
            "Read exact bytes of one selected before/after image. A missing side is absent, not an empty file. Follow chunk offsets and SHA256.",
            chunk(
                json!({"session_id":uuid(),"review_id":uuid(),"path":string(),"side":{"type":"string","enum":["before","after"]}}),
            ),
            &["session_id", "review_id", "path", "side"],
        ),
        tool(
            "heartbox_export",
            "Download a review package, or a selected path (side defaults to after), and verify SHA256 before writing a local output on this MCP computer. Local fields never reach HTTP. Stable id; default refuses existing files. replace explicitly saves a durable before-image for undo_export. No repository import occurs.",
            json!({"session_id":uuid(),"review_id":uuid(),"id":uuid(),"output":string(),"path":string(),"side":{"type":"string","enum":["before","after"],"default":"after"},"replace":{"type":"boolean","default":false}}),
            &["session_id", "review_id", "id", "output"],
        ),
        tool(
            "heartbox_undo_export",
            "Restore a local export's durable before-image, or remove its newly created file. Refuses changed postimages so later edits survive. Uses only the local receipt, without server access.",
            json!({"id":uuid()}),
            &["id"],
        ),
        tool(
            "heartbox_import",
            "Verify and publish an immutable review to an operator-configured canonical project. No caller repository path or verification script. Returns accepted publication promptly; poll publication_status.",
            json!({"session_id":uuid(),"review_id":uuid(),"id":uuid(),"project":string()}),
            &["session_id", "review_id", "id", "project"],
        ),
        tool(
            "heartbox_undo",
            "Propose a reverse commit for a previously published change, merge on the latest target and rerun configured verification. Preserves unrelated later commits; overlaps can conflict. Returns accepted publication promptly.",
            json!({"session_id":uuid(),"publication_id":uuid(),"id":uuid()}),
            &["session_id", "publication_id", "id"],
        ),
        tool(
            "heartbox_publication_status",
            "Read retained publication state, verification evidence and receipt. uncertain is not success and must not be replayed with a new id.",
            json!({"session_id":uuid(),"publication_id":uuid()}),
            &["session_id", "publication_id"],
        ),
        tool(
            "heartbox_publication_cancel",
            "Persist cancellation for the exact publication; poll status for observed completion. A cancellation request cannot unpublish a commit already published.",
            json!({"session_id":uuid(),"publication_id":uuid()}),
            &["session_id", "publication_id"],
        ),
        tool(
            "heartbox_publication_reconcile",
            "Observe a recorded uncertain publication. Never reruns verification or publication; moved targets can remain uncertain. Poll publication_status.",
            json!({"session_id":uuid(),"publication_id":uuid()}),
            &["session_id", "publication_id"],
        ),
    ];
    tools[4]["inputSchema"]["oneOf"] = json!([
        {"required":["path"]},
        {"not":{"anyOf":[{"required":["path"]},{"required":["side"]}]}}
    ]);
    tools
}
