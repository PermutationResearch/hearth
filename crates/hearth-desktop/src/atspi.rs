//! The accessibility bus, spoken directly over D-Bus. The session bus names
//! the accessibility bus (`org.a11y.Bus.GetAddress`); on it, the registry's
//! root lists one child per app, and every element is an object offering
//! some of the AT-SPI interfaces (Accessible, Action, Component, Text,
//! EditableText, Value).

use crate::envelope::{Code, Failure};
use crate::session::Session;
use std::time::Duration;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value};

/// No single bus call waits longer than this: an app that hangs gives an
/// uncertain result, not a stuck agent.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
const VALUE: &str = "org.a11y.atspi.Value";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// AT-SPI state bits (`AtspiStateType`), as `GetState` returns them.
pub mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const EDITABLE: u32 = 7;
    pub const ENABLED: u32 = 8;
    pub const EXPANDED: u32 = 10;
    pub const FOCUSABLE: u32 = 11;
    pub const FOCUSED: u32 = 12;
    pub const PRESSED: u32 = 20;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
    pub const READ_ONLY: u32 = 43;
}

/// `AtspiScrollType::ANYWHERE`: scroll the least needed to show it.
const SCROLL_ANYWHERE: u32 = 6;
/// `AtspiCoordType::SCREEN`.
const COORD_SCREEN: u32 = 0;

/// The roles of top-level windows.
pub const WINDOW_ROLES: &[&str] = &["frame", "window", "dialog", "alert", "file chooser"];

/// An object on the accessibility bus.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Obj {
    pub bus: String,
    pub path: String,
}

impl Obj {
    pub fn root() -> Obj {
        Obj {
            bus: REGISTRY.into(),
            path: ROOT.into(),
        }
    }
}

/// A set of AT-SPI states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States(pub u64);

impl States {
    pub fn has(self, bit: u32) -> bool {
        self.0 & (1u64 << bit) != 0
    }
    pub fn usable(self) -> bool {
        self.has(state::ENABLED) && self.has(state::SENSITIVE)
    }
    pub fn shown(self) -> bool {
        self.has(state::SHOWING) && self.has(state::VISIBLE)
    }
}

fn bus_failure(what: &str, e: zbus::Error) -> Failure {
    match &e {
        zbus::Error::MethodError(name, _, _)
            if name.as_str().ends_with("UnknownObject")
                || name.as_str().ends_with("UnknownMethod")
                || name.as_str().ends_with("ServiceUnknown") =>
        {
            Failure::refused(
                Code::StaleRef,
                format!("{what}: the element is gone ({e}); take a new snapshot"),
            )
        }
        _ => Failure::refused(Code::BusUnavailable, format!("{what}: {e}")),
    }
}

fn session_bus(session: &Session) -> Result<Connection, Failure> {
    let unavailable =
        |e: zbus::Error| Failure::refused(Code::BusUnavailable, format!("session bus: {e}"));
    Builder::address(session.dbus_address.as_str())
        .map_err(unavailable)?
        .method_timeout(CALL_TIMEOUT)
        .build()
        .map_err(unavailable)
}

const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// Adds variables to what the session bus gives the services it starts
/// (the accessibility bus launcher needs the display).
pub fn set_activation_env(session: &Session, vars: &[(&str, &str)]) -> Result<(), Failure> {
    let bus = session_bus(session)?;
    let vars: std::collections::HashMap<&str, &str> = vars.iter().copied().collect();
    bus.call_method(
        Some(DBUS),
        DBUS_PATH,
        Some(DBUS),
        "UpdateActivationEnvironment",
        &(vars,),
    )
    .map_err(|e| Failure::refused(Code::BusUnavailable, format!("activation environment: {e}")))?;
    Ok(())
}

/// The process that owns `org.a11y.Bus` on the session bus.
pub fn a11y_bus_pid(session: &Session) -> Result<u32, Failure> {
    let bus = session_bus(session)?;
    let reply = bus
        .call_method(
            Some(DBUS),
            DBUS_PATH,
            Some(DBUS),
            "GetConnectionUnixProcessID",
            &("org.a11y.Bus",),
        )
        .map_err(|e| {
            Failure::refused(
                Code::BusUnavailable,
                format!("accessibility bus owner: {e}"),
            )
        })?;
    reply.body().deserialize::<u32>().map_err(|e| {
        Failure::refused(
            Code::BusUnavailable,
            format!("accessibility bus owner: {e}"),
        )
    })
}

pub struct Desktop {
    conn: Connection,
}

impl Desktop {
    pub fn connect(session: &Session) -> Result<Desktop, Failure> {
        let unavailable =
            |e: zbus::Error| Failure::refused(Code::BusUnavailable, format!("session bus: {e}"));
        let bus = session_bus(session)?;
        let reply = bus
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .map_err(unavailable)?;
        let address: String = reply.body().deserialize().map_err(unavailable)?;
        let conn = Builder::address(address.as_str())
            .map_err(unavailable)?
            .method_timeout(CALL_TIMEOUT)
            .build()
            .map_err(unavailable)?;
        Ok(Desktop { conn })
    }

    fn call<B, R>(&self, o: &Obj, interface: &str, method: &str, body: &B) -> zbus::Result<R>
    where
        B: serde::Serialize + DynamicType,
        R: serde::de::DeserializeOwned + Type,
    {
        let reply = self.conn.call_method(
            Some(o.bus.as_str()),
            o.path.as_str(),
            Some(interface),
            method,
            body,
        )?;
        reply.body().deserialize()
    }

    fn property(&self, o: &Obj, interface: &str, name: &str) -> zbus::Result<OwnedValue> {
        self.call(o, PROPERTIES, "Get", &(interface, name))
    }

    pub fn children(&self, o: &Obj) -> Result<Vec<Obj>, Failure> {
        let list: Vec<(String, OwnedObjectPath)> = self
            .call(o, ACCESSIBLE, "GetChildren", &())
            .map_err(|e| bus_failure("children", e))?;
        Ok(list
            .into_iter()
            .map(|(bus, path)| Obj {
                bus,
                path: path.as_str().to_owned(),
            })
            .collect())
    }

    pub fn role(&self, o: &Obj) -> Result<String, Failure> {
        self.call(o, ACCESSIBLE, "GetRoleName", &())
            .map_err(|e| bus_failure("role", e))
    }

    pub fn name(&self, o: &Obj) -> Result<String, Failure> {
        let v = self
            .property(o, ACCESSIBLE, "Name")
            .map_err(|e| bus_failure("name", e))?;
        String::try_from(v).map_err(|e| Failure::refused(Code::Internal, format!("name: {e}")))
    }

    pub fn states(&self, o: &Obj) -> Result<States, Failure> {
        let words: Vec<u32> = self
            .call(o, ACCESSIBLE, "GetState", &())
            .map_err(|e| bus_failure("state", e))?;
        let low = u64::from(words.first().copied().unwrap_or(0));
        let high = u64::from(words.get(1).copied().unwrap_or(0));
        Ok(States(low | (high << 32)))
    }

    pub fn interfaces(&self, o: &Obj) -> Result<Vec<String>, Failure> {
        self.call(o, ACCESSIBLE, "GetInterfaces", &())
            .map_err(|e| bus_failure("interfaces", e))
    }

    pub fn actions(&self, o: &Obj) -> Result<Vec<String>, Failure> {
        let v = self
            .property(o, ACTION, "NActions")
            .map_err(|e| bus_failure("actions", e))?;
        let n = i32::try_from(v)
            .map_err(|e| Failure::refused(Code::Internal, format!("actions: {e}")))?;
        (0..n.clamp(0, 32))
            .map(|i| {
                self.call::<_, String>(o, ACTION, "GetName", &(i,))
                    .map_err(|e| bus_failure("action name", e))
            })
            .collect()
    }

    /// Sends one action. `Ok(false)` means the app answered that it did not
    /// do it.
    pub fn do_action(&self, o: &Obj, index: i32) -> zbus::Result<bool> {
        self.call(o, ACTION, "DoAction", &(index,))
    }

    pub fn extents(&self, o: &Obj) -> Result<(i32, i32, i32, i32), Failure> {
        self.call(o, COMPONENT, "GetExtents", &(COORD_SCREEN,))
            .map_err(|e| bus_failure("bounds", e))
    }

    pub fn grab_focus(&self, o: &Obj) -> zbus::Result<bool> {
        self.call(o, COMPONENT, "GrabFocus", &())
    }

    pub fn scroll_to(&self, o: &Obj) -> zbus::Result<bool> {
        self.call(o, COMPONENT, "ScrollTo", &(SCROLL_ANYWHERE,))
    }

    /// The deepest element at a screen point inside `window`.
    pub fn at_point(&self, window: &Obj, x: i32, y: i32) -> Result<Obj, Failure> {
        let (bus, path): (String, OwnedObjectPath) = self
            .call(
                window,
                COMPONENT,
                "GetAccessibleAtPoint",
                &(x, y, COORD_SCREEN),
            )
            .map_err(|e| bus_failure("hit test", e))?;
        Ok(Obj {
            bus,
            path: path.as_str().to_owned(),
        })
    }

    pub fn parent(&self, o: &Obj) -> Result<Obj, Failure> {
        let v: Value<'static> = self
            .property(o, ACCESSIBLE, "Parent")
            .map_err(|e| bus_failure("parent", e))?
            .into();
        let (bus, path) = <(String, OwnedObjectPath)>::try_from(v)
            .map_err(|e| Failure::refused(Code::Internal, format!("parent: {e}")))?;
        Ok(Obj {
            bus,
            path: path.as_str().to_owned(),
        })
    }

    pub fn text(&self, o: &Obj) -> Result<String, Failure> {
        self.call(o, TEXT, "GetText", &(0i32, -1i32))
            .map_err(|e| bus_failure("text", e))
    }

    pub fn caret(&self, o: &Obj) -> Result<i32, Failure> {
        let v = self
            .property(o, TEXT, "CaretOffset")
            .map_err(|e| bus_failure("caret", e))?;
        i32::try_from(v).map_err(|e| Failure::refused(Code::Internal, format!("caret: {e}")))
    }

    pub fn set_text(&self, o: &Obj, text: &str) -> zbus::Result<bool> {
        self.call(o, EDITABLE_TEXT, "SetTextContents", &(text,))
    }

    pub fn insert_text(&self, o: &Obj, position: i32, text: &str) -> zbus::Result<bool> {
        let length = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
        self.call(o, EDITABLE_TEXT, "InsertText", &(position, text, length))
    }

    pub fn value(&self, o: &Obj) -> Result<f64, Failure> {
        let v = self
            .property(o, VALUE, "CurrentValue")
            .map_err(|e| bus_failure("value", e))?;
        f64::try_from(v).map_err(|e| Failure::refused(Code::Internal, format!("value: {e}")))
    }

    pub fn set_value(&self, o: &Obj, value: f64) -> zbus::Result<()> {
        self.call(
            o,
            PROPERTIES,
            "Set",
            &(VALUE, "CurrentValue", Value::from(value)),
        )
    }
}

/// Interface names, as `GetInterfaces` gives them.
pub mod iface {
    pub const ACTION: &str = super::ACTION;
    pub const COMPONENT: &str = super::COMPONENT;
    pub const TEXT: &str = super::TEXT;
    pub const EDITABLE_TEXT: &str = super::EDITABLE_TEXT;
    pub const VALUE: &str = super::VALUE;
}
