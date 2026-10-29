//! Serving the web console: the copy embedded at build time, or a directory
//! named by `console_dir`. Paths without a file extension fall back to
//! `index.html` (client-side routes). Responses default to a same-origin
//! Content-Security-Policy. Embedded wallet origins require explicit opt-in;
//! neither policy allows other sites to frame the console.

use std::path::{Component, Path, PathBuf};

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use include_dir::{Dir, include_dir};

static EMBEDDED: Dir<'static> = include_dir!("$HEARTH_CONSOLE_DIST");

pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                       font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; \
                       frame-ancestors 'none'; form-action 'self'";

/// Only embedded email wallets and the four configured EVM RPC origins.
pub const PRIVY_CSP: &str = "default-src 'self'; script-src 'self' https://challenges.cloudflare.com; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; \
    connect-src 'self' https://auth.privy.io https://mainnet.base.org https://sepolia.base.org \
    https://rpc.tempo.xyz https://rpc.moderato.tempo.xyz; object-src 'none'; base-uri 'none'; \
    frame-ancestors 'none'; form-action 'self'; child-src https://auth.privy.io; \
    frame-src https://auth.privy.io https://challenges.cloudflare.com; worker-src 'self'; manifest-src 'self'";

#[derive(Clone, Copy, Debug, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WalletProvider {
    Privy,
}

pub enum Console {
    Embedded,
    Dir(PathBuf),
    Privy(Box<Console>),
}

impl Console {
    pub fn with_wallet_provider(self, provider: Option<WalletProvider>) -> Self {
        match provider {
            Some(WalletProvider::Privy) => Self::Privy(Box::new(self)),
            None => self,
        }
    }

    pub async fn serve(&self, path: &str) -> Response {
        let mut console = self;
        let mut privy = false;
        while let Self::Privy(inner) = console {
            privy = true;
            console = inner;
        }
        let Some(relative) = clean(path) else {
            let mut response = not_found();
            if privy {
                response.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(PRIVY_CSP),
                );
            }
            return response;
        };
        let mut found = console.read(&relative).await;
        if found.is_none() && !relative.rsplit('/').next().unwrap_or("").contains('.') {
            found = console
                .read("index.html")
                .await
                .map(|(_, bytes)| ("index.html".to_string(), bytes));
        }
        let mut response = match found {
            Some((name, bytes)) => respond(&name, bytes),
            None => not_found(),
        };
        if privy {
            response.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(PRIVY_CSP),
            );
        }
        response
    }

    async fn read(&self, relative: &str) -> Option<(String, Vec<u8>)> {
        let relative = if relative.is_empty() {
            "index.html"
        } else {
            relative
        };
        match self {
            Console::Privy(_) => unreachable!("serve unwraps console providers"),
            Console::Embedded => EMBEDDED
                .get_file(relative)
                .map(|f| (relative.to_string(), f.contents().to_vec())),
            Console::Dir(root) => {
                let root = tokio::fs::canonicalize(root).await.ok()?;
                let full = tokio::fs::canonicalize(root.join(relative)).await.ok()?;
                // Also catches symlinks that point out of the directory.
                if !full.starts_with(&root) || !tokio::fs::metadata(&full).await.ok()?.is_file() {
                    return None;
                }
                tokio::fs::read(&full)
                    .await
                    .ok()
                    .map(|bytes| (relative.to_string(), bytes))
            }
        }
    }
}

/// The request path as a relative file path, or `None` if it tries to leave
/// the console's directory or is otherwise not a plain path.
fn clean(path: &str) -> Option<String> {
    if path.contains('\\') || path.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for component in Path::new(path.trim_start_matches('/')).components() {
        match component {
            Component::Normal(p) => parts.push(p.to_str()?.to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn respond(name: &str, bytes: Vec<u8>) -> Response {
    let content_type = match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    };
    // Vite fingerprints everything under assets/; index.html must always be
    // fetched fresh so a new build is picked up.
    let cache = if name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    security_headers(headers);
    response
}

fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "Not found").into_response();
    security_headers(response.headers_mut());
    response
}

fn security_headers(headers: &mut axum::http::HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The installable app's files: the manifest with its own type, and the
    /// service worker fetched fresh so an update reaches every browser.
    #[tokio::test]
    async fn the_app_manifest_and_service_worker_are_served_as_browsers_require() {
        let dir =
            std::env::temp_dir().join(format!("hearth-console-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("manifest.webmanifest"), "{}").unwrap();
        std::fs::write(dir.join("sw.js"), "// worker").unwrap();
        std::fs::write(dir.join("assets/app-abc.js"), "// app").unwrap();
        let console = Console::Dir(dir.clone());
        async fn header(console: &Console, path: &str, name: header::HeaderName) -> Option<String> {
            console
                .serve(path)
                .await
                .headers()
                .get(name)
                .map(|v| v.to_str().unwrap().to_string())
        }
        assert_eq!(
            header(&console, "manifest.webmanifest", header::CONTENT_TYPE)
                .await
                .as_deref(),
            Some("application/manifest+json")
        );
        assert_eq!(
            header(&console, "sw.js", header::CONTENT_TYPE)
                .await
                .as_deref(),
            Some("text/javascript; charset=utf-8")
        );
        assert_eq!(
            header(&console, "sw.js", header::CACHE_CONTROL)
                .await
                .as_deref(),
            Some("no-cache")
        );
        assert_eq!(
            header(&console, "assets/app-abc.js", header::CACHE_CONTROL)
                .await
                .as_deref(),
            Some("public, max-age=31536000, immutable")
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
