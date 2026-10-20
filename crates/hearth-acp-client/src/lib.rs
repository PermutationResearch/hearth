//! Bounded ACP v1 transport. Events are observations, never execution authority.
mod types;
pub use types::*;
mod client;
pub use client::{Client, Connection, Events};
