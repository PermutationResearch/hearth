//! Reaching a machine through its host's vsock relay (`guest_route =
//! "host"`): every consumer of a tunnel ticket (WebSocket tunnel, terminal,
//! agent, durable checks) dials the ticket's address, which then leads through
//! the host instead of to the guest's network address.
use crate::common;

use std::net::SocketAddr;

use common::{FakeRpc, World};
use hearth_control::config::GuestRoute;
use hearth_control::hostrpc::connect_command;
use hearth_control::service::{Control, NewMachine};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn dev() -> NewMachine {
    NewMachine {
        name: "dev".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

/// Stands in for the guest's sshd behind the relay: echoes in upper case.
async fn guest_echo() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0
                        || s.write_all(buf[..n].to_ascii_uppercase().as_slice())
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });
    addr
}

#[tokio::test]
async fn with_the_host_route_a_ticket_leads_through_the_hosts_relay() {
    let w = World::new().await;
    let control =
        Control::new(w.db.pool.clone(), FakeRpc::new()).with_guest_route(GuestRoute::Host);
    let m = control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    control.rpc().relay_to(guest_echo().await);
    let ticket = control.open_tunnel(&w.alice, "acme", "dev").await.unwrap();
    assert!(
        ticket.guest_addr.ip().is_loopback(),
        "{}",
        ticket.guest_addr
    );
    // Two connections through one ticket (ssh may reconnect).
    for word in ["ssh-2.0", "again"] {
        let mut s = tokio::net::TcpStream::connect(ticket.guest_addr)
            .await
            .unwrap();
        s.write_all(word.as_bytes()).await.unwrap();
        let mut back = vec![0u8; word.len()];
        s.read_exact(&mut back).await.unwrap();
        assert_eq!(back, word.to_ascii_uppercase().as_bytes());
    }
    let connects: Vec<_> = control
        .rpc()
        .calls()
        .into_iter()
        .filter(|c| c["op"] == "connect")
        .collect();
    assert_eq!(connects.len(), 2);
    assert_eq!(connects[0]["machine"], m.host_machine_name.as_str());
    assert_eq!(connects[0]["port"], 22);
    let addr = ticket.guest_addr;
    ticket.close().await;
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "the forwarder ends with its ticket"
    );
}

#[tokio::test]
async fn the_direct_route_is_unchanged_and_asks_for_ssh_only() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let ticket = w
        .control
        .open_tunnel(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert!(!ticket.guest_addr.ip().is_loopback());
    assert_eq!(ticket.guest_addr.port(), 22);
    assert!(!w.control.rpc().ops().contains(&"connect".to_string()));
    ticket.close().await;
    assert_eq!(
        connect_command("m-0123456789ab", 22),
        ["connect", "m-0123456789ab", "22"]
    );
}
