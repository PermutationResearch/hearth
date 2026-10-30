use hearth_agent_runtime::session_kernel::{
    BlockId, BlockKind, Transcript, TranscriptEvent, TranscriptEventKind,
};

#[test]
fn transcript_rejects_a_commit_before_the_last_committed_block() {
    let mut transcript = Transcript::new();
    let first = BlockId::new("first").unwrap();
    let second = BlockId::new("second").unwrap();
    transcript
        .open(first.clone(), BlockKind::Assistant, "one", true)
        .unwrap();
    transcript
        .open(second.clone(), BlockKind::Assistant, "two", true)
        .unwrap();
    for id in [&first, &second] {
        transcript
            .apply(&TranscriptEvent {
                kind: TranscriptEventKind::Finalize { id: id.clone() },
            })
            .unwrap();
    }
    transcript
        .apply(&TranscriptEvent {
            kind: TranscriptEventKind::Commit { id: second },
        })
        .unwrap();
    let before = transcript.clone();
    assert!(transcript
        .apply(&TranscriptEvent {
            kind: TranscriptEventKind::Commit { id: first }
        })
        .is_err());
    assert_eq!(
        transcript, before,
        "a rejected commit cannot change the transcript"
    );
    assert!(transcript.verify().is_valid());
}
