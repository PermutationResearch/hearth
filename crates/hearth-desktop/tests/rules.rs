//! The rules the agent relies on, without a desktop: references belong to
//! one snapshot, only an action that never reached the desktop is safe to
//! retry, and key combinations that act on the desktop are refused.

use hearth_desktop::envelope::{self, Code, Delivery, Failure};
use hearth_desktop::keys::{Combo, Modifier, keysym_for_char};
use hearth_desktop::refs::{Element, Ref, RefMap};
use proptest::prelude::*;

fn element(n: usize) -> Element {
    Element {
        bus: ":1.7".into(),
        path: format!("/org/a11y/atspi/accessible/{n}"),
        role: "push button".into(),
        name: format!("button {n}"),
    }
}

fn map(snapshot: &str, elements: usize) -> RefMap {
    RefMap {
        snapshot: snapshot.into(),
        window: element(0),
        elements: (1..=elements).map(element).collect(),
    }
}

#[test]
fn a_reference_from_an_older_snapshot_is_stale_and_never_resolved() {
    let latest = map("0badc0de", 3);
    let old = Ref::parse("sdeadbeef:e2").unwrap();
    let failure = latest.resolve(&old).unwrap_err();
    assert_eq!(failure.code, Code::StaleRef, "{failure}");
    assert_eq!(failure.delivery, Delivery::NotDelivered, "nothing was sent");
    let current = Ref::parse("s0badc0de:e2").unwrap();
    assert_eq!(latest.resolve(&current).unwrap(), &element(2));
}

#[test]
fn element_numbers_start_at_one_and_stop_at_the_last() {
    let latest = map("ab12", 2);
    for (text, ok) in [
        ("sab12:e1", true),
        ("sab12:e2", true),
        ("sab12:e0", false),
        ("sab12:e3", false),
    ] {
        let r = Ref::parse(text).unwrap();
        assert_eq!(latest.resolve(&r).is_ok(), ok, "{text}");
        if !ok {
            assert_eq!(
                latest.resolve(&r).unwrap_err().code,
                Code::ElementNotFound,
                "{text}"
            );
        }
    }
}

#[test]
fn malformed_references_are_refused_as_arguments() {
    for text in [
        "@e8",
        "e8",
        "s:e1",
        "sab12:",
        "sab12:x1",
        "sAB12:e1",
        "sab12:e1x",
        "sab12e1",
        "s0123456789abcdef0:e1",
        "sab12:e1234567",
    ] {
        let failure = Ref::parse(text).unwrap_err();
        assert_eq!(failure.code, Code::InvalidArgs, "{text}");
    }
}

proptest! {
    #[test]
    fn a_formatted_reference_parses_back(id in "[0-9a-f]{1,16}", n in 1usize..999_999) {
        let r = Ref::parse(&Ref::format(&id, n)).unwrap();
        prop_assert_eq!(r, Ref { snapshot: id, element: n });
    }
}

#[test]
fn only_an_action_that_never_reached_the_desktop_is_safe_to_retry() {
    for (delivery, safe) in [
        (Delivery::NotDelivered, true),
        (Delivery::Uncertain, false),
        (Delivery::Delivered, false),
        (Delivery::Verified, false),
    ] {
        assert_eq!(delivery.retry_safe(), safe, "{delivery:?}");
    }
    let refused = envelope::error("act", &Failure::refused(Code::StaleRef, "old"));
    assert_eq!(refused["error"]["retry"], "safe");
    assert_eq!(refused["error"]["delivery"], "not_delivered");
    let lost = envelope::error("act", &Failure::uncertain(Code::ActionFailed, "no reply"));
    assert_eq!(
        lost["error"]["retry"], "unsafe",
        "a lost reply may have clicked"
    );
    assert_eq!(lost["ok"], false);
    assert_eq!(lost["version"], envelope::VERSION);
}

#[test]
fn key_combinations_that_act_on_the_desktop_are_refused() {
    for keys in [
        "alt+f4",
        "alt+tab",
        "Alt+F2",
        "super",
        "super+d",
        "win+l",
        "ctrl+alt+delete",
        "ctrl+alt+backspace",
        "ctrl+alt+t",
        "ctrl+alt+l",
        "ctrl+alt+f1",
        "ctrl+alt+F12",
        "alt+escape",
    ] {
        let combo = Combo::parse(keys).unwrap();
        let failure = combo.check_policy().unwrap_err();
        assert_eq!(failure.code, Code::PolicyDenied, "{keys}");
        assert_eq!(failure.delivery, Delivery::NotDelivered, "{keys}");
    }
    for keys in [
        "ctrl+s",
        "Return",
        "shift+tab",
        "ctrl+alt+f",
        "alt+f",
        "f4",
        "ctrl+shift+t",
        "escape",
        "a",
        "ctrl+plus",
    ] {
        assert!(Combo::parse(keys).unwrap().check_policy().is_ok(), "{keys}");
    }
}

#[test]
fn combinations_parse_to_sorted_modifiers_and_one_keysym() {
    let c = Combo::parse("Shift+Ctrl+A").unwrap();
    assert_eq!(c.modifiers, vec![Modifier::Ctrl, Modifier::Shift]);
    assert_eq!((c.key.as_str(), c.keysym), ("a", u32::from(b'a')));
    assert_eq!(Combo::parse("f5").unwrap().keysym, 0xffc2);
    assert_eq!(Combo::parse("Return").unwrap().keysym, 0xff0d);
    for bad in ["", "ctrl+", "+a", "ctrl+ctrl+a", "hyper+a", "f25", "ab"] {
        assert_eq!(
            Combo::parse(bad).unwrap_err().code,
            Code::InvalidArgs,
            "{bad:?}"
        );
    }
}

#[test]
fn typing_covers_printable_latin1_and_refuses_the_rest() {
    assert_eq!(keysym_for_char('a'), Some(0x61));
    assert_eq!(keysym_for_char('é'), Some(0xe9));
    assert_eq!(keysym_for_char('\n'), Some(0xff0d));
    assert_eq!(keysym_for_char('€'), None);
    assert_eq!(keysym_for_char('\u{7}'), None);
}
