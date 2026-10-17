use std::sync::Arc;

use hearth_agent_context::{
    CompactionEconomics, CompactionGate, CompactionPlan, CostAwareCompactionPolicy, DeferredConfig,
    GateDecision, GateMarker, GateProposal, SummaryProvider,
};
use hearth_agent_core::{AgentEventKind, EventSink, Prompt, TurnCancellation, TurnExecutor};
use hearth_agent_transport::{DeferredCompactionLane, RecoveryCapability};

use super::{executor, ok, ScriptedProvider};

struct AdmitAll;

impl CompactionGate for AdmitAll {
    fn admit(&self, _markers: &[GateMarker], _proposal: &GateProposal) -> GateDecision {
        GateDecision {
            admitted: true,
            refusal_reason: None,
            receipt: serde_json::json!({"gate": "admit-all"}),
        }
    }
}

struct FixedSummary;

impl SummaryProvider for FixedSummary {
    fn summarize(&self, _plan: &CompactionPlan) -> String {
        "cost-aware summary".to_owned()
    }

    fn inventory(&self, _plan: &CompactionPlan) -> Vec<GateMarker> {
        Vec::new()
    }

    fn rollback_pointer(&self, _plan: &CompactionPlan) -> String {
        "cost-aware-leaf".to_owned()
    }
}

#[tokio::test]
async fn turn_commit_emits_reason_coded_economic_deferral_without_compacting() {
    let provider = ScriptedProvider::new((1..=5).map(|i| ok(&format!("answer {i}"))).collect());
    let mut turn_executor = executor(provider, RecoveryCapability::ReconcileOnly)
        .context_config(hearth_agent_context::ContextConfig {
            compact_at_percent: 0,
            ..hearth_agent_context::ContextConfig::default()
        })
        .deferred_compaction(
            DeferredCompactionLane::new(
                DeferredConfig::default(),
                Arc::new(AdmitAll),
                Arc::new(FixedSummary),
            )
            .cost_aware(
                CostAwareCompactionPolicy {
                    min_projected_net_savings_usd: 1.0,
                    min_projected_token_savings: 1,
                    min_token_savings_ratio: 0.0,
                },
                CompactionEconomics {
                    projected_future_model_calls: 1,
                    uncached_input_usd_per_million: 1.0,
                    cached_input_usd_per_million: 0.1,
                    projected_cache_hit_ratio: 1.0,
                    compaction_cost_usd: 0.0,
                },
            ),
        );
    let (events, mut stream) = EventSink::channel("cost-aware-session".to_owned());

    for i in 1..=5 {
        turn_executor
            .execute(
                Prompt::from(format!("question {i}")),
                &events,
                TurnCancellation::new(),
            )
            .await
            .unwrap();
    }

    assert!(turn_executor.context().items().iter().all(|item| !matches!(
        item,
        hearth_agent_context::TranscriptItem::Compaction { .. }
    )));

    drop(events);
    let mut deferrals = Vec::new();
    while let Some(event) = stream.recv().await {
        if matches!(event.kind, AgentEventKind::ContextCompaction) {
            let payload: serde_json::Value = serde_json::from_str(event.payload.get()).unwrap();
            if payload["outcome"] == "economically_deferred" {
                deferrals.push(payload);
            }
        }
    }
    assert!(!deferrals.is_empty());
    assert!(deferrals.iter().all(|payload| {
        payload["phase"] == "turn_commit"
            && payload["economics"]["reason"] == "net_savings_below_floor"
            && payload["economics"]["proceed"] == false
    }));
}
