//! Temporary CA and loopback TLS proxy for MCP integration tests.
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use uuid::Uuid;

pub struct TlsProxy {
    pub endpoint: String,
    pub wrong_hostname_endpoint: String,
    pub ca: reqwest::Certificate,
    child: tokio::process::Child,
    directory: TempTlsDir,
}

struct TempTlsDir(PathBuf);
impl TempTlsDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hearth-mcp-tls-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn openssl(&self, args: &[&str]) {
        let output = std::process::Command::new("openssl")
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "openssl failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
impl Drop for TempTlsDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl TlsProxy {
    pub async fn start(upstream_endpoint: &str) -> Self {
        let directory = TempTlsDir::new();
        directory.openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            "ca.key",
            "-out",
            "ca.crt",
            "-days",
            "1",
            "-subj",
            "/CN=Hearth Test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
        ]);
        directory.openssl(&[
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            "server.key",
            "-out",
            "server.csr",
            "-subj",
            "/CN=localhost",
        ]);
        std::fs::write(directory.0.join("extensions"), "subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\nbasicConstraints=critical,CA:FALSE\n").unwrap();
        directory.openssl(&[
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "server.crt",
            "-days",
            "1",
            "-extfile",
            "extensions",
        ]);
        let upstream = url::Url::parse(upstream_endpoint).unwrap().port().unwrap();
        let proxy =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/mcp_tls_proxy.py");
        let mut child = tokio::process::Command::new("python3")
            .arg(proxy)
            .arg(directory.0.join("server.crt"))
            .arg(directory.0.join("server.key"))
            .arg(upstream.to_string())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut output = tokio::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), output.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let port: u16 = line.trim().parse().unwrap();
        let ca =
            reqwest::Certificate::from_pem(&std::fs::read(directory.0.join("ca.crt")).unwrap())
                .unwrap();
        Self {
            endpoint: format!("https://localhost:{port}/mcp"),
            wrong_hostname_endpoint: format!("https://127.0.0.1:{port}/mcp"),
            ca,
            child,
            directory,
        }
    }
    pub async fn close(mut self) {
        self.child.kill().await.unwrap();
        self.child.wait().await.unwrap();
        drop(self.directory);
    }
}
