//! Root-only, bounded disposable test bridge. Never installed as a provider.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;
use tokio::net::{TcpStream, UnixListener};
use tokio::task::JoinSet;

pub async fn run(
    socket: &Path,
    target: std::net::SocketAddr,
) -> Result<(), Box<dyn std::error::Error>> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let root = status
        .lines()
        .find_map(|s| s.strip_prefix("Uid:"))
        .and_then(|s| s.split_whitespace().nth(1))
        == Some("0");
    if !root
        || socket != Path::new("/run/hearth-provider/gateway.sock")
        || !target.ip().is_ipv4()
        || target.port() == 0
    {
        return Err("fixed root fixture bridge required".into());
    }
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    let mut tasks = JoinSet::new();
    let deadline = tokio::time::sleep(Duration::from_secs(260));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            Some(result) = tasks.join_next(), if !tasks.is_empty() => { result??; },
            connection = listener.accept(), if tasks.len() < 8 => {
                let (mut local, _) = connection?;
                if local.peer_cred()?.uid() != 0 { continue; }
                tasks.spawn(async move {
                    tokio::time::timeout(Duration::from_secs(60), async {
                        let mut upstream = TcpStream::connect(target).await?;
                        tokio::io::copy_bidirectional(&mut local, &mut upstream).await?;
                        Ok::<_, std::io::Error>(())
                    }).await.map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "fixture bridge deadline"))?
                });
            }
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    drop(listener);
    std::fs::remove_file(socket)?;
    Ok(())
}
