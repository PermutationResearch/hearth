//! Execution continues to be polled while supervision checks await admission.
use super::*;

impl NativeFixture {
    fn hold_with_database_transaction(&self) -> Held {
        let (entered, entry) = oneshot::channel();
        let (release, result) = oneshot::channel();
        let (joined, completion) = oneshot::channel();
        self.executions.lock().unwrap().push_back(Execution::Held {
            entered,
            release: result,
            joined,
            lock_row: true,
        });
        Held {
            entered: entry,
            release,
            joined: completion,
        }
    }
}

#[tokio::test]
async fn execution_completes_while_supervision_waits_for_its_admission_transaction() {
    with_fixture(async |f| {
        let session = f.ready().await;
        let held = f.host.hold_with_database_transaction();
        let request = operation(CommandKind::Exec);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        tokio::time::timeout(WAIT, held.entered)
            .await
            .unwrap()
            .unwrap();
        // Allow two supervisor ticks while the external fixture owns its admission transaction.
        tokio::time::sleep(Duration::from_millis(450)).await;
        held.release
            .send(output(b"execution kept polling".to_vec(), Vec::new(), 0))
            .unwrap();
        tokio::time::timeout(WAIT, held.joined)
            .await
            .unwrap()
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert_eq!(done.state, "completed");
        assert_eq!(
            STANDARD.decode(done.stdout_base64).unwrap(),
            b"execution kept polling"
        );
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}
