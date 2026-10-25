use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Error, Result};

/// A validated presentation-only profile; execution and payment authority are absent.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(try_from = "Value", into = "Value")]
pub struct UiProfile(Value);

impl UiProfile {
    /// The profile's portable identifier.
    pub fn id(&self) -> &str {
        self.0["id"].as_str().unwrap_or_default()
    }
}

impl From<UiProfile> for Value {
    fn from(profile: UiProfile) -> Self {
        profile.0
    }
}

fn exact(value: &Value, fields: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| fields.contains(&key.as_str())))
}

fn choice(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|text| choices.contains(&text))
}

fn layout(
    value: &Value,
    depth: usize,
    optional: bool,
    count: &mut usize,
    seen: &mut BTreeSet<String>,
) -> bool {
    *count += 1;
    if depth > 8 || *count > 40 {
        return false;
    }
    if let Some(weight) = value.get("weight")
        && !weight
            .as_f64()
            .is_some_and(|weight| weight.is_finite() && weight > 0.0 && weight <= 100.0)
    {
        return false;
    }
    if value["kind"] == "slot" {
        let Some(slot) = value["slot"].as_str() else {
            return false;
        };
        return exact(value, &["kind", "slot", "weight"])
            && [
                "conversation",
                "composer",
                "artifacts",
                "changes",
                "usage",
                "tool-details",
            ]
            .contains(&slot)
            && !(optional && ["conversation", "composer"].contains(&slot))
            && seen.insert(slot.to_owned());
    }
    if !exact(value, &["kind", "children", "weight"])
        || !choice(&value["kind"], &["row", "column", "tabs", "drawer"])
    {
        return false;
    }
    let Some(children) = value["children"].as_array() else {
        return false;
    };
    let toggle = choice(&value["kind"], &["tabs", "drawer"]);
    !children.is_empty()
        && children.iter().all(|child| {
            (!toggle || child["kind"] == "slot")
                && layout(child, depth + 1, optional || toggle, count, seen)
        })
}

impl TryFrom<Value> for UiProfile {
    type Error = Error;

    fn try_from(mut value: Value) -> Result<Self> {
        let id = value["id"].as_str().unwrap_or_default();
        let name = value["name"].as_str().unwrap_or_default();
        if !exact(
            &value,
            &[
                "schemaVersion",
                "id",
                "name",
                "layout",
                "appearance",
                "renderers",
            ],
        ) || value["schemaVersion"].as_f64() != Some(1.0)
            || id.is_empty()
            || id.len() > 64
            || !id.as_bytes()[0].is_ascii_alphanumeric()
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || name.trim().is_empty()
            || name.encode_utf16().count() > 100
        {
            return Err(Error::Invalid("invalid version 1 UI profile".into()));
        }
        let mut seen = BTreeSet::new();
        let mut count = 0;
        if !layout(&value["layout"], 0, false, &mut count, &mut seen)
            || !seen.contains("conversation")
            || !seen.contains("composer")
        {
            return Err(Error::Invalid(
                "layout needs unique known slots and conversation/composer outside toggles".into(),
            ));
        }
        let a = &value["appearance"];
        let r = &value["renderers"];
        if !exact(a, &["palette", "density", "replyWidth"])
            || !choice(&a["palette"], &["graphite", "paper"])
            || !choice(&a["density"], &["comfortable", "compact"])
            || !a["replyWidth"]
                .as_f64()
                .is_some_and(|width| width.fract() == 0.0 && (480.0..=1600.0).contains(&width))
            || !exact(r, &["tool", "messages", "artifact"])
            || !choice(&r["tool"], &["expanded", "compact"])
            || !choice(&r["messages"], &["plain", "bubbles"])
            || !choice(&r["artifact"], &["inline", "panel"])
        {
            return Err(Error::Invalid(
                "invalid UI appearance or renderer selection".into(),
            ));
        }
        // JSON sent by a browser renders these integral numbers without a fraction.
        value["schemaVersion"] = json!(1);
        Ok(Self(value))
    }
}
