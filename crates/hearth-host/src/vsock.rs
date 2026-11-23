//! The channel between a host and its guests that needs no guest network:
//! Firecracker's virtio-vsock device. Each machine boots with one (guest CID
//! 3, the same in every VM), backed by a Unix socket in its state directory.
//! A host-side connection sends `CONNECT <port>\n` and, if the guest listens on
//! that vsock port, gets `OK <host port>\n` back; the socket then carries the
//! guest connection (Firecracker's docs/vsock.md, "Host-Initiated
//! Connections").
//!
//! Hearth guests accept SSH on vsock port 22, so the control plane can reach
//! a machine through its host (`hearth-host machine connect <name> 22`)
//! without a route to the host's guest network.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::{Result, bail};

/// The longest path a Unix socket address holds on Linux (108 bytes, with
/// its NUL). A jailed machine's socket, deep in its jail root and with the
/// machine's name in its path twice, can be longer.
const SOCKET_PATH_MAX: usize = 107;

/// The CID every guest gets; each machine has its own device, so the same
/// number never collides.
pub const GUEST_CID: u32 = 3;
/// The guest's SSH listener on vsock.
pub const SSH_PORT: u32 = 22;
/// Ports the control plane may ask for through `rpc`.
pub const ALLOWED_PORTS: [u32; 1] = [SSH_PORT];

/// Open a connection to `port` in the guest behind `socket`.
pub fn connect(socket: &Path, port: u32) -> Result<UnixStream> {
    let mut stream = open(socket).map_err(|e| {
        let hint = match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => " (is the machine running?)",
            _ => "",
        };
        crate::Error::msg(format!("{}: {e}{hint}", socket.display()))
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(format!("CONNECT {port}\n").as_bytes())?;
    // Byte by byte: anything after the newline already belongs to the guest.
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() < 64 {
        match stream.read(&mut byte)? {
            0 => bail!("the guest is not listening on vsock port {port}"),
            _ if byte[0] == b'\n' => break,
            _ => line.push(byte[0]),
        }
    }
    let reply = String::from_utf8_lossy(&line);
    if !reply.starts_with("OK ") {
        bail!("unexpected vsock reply {reply:?}");
    }
    stream.set_read_timeout(None)?;
    Ok(stream)
}

/// Connect to the Unix socket at `path`. One too long for a socket address
/// is reached through its directory, opened first, as
/// `/proc/self/fd/<n>/<file>`.
pub(crate) fn open(path: &Path) -> std::io::Result<UnixStream> {
    if path.as_os_str().len() <= SOCKET_PATH_MAX {
        return UnixStream::connect(path);
    }
    let (Some(dir), Some(file)) = (path.parent(), path.file_name()) else {
        return UnixStream::connect(path);
    };
    let dir = std::fs::File::open(dir)?;
    let short = Path::new("/proc/self/fd")
        .join(dir.as_raw_fd().to_string())
        .join(file);
    UnixStream::connect(short)
}

/// Carry bytes both ways between `stream` and `input`/`output` until either
/// side ends. `input` runs on a thread of its own.
pub fn relay(
    stream: UnixStream,
    input: impl Read + Send + 'static,
    mut output: impl Write,
) -> Result<()> {
    let mut to_guest = stream.try_clone()?;
    let (send, receive) = std::sync::mpsc::channel();
    let pump = std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        let result = (|| -> std::io::Result<()> {
            loop {
                let chunk = input.fill_buf()?;
                if chunk.is_empty() {
                    break;
                }
                to_guest.write_all(chunk)?;
                let len = chunk.len();
                input.consume(len);
            }
            Ok(())
        })();
        let failed = result.is_err();
        let _ = send.send(result);
        let shutdown = if failed {
            std::net::Shutdown::Both
        } else {
            std::net::Shutdown::Write
        };
        let _ = to_guest.shutdown(shutdown);
    });
    let mut from_guest = stream;
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = from_guest.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        output.flush()?;
    }
    // The guest closed: stop waiting for more input.
    let _ = from_guest.shutdown(std::net::Shutdown::Both);
    drop(pump);
    if let Ok(Err(error)) = receive.try_recv() {
        return Err(error.into());
    }
    Ok(())
}

/// `connect <name> <port>` as the control plane's key asks for it (the SSH
/// original command under the forced `rpc`): the machine and an allowed port.
pub fn parse_connect(command: &str) -> Result<Option<(String, u32)>> {
    let words: Vec<&str> = command.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok(None),
        ["connect", name, port] => {
            crate::names::validate("machine", name)?;
            let port: u32 = port
                .parse()
                .map_err(|_| crate::Error::msg(format!("bad vsock port {port:?}")))?;
            if !ALLOWED_PORTS.contains(&port) {
                bail!("vsock port {port} is not open to the control plane");
            }
            Ok(Some((name.to_string(), port)))
        }
        _ => bail!("unknown remote command {command:?}"),
    }
}
