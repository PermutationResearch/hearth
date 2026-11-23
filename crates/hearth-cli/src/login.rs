//! `hearth login`: OAuth for native apps (RFC 8252) with PKCE (RFC 7636).
//!
//! A one-shot listener on 127.0.0.1 and a random port receives the browser's
//! redirect. The one-time code it carries is only redeemable with the PKCE
//! verifier held by this process, and the state must match, so another local
//! program that sees the redirect gains nothing.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::Result;
use crate::session::{Session, client};

const WAIT: Duration = Duration::from_secs(300);

pub async fn login(server: &str, no_browser: bool) -> Result<Session> {
    let server = server.trim_end_matches('/').to_string();
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback listener: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let verifier = random_token(48)?;
    let state = random_token(24)?;
    let challenge = base64url(&Sha256::digest(verifier.as_bytes()));

    let mut url =
        url::Url::parse(&format!("{server}/auth/login")).map_err(|e| format!("--server: {e}"))?;
    url.query_pairs_mut()
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    errln!("Open this link to sign in:\n\n  {url}\n");
    if !no_browser {
        open_browser(url.as_str());
    }

    let (code, returned_state) = tokio::task::spawn_blocking(move || wait_for_redirect(&listener))
        .await
        .map_err(|e| e.to_string())??;
    if returned_state != state {
        return Err("the sign-in reply does not belong to this login (state mismatch)".into());
    }

    let response = client()?
        .post(format!("{server}/auth/token"))
        .json(&json!({"code": code, "code_verifier": verifier}))
        .send()
        .await
        .map_err(|e| format!("{server}: {e}"))?;
    let status = response.status();
    let body: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "sign-in refused ({status}): {}",
            body["error"].as_str().unwrap_or("")
        ));
    }
    Ok(Session {
        server,
        token: body["token"]
            .as_str()
            .ok_or("no token in reply")?
            .to_string(),
        expires_at_unix: body["expires_at_unix"].as_i64().unwrap_or(0),
        email: body["email"].as_str().map(str::to_string),
    })
}

/// Serve requests on the loopback listener until `/callback` arrives.
fn wait_for_redirect(listener: &TcpListener) -> Result<(String, String)> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + WAIT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(result) = handle(stream)? {
                    return result;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("timed out waiting for the browser to come back".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("loopback listener: {e}")),
        }
    }
}

/// `Ok(None)`: not the callback (e.g. a favicon request); keep waiting.
#[allow(clippy::type_complexity)]
fn handle(mut stream: TcpStream) -> Result<Option<Result<(String, String)>>> {
    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    while len < buf.len() {
        let n = stream.read(&mut buf[len..]).unwrap_or(0);
        if n == 0 {
            break;
        }
        len += n;
        if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let request = String::from_utf8_lossy(&buf[..len]);
    let target = request
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("");
    let Ok(url) = url::Url::parse(&format!("http://127.0.0.1{target}")) else {
        respond(&mut stream, 400, "Bad request.");
        return Ok(None);
    };
    if url.path() != "/callback" {
        respond(&mut stream, 404, "Not found.");
        return Ok(None);
    }
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if let Some(error) = param("error") {
        respond(&mut stream, 400, "Sign-in failed. You can close this tab.");
        return Ok(Some(Err(format!("sign-in failed: {error}"))));
    }
    match (param("code"), param("state")) {
        (Some(code), Some(state)) => {
            respond(
                &mut stream,
                200,
                "Signed in to Hearth. You can close this tab.",
            );
            Ok(Some(Ok((code, state))))
        }
        _ => {
            respond(&mut stream, 400, "Missing code or state.");
            Ok(None)
        }
    }
}

fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
        message.len()
    );
}

pub(crate) fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn random_token(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| format!("randomness: {e}"))?;
    Ok(base64url(&buf))
}

/// Same encoding as the control plane's `secret::base64url`.
fn base64url(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n =
            chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc_7636_appendix_b() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            base64url(&Sha256::digest(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
