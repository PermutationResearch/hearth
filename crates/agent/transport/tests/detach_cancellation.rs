use std::time::Duration;

use hearth_agent_tools::ToolExecution;
use hearth_agent_transport::{DetachedWork, DetachedWorkHost, MemoryDetachHost};

#[tokio::test]
async fn cancelling_a_session_wakes_a_foreground_result_waiter() {
    let host = MemoryDetachHost::new();
    let handle = tokio::spawn(std::future::pending::<ToolExecution>());
    host.accept(DetachedWork {
        session_id: "session".into(),
        turn: 1,
        call_id: "call".into(),
        tool_name: "tool".into(),
        reason: "background".into(),
        handle,
    });
    host.request_undetach("session", "call").unwrap();
    let waiting = host.pending_landed("session");
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("running work cannot have landed"),
        _ = tokio::task::yield_now() => {}
    }

    assert_eq!(host.cancel_session("session"), 1);
    let results = tokio::time::timeout(Duration::from_millis(100), waiting)
        .await
        .expect("cancelling the session must wake its foreground waiter")
        .unwrap();
    assert!(results.is_empty());
}
