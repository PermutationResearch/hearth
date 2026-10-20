use hearth_acp_client::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

type Peer = BufReader<DuplexStream>;
async fn receive(peer: &mut Peer) -> Value {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(1), peer.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}
async fn send(peer: &mut Peer, value: Value) {
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    peer.get_mut().write_all(&bytes).await.unwrap();
}
fn setup(limits: Limits) -> (Client, Events, Connection, Peer) {
    let (client, peer) = tokio::io::duplex(131072);
    let (r, w) = tokio::io::split(client);
    let (client, events, connection) = Client::connect(r, w, limits);
    (client, events, connection, BufReader::new(peer))
}
async fn ready(client: &Client, peer: &mut Peer) -> SessionId {
    let init = client.initialize();
    let response = async {
        let request = receive(peer).await;
        assert_eq!(request["method"], "initialize");
        assert_eq!(request["params"]["clientCapabilities"], json!({}));
        send(peer,json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false},"authMethods":[]}})).await;
    };
    let (result, _) = tokio::join!(init, response);
    result.expect("initialize must negotiate ACP v1");
    let create = client.new_session("/qualification/workspace");
    let response = async {
        let request = receive(peer).await;
        assert_eq!(request["params"]["mcpServers"], json!([]));
        send(peer,json!({"jsonrpc":"2.0","id":request["id"],"result":{"sessionId":"qualification-session"}})).await;
    };
    let (result, _) = tokio::join!(create, response);
    result.unwrap()
}
fn permission(id: Value, session: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":session,"toolCall":{"toolCallId":"tool","title":"write","kind":"edit","status":"pending"},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"},{"optionId":"deny","name":"Deny once","kind":"reject_once"}]}})
}

#[tokio::test]
async fn duplex_permission_and_update_continue_while_prompt_is_pending() {
    let (client, mut events, connection, mut peer) = setup(Limits::default());
    let session = ready(&client, &mut peer).await;
    let agent = tokio::spawn(async move {
        let request = receive(&mut peer).await;
        assert_eq!(request["method"], "session/prompt");
        send(&mut peer,json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"qualification-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Awaiting permission"}}}})).await;
        // Numeric ID overlaps the opposite-direction request: correlation must remain directional.
        send(
            &mut peer,
            permission(request["id"].clone(), "qualification-session"),
        )
        .await;
        let answer = receive(&mut peer).await;
        assert_eq!(answer["id"], request["id"]);
        assert_eq!(
            answer["result"],
            json!({"outcome":{"outcome":"selected","optionId":"allow"}})
        );
        send(
            &mut peer,
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;
        let cancel = receive(&mut peer).await;
        (cancel, peer)
    });
    let prompt = client.prompt(&session, "write");
    let policy = async {
        assert!(matches!(events.recv().await, Some(Event::Update { .. })));
        let Some(Event::Permission { id, .. }) = events.recv().await else {
            panic!("permission callback missing")
        };
        client
            .answer_permission(id, PermissionOutcome::Selected("allow".into()))
            .await
            .unwrap();
    };
    let (result, _) = tokio::join!(prompt, policy);
    assert_eq!(result.unwrap().stop_reason, "end_turn");
    client.cancel(&session).await.unwrap();
    let (cancel, _peer) = agent.await.unwrap();
    assert_eq!(cancel["method"], "session/cancel");
    client.shutdown().await.unwrap();
    connection.join().await.unwrap();
}

#[tokio::test]
async fn unsolicited_wrong_session_fails_closed() {
    let (client, _events, connection, mut peer) = setup(Limits::default());
    ready(&client, &mut peer).await;
    send(&mut peer,json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk"}}})).await;
    assert!(matches!(connection.join().await, Err(Error::Protocol(_))));
}
#[tokio::test]
async fn unknown_response_fails_closed() {
    let (_client, _events, connection, mut peer) = setup(Limits::default());
    send(&mut peer, json!({"jsonrpc":"2.0","id":99,"result":{}})).await;
    assert!(matches!(connection.join().await, Err(Error::Protocol(_))));
}
#[tokio::test]
async fn oversized_unterminated_frame_is_bounded() {
    let limits = Limits {
        max_frame_bytes: 32,
        ..Limits::default()
    };
    let (_client, _events, connection, mut peer) = setup(limits);
    peer.get_mut().write_all(&[b'x'; 33]).await.unwrap();
    assert!(matches!(
        connection.join().await,
        Err(Error::Limit("frame bytes"))
    ));
}
#[tokio::test]
async fn malformed_envelope_is_rejected() {
    let (_client, _events, connection, mut peer) = setup(Limits::default());
    send(
        &mut peer,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","result":{}}),
    )
    .await;
    assert!(matches!(connection.join().await, Err(Error::Protocol(_))));
}
#[tokio::test]
async fn stalled_request_times_out_and_join_completes() {
    let limits = Limits {
        request_timeout: Duration::from_millis(20),
        ..Limits::default()
    };
    let (client, _events, connection, _peer) = setup(limits);
    assert_eq!(client.initialize().await.unwrap_err(), Error::Timeout);
    assert_eq!(connection.join().await.unwrap_err(), Error::Timeout);
}
#[tokio::test]
async fn shutdown_joins_even_with_stalled_peer() {
    let (client, _events, connection, _peer) = setup(Limits::default());
    client.shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), connection.join())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn captured_official_sdk_fixture_matches_wire() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/acp-v1-write.json")).unwrap();
    let (client, mut events, connection, mut peer) = setup(Limits::default());
    let agent = async {
        for entry in fixture["messages"].as_array().unwrap() {
            if entry["direction"] == "client_to_agent" {
                assert_eq!(receive(&mut peer).await, entry["message"]);
            } else {
                send(&mut peer, entry["message"].clone()).await;
            }
        }
        peer
    };
    let driver = async {
        client.initialize().await.unwrap();
        let session = client
            .new_session("/qualification/workspace")
            .await
            .unwrap();
        let prompt = client.prompt(&session, "write");
        let policy = async {
            assert!(matches!(events.recv().await, Some(Event::Update { .. })));
            let Some(Event::Permission { id, .. }) = events.recv().await else {
                panic!("missing permission")
            };
            client
                .answer_permission(id, PermissionOutcome::Selected("allow".into()))
                .await
                .unwrap();
        };
        let (result, _) = tokio::join!(prompt, policy);
        assert_eq!(result.unwrap().stop_reason, "end_turn");
    };
    let (_peer, _) = tokio::join!(agent, driver);
    client.shutdown().await.unwrap();
    connection.join().await.unwrap();
}

#[tokio::test]
async fn duplicate_reply_is_rejected_after_completed_request() {
    let (client, _events, connection, mut peer) = setup(Limits::default());
    ready(&client, &mut peer).await;
    send(
        &mut peer,
        json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"qualification-session"}}),
    )
    .await;
    assert!(matches!(connection.join().await, Err(Error::Protocol(_))));
}

#[tokio::test]
async fn full_event_queue_closes_instead_of_blocking_callbacks() {
    let (client, _events, connection, mut peer) = setup(Limits {
        queued_events: 1,
        ..Limits::default()
    });
    let session = ready(&client, &mut peer).await;
    let prompt = tokio::spawn({
        let client = client.clone();
        async move { client.prompt(&session, "write").await }
    });
    receive(&mut peer).await;
    let update = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"qualification-session","update":{"sessionUpdate":"agent_message_chunk"}}});
    send(&mut peer, update.clone()).await;
    send(&mut peer, update).await;
    assert_eq!(
        prompt.await.unwrap().unwrap_err(),
        Error::Limit("event queue")
    );
    assert_eq!(
        connection.join().await.unwrap_err(),
        Error::Limit("event queue")
    );
}

#[tokio::test]
async fn cancel_denies_pending_permission_and_rejects_late_policy() {
    let (client, mut events, connection, mut peer) = setup(Limits::default());
    let session = ready(&client, &mut peer).await;
    let prompt = tokio::spawn({
        let client = client.clone();
        let session = session.clone();
        async move { client.prompt(&session, "write").await }
    });
    let request = receive(&mut peer).await;
    send(
        &mut peer,
        permission(json!("agent-1"), "qualification-session"),
    )
    .await;
    let Some(Event::Permission { id, .. }) = events.recv().await else {
        panic!("missing permission")
    };
    client.cancel(&session).await.unwrap();
    assert_eq!(receive(&mut peer).await["method"], "session/cancel");
    assert_eq!(
        receive(&mut peer).await["result"],
        json!({"outcome":{"outcome":"cancelled"}})
    );
    assert!(matches!(
        client
            .answer_permission(id, PermissionOutcome::Selected("allow".into()))
            .await,
        Err(Error::Protocol(_))
    ));
    send(
        &mut peer,
        json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"cancelled"}}),
    )
    .await;
    assert_eq!(prompt.await.unwrap().unwrap().stop_reason, "cancelled");
    client.shutdown().await.unwrap();
    connection.join().await.unwrap();
}

#[tokio::test]
async fn expired_permission_terminates_prompt_and_joins() {
    let (client, mut events, connection, mut peer) = setup(Limits {
        permission_timeout: Duration::from_millis(20),
        ..Limits::default()
    });
    let session = ready(&client, &mut peer).await;
    let prompt = tokio::spawn({
        let client = client.clone();
        async move { client.prompt(&session, "write").await }
    });
    receive(&mut peer).await;
    send(&mut peer, permission(json!(0), "qualification-session")).await;
    assert!(matches!(
        events.recv().await,
        Some(Event::Permission { .. })
    ));
    assert_eq!(prompt.await.unwrap().unwrap_err(), Error::Timeout);
    assert_eq!(connection.join().await.unwrap_err(), Error::Timeout);
}

#[tokio::test]
async fn wrong_session_during_live_prompt_fails_closed() {
    let (client, _events, connection, mut peer) = setup(Limits::default());
    let session = ready(&client, &mut peer).await;
    let prompt = tokio::spawn({
        let client = client.clone();
        async move { client.prompt(&session, "write").await }
    });
    receive(&mut peer).await;
    send(&mut peer, permission(json!(0), "other-thread")).await;
    assert!(matches!(prompt.await.unwrap(), Err(Error::Protocol(_))));
    assert!(matches!(connection.join().await, Err(Error::Protocol(_))));
}
