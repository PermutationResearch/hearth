//! Static helper invoked only by the libguestfs appliance controller.
//!
//! The marker prevents accidental direct invocation on the host. A guest can
//! forge it; it is not proof of isolation. The controller's dedicated appliance
//! and fixed chroot establish the boundary. There is deliberately no root-path
//! argument: production mutations always address `/` inside that appliance.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use hearth_host::filesystem::{
    MAX_REPLY_BYTES, MAX_REQUEST_BYTES, Operation, Request, Response, VERSION, worker,
};

const SENTINEL: &str = "/.hearth-fs-appliance-worker";
const SENTINEL_MAGIC: &[u8] = b"hearth-fs-appliance-v1\n";

fn main() {
    let (bytes, success) = encode_response(run());
    let written = std::io::stdout().lock().write_all(&bytes).is_ok();
    if !success || !written {
        std::process::exit(1);
    }
}

fn encode_response(response: Response) -> (Vec<u8>, bool) {
    let mut success = response.result.is_some();
    let mut bytes = match serde_json::to_vec(&response) {
        Ok(bytes) if bytes.len() < MAX_REPLY_BYTES => bytes,
        _ => {
            success = false;
            // A fixed failure envelope cannot contain secrets or exceed the limit.
            serde_json::to_vec(&failure(String::new())).expect("fixed response serializes")
        }
    };
    bytes.push(b'\n');
    (bytes, success)
}

fn failure(token: String) -> Response {
    Response {
        version: VERSION,
        token,
        result: None,
    }
}

fn run() -> Response {
    let mut arguments = std::env::args_os().skip(1);
    let Some(filename) = arguments.next() else {
        return failure(String::new());
    };
    if arguments.next().is_some() || !appliance_marker(Path::new(SENTINEL)) {
        return failure(String::new());
    }
    let Ok(request) = read_request(&PathBuf::from(filename)) else {
        return failure(String::new());
    };
    let token = request.token.clone();
    if !matches!(
        request.operation,
        Operation::Personalize(_)
            | Operation::PersonalizeAccounts { .. }
            | Operation::Accounts { .. }
    ) {
        return failure(token);
    }
    let result = worker::apply(Path::new("/"), &request.operation, &|path, uid, gid| {
        std::os::unix::fs::lchown(path, Some(uid), Some(gid))?;
        Ok(())
    })
    .ok();
    Response {
        version: VERSION,
        token,
        result,
    }
}

fn appliance_marker(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.uid() != 0
        || metadata.permissions().mode() & 0o7777 != 0o600
        || metadata.len() != SENTINEL_MAGIC.len() as u64
    {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut bytes = Vec::with_capacity(SENTINEL_MAGIC.len());
    file.take(SENTINEL_MAGIC.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .is_ok()
        && bytes == SENTINEL_MAGIC
}

/// Errors deliberately carry no request bytes, key material, or filename.
fn read_request(path: &Path) -> Result<Request, ()> {
    if !path.is_absolute() {
        return Err(());
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| ())?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_REQUEST_BYTES as u64
    {
        return Err(());
    }
    let file = File::open(path).map_err(|_| ())?;
    let mut bytes = Vec::new();
    file.take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(());
    }
    let request: Request = serde_json::from_slice(&bytes).map_err(|_| ())?;
    request.validate().map_err(|_| ())?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(bytes: &[u8]) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "hearth-fs-request-{}-{}.json",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            file.write_all(bytes).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    const VALID: &[u8] = br#"{"version":1,"token":"0123456789abcdef0123456789abcdef","device":"/dev/owned-fixture","operation":{"action":"grow"}}"#;

    #[test]
    fn bounded_strict_request_accepts_the_versioned_protocol() {
        let fixture = Fixture::new(VALID);
        let request = read_request(&fixture.0).unwrap();
        assert_eq!(request.version, VERSION);
        assert_eq!(request.token, "0123456789abcdef0123456789abcdef");
        assert!(matches!(request.operation, Operation::Grow {}));
    }

    #[test]
    fn request_rejects_oversized_or_nonregular_input() {
        let fixture = Fixture::new(&vec![b' '; MAX_REQUEST_BYTES + 1]);
        assert!(read_request(&fixture.0).is_err());
        let link = fixture.0.with_extension("link");
        std::os::unix::fs::symlink(&fixture.0, &link).unwrap();
        assert!(read_request(&link).is_err());
        fs::remove_file(link).unwrap();
    }

    #[test]
    fn request_rejects_wrong_version_token_action_and_unknown_fields() {
        let valid = std::str::from_utf8(VALID).unwrap();
        for input in [
            valid.replace("\"version\":1", "\"version\":2"),
            valid.replace("0123456789abcdef0123456789abcdef", "invalid-token"),
            valid.replace("\"action\":\"grow\"", "\"action\":\"guest_command\""),
            valid.replace(
                "\"action\":\"grow\"",
                "\"action\":\"grow\",\"unexpected\":true",
            ),
            format!("{} trailing", valid),
        ] {
            let fixture = Fixture::new(input.as_bytes());
            assert!(read_request(&fixture.0).is_err());
        }
    }

    #[test]
    fn oversized_reply_emits_bounded_failure_and_failure_status() {
        let (bytes, success) = encode_response(Response {
            version: VERSION,
            token: "x".repeat(MAX_REPLY_BYTES),
            result: Some(hearth_host::filesystem::Reply::Done),
        });
        assert!(!success);
        assert!(bytes.len() <= MAX_REPLY_BYTES);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"version":VERSION,"token":"","result":null})
        );
    }

    #[test]
    fn failure_envelope_does_not_include_rejected_request_data() {
        let response = failure(String::new());
        let bytes = serde_json::to_vec(&response).unwrap();
        assert!(bytes.len() < MAX_REPLY_BYTES);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"version":VERSION,"token":"","result":null})
        );
    }
}
