//! Snapshots: one window's elements as a compact tree, the actionable ones
//! numbered. The numbering is saved as the latest [`RefMap`], so only this
//! snapshot's references resolve until the next one.

use crate::atspi::{Desktop, Obj, States, WINDOW_ROLES, iface, state};
use crate::envelope::{Code, Failure};
use crate::refs::{Element, Ref, RefMap, new_snapshot_id};
use crate::session::{state_dir, write_private};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// The most elements one snapshot visits, and how long it may take; past
/// either, it stops and says it is incomplete.
pub const MAX_NODES: usize = 1500;
pub const DEADLINE: Duration = Duration::from_secs(8);
/// The longest text value shown for one element, in characters.
const MAX_VALUE: usize = 200;

/// Containers that add nothing when they have no name and no action: their
/// children take their place.
const PASS_THROUGH: &[&str] = &[
    "filler",
    "panel",
    "scroll pane",
    "viewport",
    "layered pane",
    "section",
    "grouping",
    "unknown",
    "redundant object",
];

#[derive(Clone, Debug)]
pub struct Window {
    pub app: String,
    pub title: String,
    pub obj: Obj,
    pub active: bool,
}

/// Every top-level window of every app on the accessibility bus.
pub fn windows(desktop: &Desktop) -> Result<Vec<Window>, Failure> {
    let mut out = Vec::new();
    for app in desktop.children(&Obj::root())? {
        let app_name = desktop.name(&app).unwrap_or_default();
        let Ok(children) = desktop.children(&app) else {
            continue;
        };
        for child in children {
            let Ok(role) = desktop.role(&child) else {
                continue;
            };
            if !WINDOW_ROLES.contains(&role.as_str()) {
                continue;
            }
            let states = desktop.states(&child).unwrap_or_default();
            out.push(Window {
                app: app_name.clone(),
                title: desktop.name(&child).unwrap_or_default(),
                obj: child,
                active: states.has(state::ACTIVE),
            });
        }
    }
    Ok(out)
}

fn contains(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// The window a call means: the one matching `app` and `title`; with no
/// filter, the active window. Several matches with none active is
/// ambiguous, and the error lists them.
pub fn choose(all: Vec<Window>, app: Option<&str>, title: Option<&str>) -> Result<Window, Failure> {
    let matching: Vec<Window> = all
        .into_iter()
        .filter(|w| app.is_none_or(|a| contains(&w.app, a)))
        .filter(|w| title.is_none_or(|t| contains(&w.title, t)))
        .collect();
    if matching.is_empty() {
        return Err(Failure::refused(
            if app.is_some() && title.is_none() {
                Code::AppNotFound
            } else {
                Code::WindowNotFound
            },
            "no window matches; list them with `hearth-desktop windows`",
        ));
    }
    if matching.len() == 1 {
        return Ok(matching.into_iter().next().expect("one window"));
    }
    let active: Vec<&Window> = matching.iter().filter(|w| w.active).collect();
    if let [one] = active.as_slice() {
        return Ok((*one).clone());
    }
    let names: Vec<String> = matching
        .iter()
        .map(|w| format!("{:?} ({})", w.title, w.app))
        .collect();
    Err(Failure::refused(
        Code::AmbiguousTarget,
        format!(
            "{} windows match: {}; name one with --app or --window",
            matching.len(),
            names.join(", ")
        ),
    ))
}

pub struct Options {
    pub bounds: bool,
    /// Keep every element, not only the actionable ones and their context.
    pub all: bool,
    /// Keep only actionable elements whose name or role contains this.
    pub find: Option<String>,
    /// Save the numbering as the latest snapshot. A look that saves nothing
    /// (`wait`) leaves the agent's references valid.
    pub save: bool,
}

struct Walk<'a> {
    desktop: &'a Desktop,
    options: &'a Options,
    snapshot: String,
    elements: Vec<Element>,
    visited: usize,
    started: Instant,
    complete: bool,
    found: Vec<Value>,
}

fn state_names(states: States) -> Vec<&'static str> {
    let mut names = Vec::new();
    for (bit, name) in [
        (state::FOCUSED, "focused"),
        (state::CHECKED, "checked"),
        (state::SELECTED, "selected"),
        (state::EXPANDED, "expanded"),
        (state::PRESSED, "pressed"),
        (state::EDITABLE, "editable"),
        (state::READ_ONLY, "read only"),
    ] {
        if states.has(bit) {
            names.push(name);
        }
    }
    if !states.usable() {
        names.push("disabled");
    }
    names
}

fn truncated(text: &str) -> String {
    if text.chars().count() <= MAX_VALUE {
        text.to_owned()
    } else {
        let cut: String = text.chars().take(MAX_VALUE).collect();
        format!("{cut}…")
    }
}

/// A password field's text is never read.
pub fn is_secret(role: &str) -> bool {
    role == "password text"
}

impl Walk<'_> {
    fn visit(&mut self, o: &Obj, depth: usize, root: bool) -> Vec<Value> {
        if self.visited >= MAX_NODES || self.started.elapsed() > DEADLINE || depth > 60 {
            self.complete = false;
            return Vec::new();
        }
        self.visited += 1;
        let d = self.desktop;
        let (Ok(role), Ok(states)) = (d.role(o), d.states(o)) else {
            return Vec::new();
        };
        // Hidden pages and closed menus are not on screen.
        if !root && !states.has(state::SHOWING) {
            return Vec::new();
        }
        let name = d.name(o).unwrap_or_default();
        let interfaces = d.interfaces(o).unwrap_or_default();
        let has = |i: &str| interfaces.iter().any(|x| x == i);
        let actions = if has(iface::ACTION) {
            d.actions(o).unwrap_or_default()
        } else {
            Vec::new()
        };
        let editable = has(iface::EDITABLE_TEXT) && states.has(state::EDITABLE);
        let actionable = !root && (!actions.is_empty() || editable || has(iface::VALUE));

        let mut children = Vec::new();
        if let Ok(kids) = d.children(o) {
            for kid in kids {
                children.extend(self.visit(&kid, depth + 1, false));
            }
        }

        let mut node = serde_json::Map::new();
        if actionable {
            self.elements.push(Element {
                bus: o.bus.clone(),
                path: o.path.clone(),
                role: role.clone(),
                name: name.clone(),
            });
            node.insert(
                "ref".into(),
                json!(Ref::format(&self.snapshot, self.elements.len())),
            );
        }
        node.insert("role".into(), json!(role));
        if !name.is_empty() {
            node.insert("name".into(), json!(name));
        }
        if is_secret(&role) {
            node.insert("value".into(), json!("(withheld)"));
        } else if has(iface::VALUE)
            && !has(iface::TEXT)
            && let Ok(v) = d.value(o)
        {
            node.insert("value".into(), json!(v));
        } else if (editable || (has(iface::TEXT) && actionable))
            && let Ok(t) = d.text(o)
            && !t.is_empty()
        {
            node.insert("value".into(), json!(truncated(&t)));
        }
        let names = state_names(states);
        if !names.is_empty() {
            node.insert("states".into(), json!(names));
        }
        if !actions.is_empty() {
            node.insert("actions".into(), json!(actions));
        }
        if self.options.bounds
            && has(iface::COMPONENT)
            && let Ok((x, y, w, h)) = d.extents(o)
        {
            node.insert("bounds".into(), json!([x, y, w, h]));
        }

        if let Some(needle) = &self.options.find
            && actionable
            && (contains(&name, needle) || contains(&role, needle))
        {
            let mut hit = node.clone();
            hit.remove("children");
            self.found.push(Value::Object(hit));
        }

        let informative =
            actionable || root || (!name.is_empty() && !PASS_THROUGH.contains(&role.as_str()));
        if !self.options.all && !informative {
            // Nothing here for the agent: its children stand in its place.
            return children;
        }
        if !self.options.all && !actionable && !root && children.is_empty() && name.is_empty() {
            return Vec::new();
        }
        if !children.is_empty() {
            node.insert("children".into(), Value::Array(children));
        }
        vec![Value::Object(node)]
    }
}

/// Takes a snapshot of `window`, saves its references as the latest, and
/// returns what the agent sees.
pub fn take(desktop: &Desktop, window: &Window, options: &Options) -> Result<Value, Failure> {
    let snapshot = new_snapshot_id()
        .map_err(|e| Failure::refused(Code::Internal, format!("random id: {e}")))?;
    let mut walk = Walk {
        desktop,
        options,
        snapshot: snapshot.clone(),
        elements: Vec::new(),
        visited: 0,
        started: Instant::now(),
        complete: true,
        found: Vec::new(),
    };
    let tree = walk.visit(&window.obj, 0, true);
    let map = RefMap {
        snapshot: snapshot.clone(),
        window: Element {
            bus: window.obj.bus.clone(),
            path: window.obj.path.clone(),
            role: desktop.role(&window.obj).unwrap_or_default(),
            name: window.title.clone(),
        },
        elements: walk.elements,
    };
    if options.save {
        save(&map)?;
    }
    let mut data = json!({
        "snapshot": format!("s{snapshot}"),
        "app": window.app,
        "window": window.title,
        "refs": map.elements.len(),
        "complete": walk.complete,
    });
    if options.find.is_some() {
        data["matches"] = Value::Array(walk.found);
    } else {
        data["tree"] = tree.into_iter().next().unwrap_or(Value::Null);
    }
    Ok(data)
}

fn map_path() -> Result<std::path::PathBuf, Failure> {
    Ok(state_dir()?.join("snapshot.json"))
}

pub fn save(map: &RefMap) -> Result<(), Failure> {
    let json =
        serde_json::to_vec(map).map_err(|e| Failure::refused(Code::Internal, e.to_string()))?;
    write_private(&map_path()?, &json)
}

/// The latest snapshot's references.
pub fn load() -> Result<RefMap, Failure> {
    let bytes = std::fs::read(map_path()?).map_err(|_| {
        Failure::refused(Code::StaleRef, "there is no snapshot yet: take one first")
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| Failure::refused(Code::Internal, format!("snapshot file: {e}")))
}

/// Resolves a reference against the latest snapshot and checks that its
/// element is still there and still the same kind of thing.
pub fn resolve(desktop: &Desktop, reference: &str) -> Result<(RefMap, Element), Failure> {
    let reference = Ref::parse(reference)?;
    let map = load()?;
    let element = map.resolve(&reference)?.clone();
    let obj = Obj {
        bus: element.bus.clone(),
        path: element.path.clone(),
    };
    let role = desktop.role(&obj)?;
    if role != element.role {
        return Err(Failure::refused(
            Code::StaleRef,
            format!(
                "e{} was a {} and is now a {role}: take a new snapshot",
                reference.element, element.role
            ),
        ));
    }
    Ok((map, element))
}
