//! `expose_port` (docs/plans/machine-aware-tools.md, slice 3): open a server
//! on a port of the thread's machine to the people who may view the machine,
//! at a URL of its own. The control plane records and serves it
//! (`threads/previews.rs`, `preview_proxy.rs`); this module holds what the
//! model sees. Offered only when the operator set `[preview] domain`, so it is
//! not among `builtin`'s tools.

use serde_json::{Value, json};

use super::{Class, Replay, Spec};
use crate::previews::{DEFAULT_MINUTES, MAX_MINUTES, Preview};

pub const NAME: &str = "expose_port";

pub fn spec() -> Spec {
    Spec {
        name: NAME.into(),
        description: "Give the people in this thread a link to a server you started on this machine, such as a dev server, so they can open it in their browser. The server must listen on 127.0.0.1 (or all addresses) at port, inside this machine. Only signed-in people who may view this machine can open the link; there is no public link. It stays open for minutes (default 60, at most 480), until someone revokes it from the machine's page, or until the machine is deleted. WebSockets work, so hot reload does. Requests reach the server with Host localhost:<port>. Call it once the server answers; the link is shown in the thread.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "port": {"type": "integer", "minimum": 1, "maximum": 65535},
                "minutes": {"type": "integer", "minimum": 1, "maximum": MAX_MINUTES}
            },
            "required": ["port"],
            "additionalProperties": false
        }),
        // Only people who may view the machine reach the server, as they
        // could through it already: nothing leaves the team.
        class: Class::Inside,
        changes: true,
        machine: false,
        replay: Replay::Never,
    }
}

/// The call's port and minutes, or why the call is refused.
pub fn arguments(args: &Value) -> Result<(u16, u32), String> {
    let port = args["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or_else(|| format!("{NAME} needs a port from 1 to 65535"))?;
    let minutes = match &args["minutes"] {
        Value::Null => DEFAULT_MINUTES,
        value => value
            .as_u64()
            .and_then(|m| u32::try_from(m).ok())
            .filter(|m| (1..=MAX_MINUTES).contains(m))
            .ok_or_else(|| format!("minutes must be from 1 to {MAX_MINUTES}"))?,
    };
    Ok((port, minutes))
}

/// The result text for a preview of `machine` at `url`.
pub fn render(machine: &str, preview: &Preview, url: &str) -> String {
    let minutes = (preview.expires_at_unix - preview.created_at_unix + 30) / 60;
    format!(
        "Port {port} on {machine} is open at {url} for {minutes} minutes, to the people who may view {machine}. It closes earlier if someone revokes it from {machine}'s page.",
        port = preview.port,
    )
}
