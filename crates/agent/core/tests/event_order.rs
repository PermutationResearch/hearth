use std::sync::{Arc, Barrier};

use hearth_agent_core::{AgentEventKind, EventSink};

#[tokio::test]
async fn concurrent_emitters_deliver_events_in_sequence_order() {
    const WORKERS: usize = 8;
    const EVENTS: usize = 5000;
    let (sink, mut events) = EventSink::channel("concurrent".into());
    let barrier = Arc::new(Barrier::new(WORKERS));
    let threads: Vec<_> = (0..WORKERS)
        .map(|_| {
            let sink = sink.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..EVENTS {
                    sink.emit(AgentEventKind::AssistantDelta, ()).unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    drop(sink);
    for expected in 1..=(WORKERS * EVENTS) as u64 {
        let event = events.recv().await.expect("each event was delivered");
        assert_eq!(event.seq, expected);
    }
    assert!(events.recv().await.is_none());
}
