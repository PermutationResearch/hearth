//! Client for GitHub Actions runner scale sets.
//!
//! A scale set is a named group of runners that `runs-on` can ask for. This crate
//! holds the outbound side of the protocol: GitHub App sign-in, the long-polled
//! message session, acquiring jobs and generating single-use runner configs. It
//! keeps no state of its own and starts no runners. See
//! `docs/plans/github-actions-runner.md`, and `PROVENANCE.md` for what this follows.
//!
//! The usual order is [`Client::runner_group`], [`Client::scale_set`] or
//! [`Client::create_scale_set`], then [`Client::open_session`], and then a loop of
//! [`Session::get_message`], acting on it, and [`Session::delete_message`]. A message
//! that is not deleted is delivered again, so acting on one must be idempotent.
//!
//! Scale from [`Statistics::total_assigned_jobs`], not by counting events: a
//! response holds at most 50 messages.

mod client;
pub mod driver;
mod error;
mod http;
pub mod ledger;
mod secret;
mod session;
mod target;
mod wire;

pub use client::{Client, ClientConfig, Repository};
pub use error::{ApiError, ApiKind, Error, RateLimitClass, Result};
pub use http::RetryOptions;
pub use secret::Secret;
pub use session::Session;
pub use target::{Scope, Target};
pub use wire::{
    JitConfig, Job, JobEvent, Message, MessageId, NewScaleSet, RequestId, RunnerGroup,
    RunnerGroupId, RunnerId, RunnerRef, ScaleSet, ScaleSetId, Statistics, parse_message,
};
