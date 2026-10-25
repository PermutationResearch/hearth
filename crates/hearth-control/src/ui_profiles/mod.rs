//! Personal presentation profiles and revision-bound UI preferences.

pub(crate) mod http;
mod profile;
mod store;

pub use profile::UiProfile;
pub use store::{Preference, Revision, create, list, preference, select};
