//! Hearth's desktop driver (docs/plans/in-machine-desktop.md): the built-in
//! agent uses Linux desktop apps through the accessibility tree, inside the
//! machine's own X11 desktop, as the person.
//!
//! The pure parts ([`envelope`], [`refs`], [`keys`]) carry the rules the
//! agent relies on: references belong to one snapshot, only an action that
//! never reached the desktop is safe to retry, and key combinations that act
//! on the desktop itself are refused before any input. The rest talks to the
//! desktop: [`session`] starts it, [`atspi`] reads and acts on elements,
//! [`snapshot`] numbers them, [`act`] acts, [`x11`] sends physical input and
//! takes screenshots.

pub mod act;
pub mod atspi;
pub mod envelope;
pub mod keys;
pub mod refs;
pub mod session;
pub mod snapshot;
pub mod x11;
