//! Connect the signed-in Hearth person to their own ChatGPT plan.
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::Result;
use crate::session::Session;

pub async fn connect(session: &Session, no_browser: bool) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "cannot start loopback sign-in listener")?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/auth/callback");
    let start = session
        .request(
            reqwest::Method::POST,
            "/api/v1/me/chatgpt-plan/start",
            Some(serde_json::json!({"redirect_uri": redirect})),
        )
        .await?;
    let url = start["authorize_url"]
        .as_str()
        .ok_or("missing ChatGPT authorization URL")?;
    let parsed = url::Url::parse(url).map_err(|_| "invalid ChatGPT authorization URL")?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("auth.openai.com")
        || parsed.path() != "/api/accounts/authorize"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err("invalid ChatGPT authorization URL".into());
    }
    let attempt = start["attempt"]
        .as_str()
        .ok_or("missing ChatGPT sign-in attempt")?;
    errln!("Open this link to connect your ChatGPT plan:\n\n  {url}\n");
    if !no_browser {
        crate::login::open_browser(url);
    }
    let callback = tokio::time::timeout(Duration::from_secs(300), receive(&listener, port))
        .await
        .map_err(|_| "ChatGPT sign-in timed out")??;
    session
        .request(
            reqwest::Method::POST,
            "/api/v1/me/chatgpt-plan/finish",
            Some(serde_json::json!({"attempt": attempt,"callback":callback})),
        )
        .await?;
    outln!("ChatGPT plan connected for your Hearth account.");
    Ok(())
}

async fn receive(listener: &TcpListener, port: u16) -> Result<String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| "loopback sign-in listener failed")?;
        let mut buf = vec![0u8; 16384];
        let mut len = 0;
        loop {
            let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf[len..]))
                .await
                .map_err(|_| "sign-in callback timed out")?
                .map_err(|_| "cannot read sign-in callback")?;
            if n == 0 {
                break;
            }
            len += n;
            if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") || len == buf.len() {
                break;
            }
        }
        let request = std::str::from_utf8(&buf[..len]).unwrap_or("");
        let mut parts = request.lines().next().unwrap_or("").split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        if method != "GET" || !target.starts_with("/auth/callback?") {
            let _ = stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let body = "<script>history.replaceState(null,'','/auth/complete')</script>Completing sign-in. You can close this window.";
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        return Ok(format!("http://127.0.0.1:{port}{target}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callback_preserves_the_full_query_for_server_validation() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let sender = async move {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            stream.write_all(b"GET /auth/callback?code=test&state=state&client_id=client HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await.unwrap();
            assert!(response.starts_with(b"HTTP/1.1 200"));
        };
        let (callback, ()) = tokio::join!(receive(&listener, port), sender);
        assert_eq!(
            callback.unwrap(),
            format!("http://127.0.0.1:{port}/auth/callback?code=test&state=state&client_id=client")
        );
    }
}
