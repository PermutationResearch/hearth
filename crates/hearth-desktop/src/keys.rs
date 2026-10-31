//! Key combinations: parsing `ctrl+shift+a`, the X keysym for each key, and
//! the combinations the driver refuses because they act on the desktop
//! rather than the app (close a window, switch apps, log out, change VT).

use crate::envelope::{Code, Failure};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Super,
}

impl Modifier {
    /// The keysym of the modifier's left key.
    pub fn keysym(self) -> u32 {
        match self {
            Modifier::Ctrl => 0xffe3,
            Modifier::Shift => 0xffe1,
            Modifier::Alt => 0xffe9,
            Modifier::Super => 0xffeb,
        }
    }
}

/// One combination: modifiers held, then one key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    pub modifiers: Vec<Modifier>,
    /// The key's canonical name: a lowercase single character, or a named
    /// key such as `return` or `f4`.
    pub key: String,
    pub keysym: u32,
}

/// Named keys, lowercase, with their X keysyms.
const NAMED: &[(&str, u32)] = &[
    ("return", 0xff0d),
    ("enter", 0xff0d),
    ("tab", 0xff09),
    ("escape", 0xff1b),
    ("esc", 0xff1b),
    ("backspace", 0xff08),
    ("delete", 0xffff),
    ("insert", 0xff63),
    ("home", 0xff50),
    ("end", 0xff57),
    ("pageup", 0xff55),
    ("pagedown", 0xff56),
    ("left", 0xff51),
    ("up", 0xff52),
    ("right", 0xff53),
    ("down", 0xff54),
    ("space", 0x20),
    ("menu", 0xff67),
];

impl Combo {
    pub fn parse(text: &str) -> Result<Combo, Failure> {
        let bad = |why: &str| {
            Failure::refused(
                Code::InvalidArgs,
                format!("{text:?} is not a key combination: {why}"),
            )
        };
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err(bad("empty part (write plus as `plus`)"));
        }
        let (key, mods) = parts.split_last().ok_or_else(|| bad("empty"))?;
        let mut modifiers = Vec::new();
        for m in mods {
            let m = match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Modifier::Ctrl,
                "shift" => Modifier::Shift,
                "alt" | "meta" => Modifier::Alt,
                "super" | "win" | "cmd" => Modifier::Super,
                other => return Err(bad(&format!("unknown modifier {other:?}"))),
            };
            if modifiers.contains(&m) {
                return Err(bad("a modifier repeats"));
            }
            modifiers.push(m);
        }
        modifiers.sort();
        let lower = key.to_ascii_lowercase();
        let (key, keysym) = if let Some(&(_, sym)) = NAMED.iter().find(|(n, _)| *n == lower) {
            (lower, sym)
        } else if lower == "plus" {
            ("+".to_owned(), u32::from(b'+'))
        } else if let Some(n) = lower
            .strip_prefix('f')
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (1..=24).contains(n))
        {
            (lower.clone(), 0xffbe + n - 1)
        } else if matches!(lower.as_str(), "super" | "win" | "cmd") {
            ("super".to_owned(), Modifier::Super.keysym())
        } else {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_graphic() => (
                    c.to_ascii_lowercase().to_string(),
                    u32::from(c.to_ascii_lowercase()),
                ),
                _ => return Err(bad(&format!("unknown key {key:?}"))),
            }
        };
        Ok(Combo {
            modifiers,
            key,
            keysym,
        })
    }

    fn has(&self, m: Modifier) -> bool {
        self.modifiers.contains(&m)
    }

    /// Refuses combinations that act on the desktop itself, before any input
    /// is sent.
    pub fn check_policy(&self) -> Result<(), Failure> {
        let k = self.key.as_str();
        let ctrl_alt = self.has(Modifier::Ctrl) && self.has(Modifier::Alt);
        let blocked = self.has(Modifier::Super)
            || k == "super"
            || (self.has(Modifier::Alt) && matches!(k, "f4" | "tab" | "f2" | "escape"))
            || (ctrl_alt
                && (matches!(k, "t" | "l" | "delete" | "backspace") || is_function_key(k)));
        if blocked {
            return Err(Failure::refused(
                Code::PolicyDenied,
                format!(
                    "{} acts on the desktop, not the app, so the driver does not send it",
                    self.describe()
                ),
            ));
        }
        Ok(())
    }

    pub fn describe(&self) -> String {
        let mut parts: Vec<&str> = self
            .modifiers
            .iter()
            .map(|m| match m {
                Modifier::Ctrl => "ctrl",
                Modifier::Shift => "shift",
                Modifier::Alt => "alt",
                Modifier::Super => "super",
            })
            .collect();
        parts.push(&self.key);
        parts.join("+")
    }
}

fn is_function_key(key: &str) -> bool {
    key.len() > 1 && key.starts_with('f') && key[1..].bytes().all(|b| b.is_ascii_digit())
}

/// The keysym that types a character, for characters the core keyboard map
/// can carry (printable Latin-1, plus newline and tab).
pub fn keysym_for_char(c: char) -> Option<u32> {
    match c {
        '\n' => Some(0xff0d),
        '\t' => Some(0xff09),
        ' '..='~' => Some(u32::from(c)),
        '\u{a0}'..='\u{ff}' => Some(u32::from(c)),
        _ => None,
    }
}
