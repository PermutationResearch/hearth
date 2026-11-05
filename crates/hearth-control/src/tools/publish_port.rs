//! `publish_port` (docs/plans/permanent-hosting.md): put a port of the thread's
//! machine on the internet, at a name. It is `Class::Outside`, so a person answers
//! for it in every mode. `expose_port` stays the way to look at a dev server.

use serde_json::{Value, json};

use super::{Class, Replay, Spec};
use crate::hosting::{Route, Visibility};

pub const NAME: &str = "publish_port";
/// The longest a route can be asked to last. No value means no expiry.
pub const MAX_HOURS: u32 = 24 * 365;

pub fn spec() -> Spec {
    Spec {
        name: NAME.into(),
        description: "Publish a server on this machine to the whole internet at https://<name>.<hosting domain>/. Anyone who has the name can reach it, with no sign-in: Hearth adds no password, and what the server shows is what they see. Use expose_port to show a dev server to your team. With visibility \"link\", only people with a link can open it, and a person makes one on the machine's page.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "port": {"type": "integer", "minimum": 1, "maximum": 65535},
                "name": {"type": "string", "minLength": 1, "maxLength": 40},
                "visibility": {"type": "string", "enum": ["public", "link"]},
                "expires_in_hours": {"type": "integer", "minimum": 1, "maximum": MAX_HOURS}
            },
            "required": ["port", "name", "visibility"],
            "additionalProperties": false
        }),
        class: Class::Outside,
        changes: true,
        machine: false,
        replay: Replay::Never,
    }
}

/// What a call asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    pub port: u16,
    pub name: String,
    pub visibility: Visibility,
    pub expires_in_hours: Option<u32>,
}

/// The call's arguments, or why the call is refused.
pub fn arguments(args: &Value) -> Result<Asked, String> {
    let port = args["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or_else(|| format!("{NAME} needs a port from 1 to 65535"))?;
    let name = args["name"]
        .as_str()
        .ok_or_else(|| format!("{NAME} needs a name"))?
        .to_string();
    crate::hosting::check_name(&name)?;
    let visibility = args["visibility"]
        .as_str()
        .and_then(Visibility::parse)
        .ok_or_else(|| "visibility must be \"public\" or \"link\"".to_string())?;
    let expires_in_hours = match &args["expires_in_hours"] {
        Value::Null => None,
        value => Some(
            value
                .as_u64()
                .and_then(|h| u32::try_from(h).ok())
                .filter(|h| (1..=MAX_HOURS).contains(h))
                .ok_or_else(|| format!("expires_in_hours must be from 1 to {MAX_HOURS}"))?,
        ),
    };
    Ok(Asked {
        port,
        name,
        visibility,
        expires_in_hours,
    })
}

/// The result text. It holds no secret, because every tool result is journaled.
pub fn render(machine: &str, route: &Route, url: &str) -> String {
    let lasting = match route.expires_at_unix {
        Some(_) => "until it expires or is revoked",
        None => "until it is revoked",
    };
    match route.visibility {
        Visibility::Public => format!(
            "Port {port} on {machine} is published at {url} and anyone on the internet can reach it {lasting}. Hearth adds no sign-in.",
            port = route.port,
        ),
        Visibility::Link => format!(
            "Port {port} on {machine} is published at {url} for people with a link, and it stays open {lasting}. Tell the person to make a link on the machine's page: it is shown once, and anyone holding it can reach the app.",
            port = route.port,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_waits_for_a_person_in_every_mode() {
        assert!(matches!(spec().class, Class::Outside));
    }

    #[test]
    fn bad_calls_are_refused() {
        for bad in [
            json!({"port": 0, "name": "a", "visibility": "public"}),
            json!({"port": 8080, "name": "Bad Name", "visibility": "public"}),
            json!({"port": 8080, "name": "admin", "visibility": "public"}),
            json!({"port": 8080, "name": "app", "visibility": "open"}),
            json!({"port": 8080, "name": "app", "visibility": "public", "expires_in_hours": 0}),
        ] {
            assert!(arguments(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_good_call_parses() {
        let asked = arguments(&json!({"port": 8080, "name": "app", "visibility": "link"})).unwrap();
        assert_eq!(
            asked,
            Asked {
                port: 8080,
                name: "app".into(),
                visibility: Visibility::Link,
                expires_in_hours: None,
            }
        );
    }
}
