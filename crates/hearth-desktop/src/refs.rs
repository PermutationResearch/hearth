//! References to elements. A snapshot numbers the elements an agent can act
//! on, and each reference (`s<snapshot>:e<n>`) belongs to that snapshot only.
//! Only the latest snapshot's references resolve: one from an older snapshot
//! is refused as stale, never guessed at, because the screen it described
//! may have changed.

use crate::envelope::{Code, Failure};
use serde::{Deserialize, Serialize};

/// The longest snapshot id accepted, in characters.
const MAX_ID: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ref {
    pub snapshot: String,
    pub element: usize,
}

impl Ref {
    pub fn parse(text: &str) -> Result<Ref, Failure> {
        let bad = || {
            Failure::refused(
                Code::InvalidArgs,
                format!(
                    "{text:?} is not a reference: expected s<snapshot>:e<number>, as a snapshot prints it"
                ),
            )
        };
        let (snapshot, element) = text.split_once(':').ok_or_else(bad)?;
        let snapshot = snapshot.strip_prefix('s').ok_or_else(bad)?;
        let element = element.strip_prefix('e').ok_or_else(bad)?;
        if snapshot.is_empty()
            || snapshot.len() > MAX_ID
            || !snapshot
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad());
        }
        if element.is_empty() || element.len() > 6 || !element.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        Ok(Ref {
            snapshot: snapshot.to_owned(),
            element: element.parse().map_err(|_| bad())?,
        })
    }

    pub fn format(snapshot: &str, element: usize) -> String {
        format!("s{snapshot}:e{element}")
    }
}

/// Where an element lives on the accessibility bus, and what it was when
/// the snapshot saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    pub bus: String,
    pub path: String,
    pub role: String,
    pub name: String,
}

/// The latest snapshot's elements, kept in the person's state directory
/// between calls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefMap {
    pub snapshot: String,
    /// The window the snapshot was taken of.
    pub window: Element,
    /// Element `n` of the snapshot is `elements[n - 1]`.
    pub elements: Vec<Element>,
}

impl RefMap {
    /// The element a reference names, or why not. Never resolves a
    /// reference from another snapshot.
    pub fn resolve(&self, reference: &Ref) -> Result<&Element, Failure> {
        if reference.snapshot != self.snapshot {
            return Err(Failure::refused(
                Code::StaleRef,
                format!(
                    "{} is from snapshot s{}, but the latest is s{}: take a new snapshot",
                    Ref::format(&reference.snapshot, reference.element),
                    reference.snapshot,
                    self.snapshot
                ),
            ));
        }
        reference
            .element
            .checked_sub(1)
            .and_then(|i| self.elements.get(i))
            .ok_or_else(|| {
                Failure::refused(
                    Code::ElementNotFound,
                    format!(
                        "snapshot s{} has no element e{} (it has {})",
                        self.snapshot,
                        reference.element,
                        self.elements.len()
                    ),
                )
            })
    }
}

/// A new snapshot id: eight hex characters from the kernel's random source.
pub fn new_snapshot_id() -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 4];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
