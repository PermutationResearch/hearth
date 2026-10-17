//! Semantic marker inventory and compaction-quality scorer (Task 10).
//!
//! Moved here from the monolith's `src/lcm/semantic_quality.rs` (re-exported
//! there unchanged) so the compaction manager, its gate binding, and the
//! compaction bench share one scorer. Pure: serde + regex, no I/O.
//!
//! Fails compaction when essential operational evidence disappears: the source
//! window's markers are inventoried, the compacted summary is checked for each,
//! and the verdict is `pass`/`degraded`/`fail`. A window with no expected
//! markers yields explicit `not_applicable` — never an automatic perfect score.

use serde::{Deserialize, Serialize};

/// The marker kinds compaction must preserve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    TaskObjective,
    FileReference,
    HashlineAnchor,
    Decision,
    Constraint,
    ToolResult,
    GovernanceReceipt,
    /// An approval, rejection, or refusal, or the identity of one. A summary
    /// that drops "this send was rejected" lets the next turn redo it.
    Approval,
    HandoffFact,
    Interruption,
    TruncationReceipt,
}

pub const CRITICAL_MARKERS: [MarkerKind; 7] = [
    MarkerKind::TaskObjective,
    MarkerKind::Decision,
    MarkerKind::Constraint,
    MarkerKind::GovernanceReceipt,
    MarkerKind::Approval,
    MarkerKind::TruncationReceipt,
    MarkerKind::HashlineAnchor,
];

/// One inventoried marker: kind plus the exact evidence text that must survive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub kind: MarkerKind,
    pub evidence: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Degraded,
    Fail,
    /// The source window had no expected markers — explicitly not scoreable.
    NotApplicable,
}

/// Per-marker loss entry in the report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerLoss {
    pub kind: MarkerKind,
    pub evidence: String,
    pub critical: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    pub verdict: Verdict,
    pub expected: usize,
    pub preserved: usize,
    pub losses: Vec<MarkerLoss>,
}

/// Score a compacted summary against the inventoried source markers.
///
/// - Any lost **critical** marker (objective, decision, constraint, governance
///   receipt, approval, truncation receipt) → `Fail`.
/// - Lost non-critical markers → `Degraded`.
/// - Everything preserved → `Pass`.
/// - Empty inventory → `NotApplicable` (never a free `Pass`).
pub fn score_compaction(markers: &[Marker], summary: &str) -> QualityReport {
    if markers.is_empty() {
        return QualityReport {
            verdict: Verdict::NotApplicable,
            expected: 0,
            preserved: 0,
            losses: Vec::new(),
        };
    }
    let mut losses = Vec::new();
    let mut preserved = 0usize;
    for marker in markers {
        if !marker.evidence.trim().is_empty() && summary.contains(marker.evidence.trim()) {
            preserved += 1;
        } else {
            losses.push(MarkerLoss {
                kind: marker.kind,
                evidence: marker.evidence.clone(),
                critical: CRITICAL_MARKERS.contains(&marker.kind),
            });
        }
    }
    let verdict = if losses.iter().any(|l| l.critical) {
        Verdict::Fail
    } else if losses.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Degraded
    };
    QualityReport {
        verdict,
        expected: markers.len(),
        preserved,
        losses,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(kind: MarkerKind, evidence: &str) -> Marker {
        Marker {
            kind,
            evidence: evidence.to_string(),
        }
    }

    #[test]
    fn empty_inventory_is_not_applicable_never_pass() {
        let report = score_compaction(&[], "any summary");
        assert_eq!(report.verdict, Verdict::NotApplicable);
        assert_eq!(report.expected, 0);
    }

    #[test]
    fn all_markers_preserved_passes() {
        let markers = [
            marker(MarkerKind::TaskObjective, "fix auth bug"),
            marker(MarkerKind::FileReference, "src/auth.rs:42"),
            marker(MarkerKind::ToolResult, "tests: 12 passed"),
        ];
        let summary = "Objective: fix auth bug. Touched src/auth.rs:42. tests: 12 passed.";
        let report = score_compaction(&markers, summary);
        assert_eq!(report.verdict, Verdict::Pass);
        assert_eq!(report.preserved, 3);
    }

    #[test]
    fn losing_a_critical_marker_fails() {
        let markers = [
            marker(MarkerKind::Decision, "chose postgres over sqlite"),
            marker(MarkerKind::FileReference, "src/db.rs"),
        ];
        let summary = "We modified src/db.rs."; // decision lost
        let report = score_compaction(&markers, summary);
        assert_eq!(report.verdict, Verdict::Fail);
        assert!(report.losses.iter().any(|l| l.critical));
    }

    #[test]
    fn losing_only_noncritical_markers_degrades() {
        let markers = [
            marker(MarkerKind::TaskObjective, "ship the report"),
            marker(MarkerKind::FileReference, "docs/report.md"),
        ];
        let summary = "Objective: ship the report."; // file ref lost
        let report = score_compaction(&markers, summary);
        assert_eq!(report.verdict, Verdict::Degraded);
        assert_eq!(report.losses.len(), 1);
        assert!(!report.losses[0].critical);
    }

    #[test]
    fn truncation_and_governance_receipts_are_critical() {
        for kind in [
            MarkerKind::TruncationReceipt,
            MarkerKind::GovernanceReceipt,
            MarkerKind::Approval,
        ] {
            let markers = [marker(kind, "receipt-xyz")];
            let report = score_compaction(&markers, "no receipts here");
            assert_eq!(report.verdict, Verdict::Fail, "{kind:?} loss must fail");
        }
    }

    #[test]
    fn blank_evidence_counts_as_lost_not_trivially_preserved() {
        let markers = [marker(MarkerKind::Constraint, "  ")];
        let report = score_compaction(&markers, "anything");
        assert_eq!(report.verdict, Verdict::Fail);
    }
}

// ── Task 11: compaction admission gate ──────────────────────────────────────

/// A compaction proposal presented to the gate.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionProposal {
    pub summary: String,
    /// IDs of the source events/turns the summary claims to cover.
    pub source_ids: Vec<String>,
    /// Number of most-recent full turns the caller keeps verbatim.
    pub preserved_recent_turns: usize,
    /// Rollback pointer: the pre-compaction active leaf id.
    pub pre_compaction_leaf: String,
}

/// Admission decision plus the evidence that justified it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactionAdmission {
    pub admitted: bool,
    pub report: QualityReport,
    pub source_ids: Vec<String>,
    pub preserved_recent_turns: usize,
    pub rollback_leaf: String,
    pub refusal_reason: Option<String>,
}

/// Minimum recent full turns a compaction must leave untouched.
pub const MIN_PRESERVED_RECENT_TURNS: usize = 2;

/// Gate a compaction: admit only when semantic quality is `Pass`/`Degraded`,
/// recent turns are preserved, the summary declares its sources, and a
/// rollback pointer exists. Anything else — including an unscoreable window —
/// is refused (fail closed).
pub fn admit_compaction(markers: &[Marker], proposal: &CompactionProposal) -> CompactionAdmission {
    let report = score_compaction(markers, &proposal.summary);
    let refusal_reason = if proposal.pre_compaction_leaf.trim().is_empty() {
        Some("missing rollback pointer to the pre-compaction leaf".to_string())
    } else if proposal.source_ids.is_empty() {
        Some("summary declares no source ids".to_string())
    } else if proposal.preserved_recent_turns < MIN_PRESERVED_RECENT_TURNS {
        Some(format!(
            "must preserve at least {MIN_PRESERVED_RECENT_TURNS} recent full turns"
        ))
    } else {
        match report.verdict {
            Verdict::Pass | Verdict::Degraded => None,
            Verdict::Fail => Some("critical markers lost".to_string()),
            Verdict::NotApplicable => {
                Some("no expected markers; compaction is not scoreable — refused".to_string())
            }
        }
    };
    CompactionAdmission {
        admitted: refusal_reason.is_none(),
        report,
        source_ids: proposal.source_ids.clone(),
        preserved_recent_turns: proposal.preserved_recent_turns,
        rollback_leaf: proposal.pre_compaction_leaf.clone(),
        refusal_reason,
    }
}

// ── Marker inventory ─────────────────────────────────────────────────────────

/// Longest evidence string retained per marker. The same bound is applied by
/// evidence-preserving summarizers, so `summary.contains(evidence)` compares
/// identically bounded strings.
pub const MAX_EVIDENCE_CHARS: usize = 120;

fn bounded_evidence(text: &str) -> String {
    text.trim().chars().take(MAX_EVIDENCE_CHARS).collect()
}

/// An approval identity anywhere on a line, including JSON tool output
/// (`"approval_key":"approval:v1:…"`). The match itself is the evidence, so it
/// is a literal slice of the source that a summary can preserve verbatim.
fn approval_token_pattern() -> &'static regex::Regex {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| {
        regex::Regex::new(r#"(?i)approval_(?:id|key)["']?\s*[:=]\s*["']?[A-Za-z0-9._:-]+"#)
            .expect("static approval-token pattern")
    })
}

fn file_reference_pattern() -> &'static regex::Regex {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| {
        regex::Regex::new(r"(?:[A-Za-z0-9_.-]+/)+[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}(?::\d+)?")
            .expect("static file-reference pattern")
    })
}

fn hashline_anchor_pattern() -> &'static regex::Regex {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| {
        regex::Regex::new(r"^\d+:[0-9a-f]{4,64}(?:\s|$)").expect("static hashline-anchor pattern")
    })
}

/// Render harness-injected session metadata (a session date, a session id
/// and agent name) as a line the marker inventory can see.
///
/// Plain prose such as `Session metadata: this conversation took place on
/// 2023/05/20.` is invisible to [`inventory_markers`]; a window made only of
/// such chat is `NotApplicable` and the gate refuses to compact it (measured
/// at 90–100% refusals on LongMemEval, `COMPACTION_WINDOW_BENCHMARK.md`).
/// Tagging the same fact as a `Handoff:` line makes every window scoreable.
/// The `session metadata:` substring is kept on purpose: the eval belief
/// scorer (`eval/runner.rs`) down-weights beliefs that carry it.
pub fn session_metadata_line(detail: &str) -> String {
    format!("Handoff: session metadata: {}", detail.trim())
}

/// Deterministically inventory the markers a compaction must preserve from a
/// window of `(role, content)` turns. Extraction is intentionally literal —
/// tagged lines (`Decision:`, `Constraint:`, …), path-shaped tokens, tool-role
/// first lines, governance-receipt lines, and prior compaction pointers — so
/// the scorer can verify preservation by exact evidence containment.
pub fn inventory_markers<'a>(turns: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<Marker> {
    inventory_markers_with_rules(turns, &[])
}

/// A learned, deterministic inventory rule (the `compaction_guideline`
/// self-improvement surface, bead hsm-lcm-frontier-compaction-08o5.5): any
/// line containing `pattern` (case-insensitive substring — no regex, no
/// execution) is inventoried as a marker of `kind`. Rules only ADD markers;
/// they can never remove or reclassify what the built-in inventory finds, so
/// an adopted rule can only make the admission gate stricter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuidelineRule {
    pub kind: MarkerKind,
    pub pattern: String,
}

/// [`inventory_markers`] plus company-adopted [`GuidelineRule`]s.
pub fn inventory_markers_with_rules<'a>(
    turns: impl IntoIterator<Item = (&'a str, &'a str)>,
    rules: &[GuidelineRule],
) -> Vec<Marker> {
    fn push_marker(
        seen: &mut std::collections::HashSet<(MarkerKind, String)>,
        markers: &mut Vec<Marker>,
        kind: MarkerKind,
        evidence: String,
    ) {
        if !evidence.is_empty() && seen.insert((kind, evidence.clone())) {
            markers.push(Marker { kind, evidence });
        }
    }

    let lowered_rules: Vec<(MarkerKind, String)> = rules
        .iter()
        .filter(|rule| rule.pattern.len() >= 3)
        .map(|rule| (rule.kind, rule.pattern.to_lowercase()))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut markers = Vec::new();
    // Rule hits are collected separately and merged only if the built-in
    // inventory found something (see the invariant note at the merge site).
    let mut rule_candidates: Vec<(MarkerKind, String)> = Vec::new();
    for (role, content) in turns {
        if role == "tool" {
            if let Some(first) = content.lines().find(|l| !l.trim().is_empty()) {
                push_marker(
                    &mut seen,
                    &mut markers,
                    MarkerKind::ToolResult,
                    bounded_evidence(first),
                );
            }
        }
        if content.trim_start().starts_with("[LCM COMPACTION:") {
            if let Some(first) = content.lines().next() {
                push_marker(
                    &mut seen,
                    &mut markers,
                    MarkerKind::TruncationReceipt,
                    bounded_evidence(first),
                );
            }
        }
        for line in content.lines() {
            let trimmed = line.trim();
            let lower = trimmed.to_lowercase();
            if hashline_anchor_pattern().is_match(trimmed) {
                push_marker(
                    &mut seen,
                    &mut markers,
                    MarkerKind::HashlineAnchor,
                    bounded_evidence(trimmed),
                );
            }
            let tagged = [
                ("objective:", MarkerKind::TaskObjective),
                ("decision:", MarkerKind::Decision),
                ("constraint:", MarkerKind::Constraint),
                ("handoff:", MarkerKind::HandoffFact),
                ("interruption:", MarkerKind::Interruption),
                ("governance receipt", MarkerKind::GovernanceReceipt),
                ("approval:", MarkerKind::Approval),
                ("approved:", MarkerKind::Approval),
                ("rejected:", MarkerKind::Approval),
                ("refusal:", MarkerKind::Approval),
            ];
            for (prefix, kind) in tagged {
                if lower.starts_with(prefix) {
                    push_marker(&mut seen, &mut markers, kind, bounded_evidence(trimmed));
                }
            }
            for found in approval_token_pattern().find_iter(trimmed) {
                push_marker(
                    &mut seen,
                    &mut markers,
                    MarkerKind::Approval,
                    bounded_evidence(found.as_str()),
                );
            }
            for (kind, pattern) in &lowered_rules {
                if lower.contains(pattern.as_str()) {
                    rule_candidates.push((*kind, bounded_evidence(trimmed)));
                }
            }
        }
        for found in file_reference_pattern().find_iter(content) {
            push_marker(
                &mut seen,
                &mut markers,
                MarkerKind::FileReference,
                bounded_evidence(found.as_str()),
            );
        }
    }
    // Rules may only STRENGTHEN an already-scoreable window. A window with no
    // built-in markers scores `NotApplicable` and `admit_compaction` refuses
    // it (fail closed); letting a rule add the first marker would make that
    // window scoreable and could flip the refusal into an admission — the
    // exact inversion of the "rules only make the gate stricter" invariant.
    // Adding markers to an already-scoreable window can only preserve or
    // worsen its verdict, never improve it.
    if !markers.is_empty() {
        for (kind, evidence) in rule_candidates {
            if !evidence.is_empty() && seen.insert((kind, evidence.clone())) {
                markers.push(Marker { kind, evidence });
            }
        }
    }
    markers
}

#[cfg(test)]
mod session_metadata_tests {
    use super::*;

    #[test]
    fn session_metadata_line_is_inventoried_as_a_handoff_fact() {
        let line = session_metadata_line("this conversation took place on 2023/05/20 (Sat) 02:21.");
        let markers = inventory_markers([("user", line.as_str()), ("assistant", "sure, noted")]);
        assert!(
            markers
                .iter()
                .any(|m| m.kind == MarkerKind::HandoffFact && m.evidence.contains("2023/05/20")),
            "tagged metadata must inventory as a handoff fact: {markers:?}"
        );
        assert!(
            line.to_lowercase().contains("session metadata:"),
            "eval/runner.rs keys its belief penalty on this substring: {line}"
        );
    }

    #[test]
    fn plain_prose_metadata_is_not_inventoried() {
        let markers = inventory_markers([
            (
                "user",
                "Session metadata: this conversation took place on 2023/05/20.",
            ),
            ("assistant", "sure, noted"),
        ]);
        assert!(
            markers.is_empty(),
            "prose metadata is invisible to the inventory: {markers:?}"
        );
    }
}

#[cfg(test)]
mod inventory_tests {
    use super::*;

    fn inv(turns: &[(&str, &str)]) -> Vec<Marker> {
        inventory_markers(turns.iter().map(|(r, c)| (*r, *c)))
    }

    #[test]
    fn extracts_tagged_lines_file_refs_and_tool_results() {
        let markers = inv(&[
            (
                "user",
                "Objective: ship the broker\nsee src/company_os/validation_broker.rs:88",
            ),
            (
                "assistant",
                "Decision: chose claim generations\nConstraint: one transaction per operation",
            ),
            ("tool", "tests: 32 passed\nlong detail body"),
        ]);
        let has = |kind: MarkerKind, needle: &str| {
            markers
                .iter()
                .any(|m| m.kind == kind && m.evidence.contains(needle))
        };
        assert!(has(MarkerKind::TaskObjective, "ship the broker"));
        assert!(has(MarkerKind::FileReference, "validation_broker.rs:88"));
        assert!(has(MarkerKind::Decision, "claim generations"));
        assert!(has(MarkerKind::Constraint, "one transaction"));
        assert!(has(MarkerKind::ToolResult, "32 passed"));
    }

    #[test]
    fn hashline_anchors_are_critical_compaction_markers() {
        let markers = inv(&[("user", "Use this anchor:\n3:65d583 fn main() {}")]);
        let marker = markers
            .iter()
            .find(|marker| marker.kind == MarkerKind::HashlineAnchor)
            .expect("hashline anchor must be inventoried");
        assert_eq!(marker.evidence, "3:65d583 fn main() {}");

        let report = score_compaction(&markers, "Keep the edit target.");
        assert_eq!(report.verdict, Verdict::Fail);
        assert!(report
            .losses
            .iter()
            .any(|loss| loss.kind == MarkerKind::HashlineAnchor && loss.critical));
    }

    #[test]
    fn plain_chatter_yields_no_markers() {
        let markers = inv(&[("user", "hello"), ("assistant", "hi, happy to help")]);
        assert!(markers.is_empty(), "unexpected markers: {markers:?}");
    }

    #[test]
    fn receipts_and_prior_compaction_pointers_are_inventoried() {
        let markers = inv(&[
            (
                "compaction_pointer",
                "[LCM COMPACTION: 3 turn(s) archived (node IDs: [\"a\"]).\nSummary: x]",
            ),
            (
                "assistant",
                "Governance receipt: rcpt-42 recorded for promote",
            ),
            (
                "user",
                "Handoff: codex owns 0B2 test failures\nInterruption: session cut at turn 9",
            ),
        ]);
        let has = |kind: MarkerKind, needle: &str| {
            markers
                .iter()
                .any(|m| m.kind == kind && m.evidence.contains(needle))
        };
        assert!(has(MarkerKind::TruncationReceipt, "LCM COMPACTION"));
        assert!(has(MarkerKind::GovernanceReceipt, "rcpt-42"));
        assert!(has(MarkerKind::HandoffFact, "codex owns"));
        assert!(has(MarkerKind::Interruption, "session cut"));
    }

    #[test]
    fn approvals_rejections_and_approval_ids_are_inventoried() {
        let markers = inv(&[
            (
                "assistant",
                "Approval: owner approved the March invoice send\nRejected: discount over 10%",
            ),
            (
                "tool",
                r#"{"status":"pending","approval_key":"approval:v1:9f3c","tool":"send_email"}"#,
            ),
            ("user", "Refusal: no wire transfers this week"),
        ]);
        let approvals: Vec<&str> = markers
            .iter()
            .filter(|m| m.kind == MarkerKind::Approval)
            .map(|m| m.evidence.as_str())
            .collect();
        for needle in [
            "March invoice",
            "discount over 10%",
            "approval:v1:9f3c",
            "no wire transfers",
        ] {
            assert!(
                approvals.iter().any(|e| e.contains(needle)),
                "{needle} must inventory as an approval: {approvals:?}"
            );
        }
    }

    #[test]
    fn mentioning_approvals_in_prose_is_not_a_marker() {
        let markers = inv(&[(
            "assistant",
            "I will ask for approval before sending anything.",
        )]);
        assert!(
            markers.iter().all(|m| m.kind != MarkerKind::Approval),
            "prose about approvals is not an approval: {markers:?}"
        );
    }

    #[test]
    fn evidence_is_deduplicated_and_bounded() {
        let long = format!("Decision: {}", "d".repeat(500));
        let markers = inv(&[("user", long.as_str()), ("assistant", long.as_str())]);
        assert_eq!(markers.len(), 1, "duplicates must collapse: {markers:?}");
        assert!(markers[0].evidence.chars().count() <= 120);
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    fn proposal(summary: &str) -> CompactionProposal {
        CompactionProposal {
            summary: summary.to_string(),
            source_ids: vec!["e1".into(), "e2".into()],
            preserved_recent_turns: 2,
            pre_compaction_leaf: "leaf-9".into(),
        }
    }

    fn markers() -> Vec<Marker> {
        vec![
            Marker {
                kind: MarkerKind::Decision,
                evidence: "chose claims".into(),
            },
            Marker {
                kind: MarkerKind::FileReference,
                evidence: "src/a.rs".into(),
            },
        ]
    }

    #[test]
    fn passing_summary_is_admitted_with_rollback_and_sources() {
        let admission = admit_compaction(&markers(), &proposal("chose claims in src/a.rs"));
        assert!(admission.admitted);
        assert_eq!(admission.rollback_leaf, "leaf-9");
        assert_eq!(admission.source_ids.len(), 2);
    }

    #[test]
    fn degraded_summary_is_admitted_with_loss_report() {
        let admission = admit_compaction(&markers(), &proposal("chose claims"));
        assert!(admission.admitted);
        assert_eq!(admission.report.verdict, Verdict::Degraded);
        assert_eq!(admission.report.losses.len(), 1);
    }

    #[test]
    fn critical_loss_missing_sources_low_preservation_and_no_rollback_all_refuse() {
        // Critical loss.
        let refused = admit_compaction(&markers(), &proposal("src/a.rs only"));
        assert!(!refused.admitted);

        // No source ids.
        let mut no_sources = proposal("chose claims in src/a.rs");
        no_sources.source_ids.clear();
        assert!(!admit_compaction(&markers(), &no_sources).admitted);

        // Too few preserved turns.
        let mut thin = proposal("chose claims in src/a.rs");
        thin.preserved_recent_turns = 1;
        assert!(!admit_compaction(&markers(), &thin).admitted);

        // Missing rollback pointer.
        let mut no_rollback = proposal("chose claims in src/a.rs");
        no_rollback.pre_compaction_leaf = " ".into();
        assert!(!admit_compaction(&markers(), &no_rollback).admitted);
    }

    #[test]
    fn unscoreable_window_is_refused_not_admitted() {
        let admission = admit_compaction(&[], &proposal("anything"));
        assert!(!admission.admitted, "NotApplicable must fail closed");
        assert_eq!(admission.report.verdict, Verdict::NotApplicable);
    }
}
