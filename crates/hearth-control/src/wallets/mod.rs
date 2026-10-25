//! Person-owned wallet links, independent of machine access and spending consent.

pub(crate) mod http;
mod proof;
mod store;
mod supervisor;

pub use proof::ProofVerifier;
pub use store::{
    ChallengeRequest, LinkRequest, WalletChallenge, WalletLink, challenge, link, list, unlink,
};
