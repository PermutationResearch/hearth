//! Acting on an element. The element's own accessibility interface comes
//! first: no pointer moves and the focus stays put. Physical input (XTEST)
//! only when the call asks for it, and a physical click only after checking
//! that the element is shown, usable and actually under the point.
//!
//! Every outcome says how far it got. Anything that fails before a bus call
//! or input event is sent is `not_delivered` (safe to retry); a call that
//! was sent and did not answer is `uncertain`.

use crate::atspi::{Desktop, Obj, iface};
use crate::envelope::{Code, Delivery, Failure};
use crate::keys::Combo;
use crate::refs::Element;
use crate::session::Session;
use crate::snapshot::is_secret;
use crate::x11::Display;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Click,
    Toggle,
    Type,
    SetValue,
    Focus,
    ScrollTo,
}

impl Kind {
    pub fn parse(text: &str) -> Option<Kind> {
        Some(match text {
            "click" | "select" => Kind::Click,
            "toggle" => Kind::Toggle,
            "type" => Kind::Type,
            "set-value" => Kind::SetValue,
            "focus" => Kind::Focus,
            "scroll-to" => Kind::ScrollTo,
            _ => return None,
        })
    }
}

/// Action names that mean "activate it", most specific first.
const CLICK_ACTIONS: &[&str] = &["click", "press", "activate", "jump", "open", "select"];
const TOGGLE_ACTIONS: &[&str] = &["toggle", "click", "press", "activate"];

pub struct Request<'a> {
    pub kind: Kind,
    pub text: Option<&'a str>,
    pub physical: bool,
}

pub struct Outcome {
    pub delivery: Delivery,
    pub detail: Value,
}

/// A bus call that was sent but failed: it may have happened.
fn sent(what: &str, e: zbus::Error) -> Failure {
    match &e {
        zbus::Error::MethodError(name, _, _) if name.as_str().ends_with("UnknownObject") => {
            Failure::refused(
                Code::StaleRef,
                format!("{what}: the element is gone; take a new snapshot"),
            )
        }
        _ => Failure::uncertain(Code::ActionFailed, format!("{what}: {e}")),
    }
}

fn answered(what: &str, done: bool) -> Result<(), Failure> {
    if done {
        Ok(())
    } else {
        // The app answered no. It is unknown whether it changed anything on
        // the way, so this is not marked safe to retry.
        Err(Failure::uncertain(
            Code::ActionFailed,
            format!("the app refused {what}"),
        ))
    }
}

fn pick_action(actions: &[String], wanted: &[&str]) -> Option<i32> {
    for name in wanted {
        if let Some(i) = actions.iter().position(|a| a.eq_ignore_ascii_case(name)) {
            return i32::try_from(i).ok();
        }
    }
    None
}

/// The point to click on an element, after checking it is shown, usable,
/// and the element the window reports at that point (or inside it).
fn click_point(desktop: &Desktop, window: &Obj, target: &Obj) -> Result<(i32, i32), Failure> {
    let states = desktop.states(target)?;
    if !states.shown() {
        return Err(Failure::refused(
            Code::ActionNotSupported,
            "the element is not on screen; scroll-to it first",
        ));
    }
    if !states.usable() {
        return Err(Failure::refused(
            Code::ActionNotSupported,
            "the element is disabled",
        ));
    }
    let (x, y, w, h) = desktop.extents(target)?;
    if w <= 0 || h <= 0 {
        return Err(Failure::refused(
            Code::ActionNotSupported,
            "the element has no size on screen",
        ));
    }
    let (cx, cy) = (x + w / 2, y + h / 2);
    let mut hit = desktop.at_point(window, cx, cy)?;
    for _ in 0..16 {
        if &hit == target {
            return Ok((cx, cy));
        }
        match desktop.parent(&hit) {
            Ok(parent) if parent != hit && !parent.path.is_empty() => hit = parent,
            _ => break,
        }
    }
    Err(Failure::refused(
        Code::ActionNotSupported,
        "something else is on top of the element at its centre; a physical click would land on it",
    ))
}

pub fn run(
    session: &Session,
    desktop: &Desktop,
    window: &Element,
    element: &Element,
    request: &Request,
) -> Result<Outcome, Failure> {
    let target = Obj {
        bus: element.bus.clone(),
        path: element.path.clone(),
    };
    let window = Obj {
        bus: window.bus.clone(),
        path: window.path.clone(),
    };
    let interfaces = desktop.interfaces(&target)?;
    let has = |i: &str| interfaces.iter().any(|x| x == i);
    let delivered = |detail: Value| {
        Ok(Outcome {
            delivery: Delivery::Delivered,
            detail,
        })
    };
    match request.kind {
        Kind::Click | Kind::Toggle if !request.physical => {
            let wanted = if request.kind == Kind::Click {
                CLICK_ACTIONS
            } else {
                TOGGLE_ACTIONS
            };
            let actions = if has(iface::ACTION) {
                desktop.actions(&target)?
            } else {
                Vec::new()
            };
            let index = pick_action(&actions, wanted)
                .or_else(|| (actions.len() == 1).then_some(0))
                .ok_or_else(|| {
                    Failure::refused(
                        Code::ActionNotSupported,
                        format!(
                            "the element offers {actions:?}, none of which clicks it; try physical"
                        ),
                    )
                })?;
            let name = actions[usize::try_from(index).unwrap_or(0)].clone();
            answered(
                &name,
                desktop
                    .do_action(&target, index)
                    .map_err(|e| sent(&name, e))?,
            )?;
            delivered(json!({"via": "action", "action": name}))
        }
        Kind::Click | Kind::Toggle => {
            let (x, y) = click_point(desktop, &window, &target)?;
            Display::connect(session)?.click(x, y, 1)?;
            delivered(json!({"via": "pointer", "at": [x, y]}))
        }
        Kind::Type => {
            let text = request
                .text
                .ok_or_else(|| Failure::refused(Code::InvalidArgs, "type needs --text"))?;
            if request.physical || !has(iface::EDITABLE_TEXT) {
                if !request.physical {
                    return Err(Failure::refused(
                        Code::ActionNotSupported,
                        "the element takes no text; try physical",
                    ));
                }
                answered(
                    "focus",
                    desktop.grab_focus(&target).map_err(|e| sent("focus", e))?,
                )?;
                Display::connect(session)?.type_text(text)?;
                return delivered(json!({"via": "keys", "characters": text.chars().count()}));
            }
            // At the caret; with none, at the end.
            let position = match desktop.caret(&target) {
                Ok(p) if p >= 0 => p,
                _ => desktop
                    .text(&target)
                    .map(|t| i32::try_from(t.chars().count()).unwrap_or(i32::MAX))
                    .unwrap_or(0),
            };
            answered(
                "the text",
                desktop
                    .insert_text(&target, position, text)
                    .map_err(|e| sent("insert text", e))?,
            )?;
            let verified =
                !is_secret(&element.role) && desktop.text(&target).is_ok_and(|t| t.contains(text));
            Ok(Outcome {
                delivery: if verified {
                    Delivery::Verified
                } else {
                    Delivery::Delivered
                },
                detail: json!({"via": "editable text", "characters": text.chars().count()}),
            })
        }
        Kind::SetValue => {
            let text = request
                .text
                .ok_or_else(|| Failure::refused(Code::InvalidArgs, "set-value needs --text"))?;
            if has(iface::EDITABLE_TEXT) {
                answered(
                    "the value",
                    desktop
                        .set_text(&target, text)
                        .map_err(|e| sent("set text", e))?,
                )?;
                let verified =
                    !is_secret(&element.role) && desktop.text(&target).is_ok_and(|t| t == text);
                return Ok(Outcome {
                    delivery: if verified {
                        Delivery::Verified
                    } else {
                        Delivery::Delivered
                    },
                    detail: json!({"via": "editable text"}),
                });
            }
            if has(iface::VALUE) {
                let number: f64 = text.parse().map_err(|_| {
                    Failure::refused(
                        Code::InvalidArgs,
                        format!("{text:?} is not a number, and the element takes only numbers"),
                    )
                })?;
                desktop
                    .set_value(&target, number)
                    .map_err(|e| sent("set value", e))?;
                let now = desktop.value(&target).ok();
                return Ok(Outcome {
                    delivery: if now.is_some_and(|v| (v - number).abs() < 1e-9) {
                        Delivery::Verified
                    } else {
                        Delivery::Delivered
                    },
                    detail: json!({"via": "value", "value": now}),
                });
            }
            Err(Failure::refused(
                Code::ActionNotSupported,
                "the element takes neither text nor a number",
            ))
        }
        Kind::Focus => {
            answered(
                "focus",
                desktop.grab_focus(&target).map_err(|e| sent("focus", e))?,
            )?;
            delivered(json!({"via": "component"}))
        }
        Kind::ScrollTo => {
            answered(
                "scrolling",
                desktop.scroll_to(&target).map_err(|e| sent("scroll", e))?,
            )?;
            delivered(json!({"via": "component"}))
        }
    }
}

/// Presses a key combination on whatever has the focus.
pub fn press(session: &Session, keys: &str) -> Result<Outcome, Failure> {
    let combo = Combo::parse(keys)?;
    combo.check_policy()?;
    Display::connect(session)?.press(&combo)?;
    Ok(Outcome {
        delivery: Delivery::Delivered,
        detail: json!({"via": "keys", "keys": combo.describe()}),
    })
}
