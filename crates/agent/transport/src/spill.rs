//! Bounded model previews backed by a governed, session-scoped result store.
//!
//! The transport crate does not own Postgres or object storage. It owns the
//! narrow contract: a tool result larger than the model budget is persisted
//! before the model sees a UTF-8-safe head/tail preview, and the preview
//! carries an opaque locator rather than silently destroying the full result.
//!
//! New locators use a versioned, byte-escaped namespace. Older locators used
//! lossy names: two sessions could share one. A store can preserve legacy
//! recall by implementing an atomic owner-checked read from trusted metadata.
//! Without that metadata legacy ownership cannot be established from a locator
//! or content digest; such entries need trusted migration before recall.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

/// Store used by the transport boundary. Company OS can implement this with
/// its governed blob/artifact index; tests use [`MemorySpillStore`].
#[async_trait::async_trait]
pub trait SpillStore: Send + Sync {
    async fn put(
        &self,
        locator: &str,
        session_id: &str,
        call_id: &str,
        content: &str,
    ) -> Result<(), String>;
}

/// Optional read interface for stores that support addressable recall. A
/// store may remain write-only when policy forbids model-visible retrieval.
#[async_trait::async_trait]
pub trait RecallStore: SpillStore {
    async fn get(&self, locator: &str) -> Result<Option<String>, String>;

    /// Atomically check a legacy locator's recorded owner and read its contents.
    /// Stores without owner metadata must leave legacy recall unsupported.
    async fn get_legacy_for_session(
        &self,
        _locator: &str,
        _session_id: &str,
    ) -> Result<LegacyRecall, String> {
        Ok(LegacyRecall::Unverified)
    }
}

/// The outcome of a store's atomic legacy ownership check.
#[derive(Debug)]
pub enum LegacyRecall {
    /// The locator exists and belongs to the requested session.
    Found(String),
    /// The locator does not exist.
    NotFound,
    /// The locator belongs to a different session.
    OutOfScope,
    /// The store cannot establish the original owner.
    Unverified,
}

/// Deterministic in-memory store for focused contract tests.
#[derive(Default)]
pub struct MemorySpillStore {
    values: Mutex<HashMap<String, MemorySpill>>,
}

struct MemorySpill {
    owner: String,
    content: String,
}

impl MemorySpillStore {
    #[must_use]
    pub fn get(&self, locator: &str) -> Option<String> {
        self.values
            .lock()
            .ok()?
            .get(locator)
            .map(|entry| entry.content.clone())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.values.lock().map(|values| values.len()).unwrap_or(0)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values
            .lock()
            .map(|values| values.is_empty())
            .unwrap_or(true)
    }
}

#[async_trait::async_trait]
impl SpillStore for MemorySpillStore {
    async fn put(
        &self,
        locator: &str,
        session_id: &str,
        _call_id: &str,
        content: &str,
    ) -> Result<(), String> {
        let mut values = self
            .values
            .lock()
            .map_err(|_| "spill memory store lock poisoned".to_owned())?;
        values.insert(
            locator.to_owned(),
            MemorySpill {
                owner: session_id.to_owned(),
                content: content.to_owned(),
            },
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl RecallStore for MemorySpillStore {
    async fn get(&self, locator: &str) -> Result<Option<String>, String> {
        Ok(MemorySpillStore::get(self, locator))
    }

    async fn get_legacy_for_session(
        &self,
        locator: &str,
        session_id: &str,
    ) -> Result<LegacyRecall, String> {
        let values = self
            .values
            .lock()
            .map_err(|_| "spill memory store lock poisoned".to_owned())?;
        Ok(match values.get(locator) {
            None => LegacyRecall::NotFound,
            Some(entry) if entry.owner != session_id => LegacyRecall::OutOfScope,
            Some(entry) => LegacyRecall::Found(entry.content.clone()),
        })
    }
}

/// Model-facing representation of a potentially oversized result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpilledToolResult {
    pub preview: String,
    pub locator: String,
    pub byte_size: usize,
    pub content_digest: String,
}

/// Controls how an already-persisted oversized tool result is projected into
/// provider continuations. The durable artifact and digest never change; this
/// policy only selects the model-visible representation while the turn is
/// still pending.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObservationProjectionPolicy {
    /// Preserve the existing behavior: every continuation receives the
    /// bounded locator-bearing preview.
    #[default]
    ImmediatePreview,
    /// Show the exact result for the first `calls` model continuations, then
    /// switch to the bounded locator-bearing preview.
    FullForModelCalls { calls: usize },
    /// Replace verbose output with a deterministically verified receipt made
    /// only of exact diagnostic lines. If no smaller verified receipt can be
    /// produced, fall back to the bounded locator-bearing preview.
    VerifiedEvidenceReceipt { max_quote_lines: usize },
}

/// A cheaper, separately swappable reduction seam. Reducers may propose only
/// exact quotations; the transport independently verifies every quote against
/// the persisted source before it can become model-visible evidence.
#[async_trait::async_trait]
pub trait EvidenceReducer: Send + Sync {
    async fn reduce(
        &self,
        source: &str,
        max_quote_lines: usize,
    ) -> Result<EvidenceReduction, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceReduction {
    pub reducer: String,
    pub exact_quotes: Vec<String>,
}

/// Zero-provider-cost reducer used by live Company OS. It is deliberately
/// deterministic; a smaller language-model adapter can replace it at this
/// seam without becoming evidence authority.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeterministicEvidenceReducer;

#[async_trait::async_trait]
impl EvidenceReducer for DeterministicEvidenceReducer {
    async fn reduce(
        &self,
        source: &str,
        max_quote_lines: usize,
    ) -> Result<EvidenceReduction, String> {
        Ok(EvidenceReduction {
            reducer: "deterministic_exact_line_v1".into(),
            exact_quotes: evidence_lines(source, max_quote_lines),
        })
    }
}

/// Machine-readable measurement for one observation projection policy.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ObservationProjectionMeasurement {
    pub policy: String,
    pub compact_bytes: usize,
    pub continuation_bytes: Vec<usize>,
    pub total_visible_bytes: usize,
    pub verified_receipt: bool,
    pub exact_quote_count: usize,
}

/// Fixed three-policy comparison used by eval runners and experiment CLIs.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ObservationProjectionComparison {
    pub schema: &'static str,
    pub source_bytes: usize,
    pub source_digest: String,
    pub preview_bytes: usize,
    pub continuation_calls: usize,
    pub policies: Vec<ObservationProjectionMeasurement>,
}

#[derive(serde::Serialize)]
struct EvidenceReceipt<'a> {
    schema: &'static str,
    source_digest: &'a str,
    tool_execution_status: &'static str,
    original_bytes: usize,
    exact_quotes: Vec<String>,
    reducer: &'a str,
    locator: &'a str,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingObservationProjection {
    full: String,
    compact: String,
    full_calls: usize,
    visible_calls: usize,
}

impl PendingObservationProjection {
    #[must_use]
    pub(crate) fn from_spilled(
        policy: ObservationProjectionPolicy,
        full: String,
        spilled: &SpilledToolResult,
        succeeded: bool,
    ) -> Self {
        let baseline = spilled.model_text();
        let compact = match policy {
            ObservationProjectionPolicy::VerifiedEvidenceReceipt { max_quote_lines } => {
                verified_evidence_receipt(&full, spilled, succeeded, max_quote_lines)
                    .filter(|receipt| receipt.len() < baseline.len())
                    .unwrap_or(baseline)
            }
            ObservationProjectionPolicy::ImmediatePreview
            | ObservationProjectionPolicy::FullForModelCalls { .. } => baseline,
        };
        let full_calls = match policy {
            ObservationProjectionPolicy::ImmediatePreview
            | ObservationProjectionPolicy::VerifiedEvidenceReceipt { .. } => 0,
            ObservationProjectionPolicy::FullForModelCalls { calls } => calls,
        };
        Self {
            full,
            compact,
            full_calls,
            visible_calls: 0,
        }
    }

    pub(crate) async fn from_spilled_with_reducer(
        policy: ObservationProjectionPolicy,
        full: String,
        spilled: &SpilledToolResult,
        succeeded: bool,
        reducer: Option<&dyn EvidenceReducer>,
    ) -> Self {
        let mut projection = Self::from_spilled(policy, full.clone(), spilled, succeeded);
        let ObservationProjectionPolicy::VerifiedEvidenceReceipt { max_quote_lines } = policy
        else {
            return projection;
        };
        let Some(reducer) = reducer else {
            return projection;
        };
        // Credentials never cross the reducer seam. Digest mismatch also
        // fails back before any secondary computation sees untrusted bytes.
        if spilled.locator.is_empty()
            || contains_suspected_credential(&full)
            || digest(&full) != spilled.content_digest
        {
            return projection;
        }
        let Ok(reduction) = reducer.reduce(&full, max_quote_lines).await else {
            return projection;
        };
        let Some(receipt) = verified_evidence_receipt_from_quotes(
            &full,
            spilled,
            succeeded,
            max_quote_lines,
            &reduction.reducer,
            reduction.exact_quotes,
        ) else {
            return projection;
        };
        if receipt.len() < spilled.model_text().len() {
            projection.compact = receipt;
        }
        projection
    }

    #[must_use]
    pub(crate) fn compact_text(&self) -> &str {
        &self.compact
    }

    #[must_use]
    pub(crate) fn next_text(&mut self) -> String {
        let text = if self.visible_calls < self.full_calls {
            self.full.clone()
        } else {
            self.compact.clone()
        };
        self.visible_calls = self.visible_calls.saturating_add(1);
        text
    }
}

fn verified_evidence_receipt(
    source: &str,
    spilled: &SpilledToolResult,
    succeeded: bool,
    max_quote_lines: usize,
) -> Option<String> {
    if spilled.locator.is_empty()
        || digest(source) != spilled.content_digest
        || contains_suspected_credential(source)
    {
        return None;
    }
    verified_evidence_receipt_from_quotes(
        source,
        spilled,
        succeeded,
        max_quote_lines,
        "deterministic_exact_line_v1",
        evidence_lines(source, max_quote_lines),
    )
}

fn evidence_lines(source: &str, max_quote_lines: usize) -> Vec<String> {
    let mut exact_quotes = Vec::new();
    for line in source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if !is_evidence_line(line) || exact_quotes.iter().any(|quote| quote == line) {
            continue;
        }
        exact_quotes.push(line.to_owned());
        if exact_quotes.len() >= max_quote_lines.clamp(1, 32) {
            break;
        }
    }
    exact_quotes
}

fn verified_evidence_receipt_from_quotes(
    source: &str,
    spilled: &SpilledToolResult,
    succeeded: bool,
    max_quote_lines: usize,
    reducer: &str,
    exact_quotes: Vec<String>,
) -> Option<String> {
    if reducer.trim().is_empty()
        || reducer.len() > 128
        || exact_quotes.len() > max_quote_lines.clamp(1, 32)
        || exact_quotes.iter().any(|quote| quote.trim().is_empty())
    {
        return None;
    }
    if exact_quotes.is_empty()
        || exact_quotes
            .iter()
            .any(|quote| !source.lines().any(|line| line.trim() == quote))
    {
        return None;
    }
    let receipt = EvidenceReceipt {
        schema: "hsm.evidence_receipt.v1",
        source_digest: &spilled.content_digest,
        tool_execution_status: if succeeded { "succeeded" } else { "failed" },
        original_bytes: spilled.byte_size,
        exact_quotes,
        reducer,
        locator: &spilled.locator,
    };
    serde_json::to_string(&receipt).ok()
}

fn contains_suspected_credential(source: &str) -> bool {
    let normalized = source.to_ascii_lowercase();
    [
        "authorization: bearer",
        "authorization=bearer",
        "api_key=",
        "api_key:",
        "apikey=",
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "password=",
        "-----begin private key-----",
        "github_pat_",
        "ghp_",
        "xoxb-",
        "xoxp-",
        "sk-",
    ]
    .iter()
    .any(|marker| normalized.contains(marker))
}

fn is_evidence_line(line: &str) -> bool {
    let normalized = line.to_ascii_lowercase();
    [
        "error",
        "failed",
        "failure",
        "warning",
        "test result",
        "panic",
        "assertion",
        "exit code",
        "passed",
    ]
    .iter()
    .any(|marker| normalized.contains(marker))
}

/// Compare the current immediate preview, a two-continuation grace window,
/// and a verified evidence receipt over the same already-produced output.
/// This is pure measurement: it does not persist data or activate a runtime
/// policy. Real executor behavior is covered separately through the public
/// [`crate::ProviderTurnExecutor`] seam.
#[must_use]
pub fn compare_observation_projection_policies(
    source: &str,
    preview_bytes: usize,
    succeeded: bool,
    continuation_calls: usize,
) -> ObservationProjectionComparison {
    let source_digest = digest(source);
    let spilled = if source.len() <= preview_bytes {
        SpilledToolResult {
            preview: source.to_owned(),
            locator: String::new(),
            byte_size: source.len(),
            content_digest: source_digest.clone(),
        }
    } else {
        SpilledToolResult {
            preview: bounded_preview(source, preview_bytes),
            locator: "hsm-spill://experiment/1/tool-result".to_owned(),
            byte_size: source.len(),
            content_digest: source_digest.clone(),
        }
    };
    let policies = [
        (
            "immediate_preview",
            ObservationProjectionPolicy::ImmediatePreview,
        ),
        (
            "full_for_two_model_calls",
            ObservationProjectionPolicy::FullForModelCalls { calls: 2 },
        ),
        (
            "verified_evidence_receipt",
            ObservationProjectionPolicy::VerifiedEvidenceReceipt { max_quote_lines: 8 },
        ),
    ]
    .into_iter()
    .map(|(name, policy)| {
        measure_projection(
            name,
            policy,
            source,
            &spilled,
            succeeded,
            continuation_calls,
        )
    })
    .collect();
    ObservationProjectionComparison {
        schema: "hsm.observation_projection_comparison.v1",
        source_bytes: source.len(),
        source_digest,
        preview_bytes,
        continuation_calls,
        policies,
    }
}

fn measure_projection(
    name: &str,
    policy: ObservationProjectionPolicy,
    source: &str,
    spilled: &SpilledToolResult,
    succeeded: bool,
    continuation_calls: usize,
) -> ObservationProjectionMeasurement {
    let mut projection =
        PendingObservationProjection::from_spilled(policy, source.to_owned(), spilled, succeeded);
    let compact_bytes = projection.compact_text().len();
    let receipt_json = serde_json::from_str::<serde_json::Value>(projection.compact_text()).ok();
    let verified_receipt = receipt_json
        .as_ref()
        .and_then(|value| value.get("schema"))
        .and_then(serde_json::Value::as_str)
        == Some("hsm.evidence_receipt.v1");
    let exact_quote_count = receipt_json
        .as_ref()
        .and_then(|value| value.get("exact_quotes"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let continuation_bytes: Vec<usize> = (0..continuation_calls)
        .map(|_| projection.next_text().len())
        .collect();
    ObservationProjectionMeasurement {
        policy: name.to_owned(),
        compact_bytes,
        total_visible_bytes: continuation_bytes.iter().sum(),
        continuation_bytes,
        verified_receipt,
        exact_quote_count,
    }
}

/// Tenant/run-bound authority needed by the Company OS adapter. The transport
/// passes the scope through without interpreting it, so a store cannot infer
/// tenant identity from a model or tool payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpillScope {
    pub company_id: String,
    pub run_id: String,
    pub task_id: Option<String>,
    pub trace_id: Option<String>,
}

impl SpilledToolResult {
    /// Text sent to the model after the complete result has been persisted.
    #[must_use]
    pub fn model_text(&self) -> String {
        if self.locator.is_empty() {
            return self.preview.clone();
        }
        format!(
            "{}\n\n[complete result available at {}; bytes={}; digest={}]",
            self.preview, self.locator, self.byte_size, self.content_digest
        )
    }
}

/// Persist the complete result, then return a bounded preview and opaque
/// session/call-bound locator. The full content is never placed in the
/// returned preview once it exceeds `preview_bytes`.
pub async fn spill_tool_result(
    store: Arc<dyn SpillStore>,
    session_id: &str,
    turn: u64,
    call_id: &str,
    content: &str,
    preview_bytes: usize,
) -> Result<SpilledToolResult, SpillError> {
    if session_id.trim().is_empty() || call_id.trim().is_empty() {
        return Err(SpillError::InvalidIdentity);
    }
    let bytes = content.as_bytes();
    if bytes.len() <= preview_bytes {
        return Ok(SpilledToolResult {
            preview: content.to_owned(),
            locator: String::new(),
            byte_size: bytes.len(),
            content_digest: digest(content),
        });
    }
    let locator = format!(
        "hsm-spill://v2/{}/{}/{}",
        encode_segment(session_id),
        turn,
        encode_segment(call_id)
    );
    store
        .put(&locator, session_id, call_id, content)
        .await
        .map_err(SpillError::Store)?;
    let preview = bounded_preview(content, preview_bytes);
    Ok(SpilledToolResult {
        preview,
        locator,
        byte_size: bytes.len(),
        content_digest: digest(content),
    })
}

fn bounded_preview(content: &str, preview_bytes: usize) -> String {
    let head_budget = preview_bytes.saturating_add(1) / 2;
    let tail_budget = preview_bytes / 2;
    let head = safe_prefix(content, head_budget);
    let tail = safe_suffix(content, tail_budget);
    let omitted = content
        .len()
        .saturating_sub(head.len().saturating_add(tail.len()));
    format!("{head}\n[... {omitted} bytes omitted ...]\n{tail}")
}

/// Retrieves one previously spilled result only when the opaque locator is in
/// the caller's session namespace and the complete content still matches the
/// checkpointed digest.
pub async fn recall_tool_result(
    store: Arc<dyn RecallStore>,
    session_id: &str,
    locator: &str,
    expected_digest: &str,
) -> Result<String, RecallError> {
    if session_id.trim().is_empty() || locator.trim().is_empty() {
        return Err(RecallError::InvalidIdentity);
    }
    let v2 = locator.strip_prefix("hsm-spill://v2/").and_then(|rest| {
        let mut parts = rest.split('/');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(session), Some(turn), Some(call), None)
                if turn.parse::<u64>().is_ok() && !call.is_empty() =>
            {
                Some(session)
            }
            _ => None,
        }
    });
    let content = if let Some(session) = v2 {
        if session != encode_segment(session_id) {
            return Err(RecallError::OutOfScope);
        }
        store
            .get(locator)
            .await
            .map_err(RecallError::Store)?
            .ok_or(RecallError::NotFound)?
    } else {
        let prefix = format!("hsm-spill://{}/", legacy_segment(session_id));
        if !locator.starts_with(&prefix) {
            return Err(RecallError::OutOfScope);
        }
        match store
            .get_legacy_for_session(locator, session_id)
            .await
            .map_err(RecallError::Store)?
        {
            LegacyRecall::Found(content) => content,
            LegacyRecall::NotFound => return Err(RecallError::NotFound),
            LegacyRecall::OutOfScope => return Err(RecallError::OutOfScope),
            LegacyRecall::Unverified => return Err(RecallError::LegacyOwnershipUnverified),
        }
    };
    let actual_digest = digest(&content);
    if actual_digest != expected_digest {
        return Err(RecallError::DigestMismatch {
            expected: expected_digest.to_owned(),
            actual: actual_digest,
        });
    }
    Ok(content)
}

#[derive(Clone, Debug, thiserror::Error, Eq, PartialEq)]
pub enum RecallError {
    #[error("recall session and locator identity must be non-empty")]
    InvalidIdentity,
    #[error("spill locator is outside the active session scope")]
    OutOfScope,
    #[error("spilled result was not found")]
    NotFound,
    #[error("legacy spill ownership cannot be verified; migrate it using trusted store metadata")]
    LegacyOwnershipUnverified,
    #[error("spilled result digest mismatch: expected {expected}, actual {actual}")]
    DigestMismatch { expected: String, actual: String },
    #[error("governed recall store refused the read: {0}")]
    Store(String),
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum SpillError {
    #[error("spill session and call identity must be non-empty")]
    InvalidIdentity,
    #[error("governed spill store refused the complete result: {0}")]
    Store(String),
}

fn safe_prefix(value: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut end = max_bytes.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn safe_suffix(value: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut start = value.len().saturating_sub(max_bytes);
    while start < value.len() && !value.is_char_boundary(start) {
        start += 1;
    }
    value[start..].to_owned()
}

fn encode_segment(value: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            encoded.push(char::from(byte));
        } else {
            write!(&mut encoded, "%{byte:02X}").expect("writing to a string cannot fail");
        }
    }
    encoded
}

fn legacy_segment(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => ch,
            _ => '_',
        })
        .collect()
}

fn digest(value: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(value.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ScriptedReducer {
        calls: AtomicUsize,
        quote: String,
    }

    #[async_trait::async_trait]
    impl EvidenceReducer for ScriptedReducer {
        async fn reduce(
            &self,
            _source: &str,
            _max_quote_lines: usize,
        ) -> Result<EvidenceReduction, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(EvidenceReduction {
                reducer: "cheap-model-v1".into(),
                exact_quotes: vec![self.quote.clone()],
            })
        }
    }

    #[tokio::test]
    async fn oversized_tool_results_get_preview_and_private_locator() {
        let store = Arc::new(MemorySpillStore::default());
        let result = spill_tool_result(
            store.clone(),
            "session-1",
            7,
            "call-1",
            "abcdefghijklmnopqrstuvwxyz",
            8,
        )
        .await
        .expect("spill result");
        assert!(result.preview.starts_with("abcd"));
        assert!(result.preview.ends_with("wxyz"));
        assert!(result.preview.contains("18 bytes omitted"));
        assert!(result.locator.starts_with("hsm-spill://v2/session-1/"));
        assert_eq!(result.byte_size, 26);
        assert_eq!(
            store.get(&result.locator).as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz")
        );
    }

    #[tokio::test]
    async fn head_tail_preview_never_splits_utf8() {
        let store = Arc::new(MemorySpillStore::default());
        let result = spill_tool_result(store, "session-utf8", 1, "call-utf8", "αβγδεζηθ", 7)
            .await
            .expect("spill unicode result");
        assert!(std::str::from_utf8(result.preview.as_bytes()).is_ok());
        assert!(result.preview.starts_with('α'));
        assert!(result.preview.ends_with('θ'));
    }

    #[tokio::test]
    async fn spilled_results_are_recalled_by_scoped_locator_and_verified_digest() {
        let store = Arc::new(MemorySpillStore::default());
        let spilled = spill_tool_result(
            store.clone(),
            "session-recall",
            2,
            "call-recall",
            "complete private output",
            4,
        )
        .await
        .unwrap();
        let recalled = recall_tool_result(
            store.clone(),
            "session-recall",
            &spilled.locator,
            &spilled.content_digest,
        )
        .await
        .expect("recall succeeds");
        assert_eq!(recalled, "complete private output");

        let error = recall_tool_result(
            store,
            "different-session",
            &spilled.locator,
            &spilled.content_digest,
        )
        .await
        .expect_err("cross-session recall is refused");
        assert!(matches!(error, RecallError::OutOfScope));
    }

    #[tokio::test]
    async fn reducer_quotes_are_verified_and_credentials_never_cross_the_seam() {
        let source = format!(
            "test result: 9 passed\n{}",
            "ordinary details that are intentionally long\n".repeat(40)
        );
        let spilled = SpilledToolResult {
            preview: "x".repeat(1000),
            locator: "hsm-spill://session/1/call".into(),
            byte_size: source.len(),
            content_digest: digest(&source),
        };
        let reducer = ScriptedReducer {
            calls: AtomicUsize::new(0),
            quote: "invented evidence".into(),
        };
        let projection = PendingObservationProjection::from_spilled_with_reducer(
            ObservationProjectionPolicy::VerifiedEvidenceReceipt { max_quote_lines: 4 },
            source,
            &spilled,
            true,
            Some(&reducer),
        )
        .await;
        assert_eq!(reducer.calls.load(Ordering::SeqCst), 1);
        assert!(!projection.compact_text().contains("invented evidence"));
        assert!(projection.compact_text().contains("test result: 9 passed"));

        let credential_source = "api_key=secret\ntest result: 9 passed";
        let credential_spill = SpilledToolResult {
            preview: "credential preview".into(),
            locator: "hsm-spill://session/1/credential".into(),
            byte_size: credential_source.len(),
            content_digest: digest(credential_source),
        };
        let projection = PendingObservationProjection::from_spilled_with_reducer(
            ObservationProjectionPolicy::VerifiedEvidenceReceipt { max_quote_lines: 4 },
            credential_source.into(),
            &credential_spill,
            true,
            Some(&reducer),
        )
        .await;
        assert_eq!(reducer.calls.load(Ordering::SeqCst), 1);
        assert_eq!(projection.compact_text(), credential_spill.model_text());
    }
}
