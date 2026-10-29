//! Spill locators remain scoped to their original session and call identities.
use std::sync::Arc;

use hearth_agent_transport::spill::{
    recall_tool_result, spill_tool_result, MemorySpillStore, RecallError, SpillStore,
};

#[tokio::test]
async fn distinct_session_and_call_ids_do_not_alias() {
    let store = Arc::new(MemorySpillStore::default());
    let first = spill_tool_result(store.clone(), "a/b", 1, "call/1", "same content", 1)
        .await
        .unwrap();
    let second = spill_tool_result(store.clone(), "a_b", 1, "call/1", "same content", 1)
        .await
        .unwrap();
    let third = spill_tool_result(store.clone(), "a/b", 1, "call_1", "different content", 1)
        .await
        .unwrap();
    assert_ne!(
        first.locator, second.locator,
        "session identities must not alias"
    );
    assert_ne!(
        first.locator, third.locator,
        "call identities must not alias"
    );
    assert_eq!(
        recall_tool_result(store.clone(), "a/b", &first.locator, &first.content_digest)
            .await
            .unwrap(),
        "same content"
    );
    assert_eq!(
        recall_tool_result(store.clone(), "a/b", &third.locator, &third.content_digest)
            .await
            .unwrap(),
        "different content"
    );
    assert_eq!(
        recall_tool_result(store, "a_b", &first.locator, &first.content_digest).await,
        Err(RecallError::OutOfScope)
    );
}

#[tokio::test]
async fn legacy_locator_requires_the_stores_original_session_owner() {
    let store = Arc::new(MemorySpillStore::default());
    let legacy = "hsm-spill://a_b/1/call";
    store
        .put(legacy, "a/b", "call", "same content")
        .await
        .unwrap();
    let digest = spill_tool_result(store.clone(), "a/b", 2, "call", "same content", 1)
        .await
        .unwrap()
        .content_digest;
    assert_eq!(
        recall_tool_result(store.clone(), "a/b", legacy, &digest)
            .await
            .unwrap(),
        "same content"
    );
    assert_eq!(
        recall_tool_result(store, "a_b", legacy, &digest).await,
        Err(RecallError::OutOfScope)
    );
}

struct OwnerlessStore;

#[async_trait::async_trait]
impl SpillStore for OwnerlessStore {
    async fn put(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl hearth_agent_transport::spill::RecallStore for OwnerlessStore {
    async fn get(&self, _: &str) -> Result<Option<String>, String> {
        Ok(Some("same content".into()))
    }
}

#[tokio::test]
async fn ownerless_stores_refuse_ambiguous_legacy_recall() {
    let result = recall_tool_result(
        Arc::new(OwnerlessStore),
        "a_b",
        "hsm-spill://a_b/1/call",
        "unused",
    )
    .await;
    assert_eq!(result, Err(RecallError::LegacyOwnershipUnverified));
}

#[tokio::test]
async fn legacy_session_named_v2_remains_recognizable() {
    let store = Arc::new(MemorySpillStore::default());
    let locator = "hsm-spill://v2/1/call";
    store
        .put(locator, "v2", "call", "same content")
        .await
        .unwrap();
    let digest = spill_tool_result(store.clone(), "v2", 2, "call", "same content", 1)
        .await
        .unwrap()
        .content_digest;
    assert_eq!(
        recall_tool_result(store, "v2", locator, &digest)
            .await
            .unwrap(),
        "same content"
    );
}
