//! Bounded protocol for a separate-kernel filesystem appliance.
pub mod worker;

use crate::host::accounts::{Account, Applied, GuestOs};
use crate::model::Machine;
use crate::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const VERSION: u32 = 1;
pub const MAX_REQUEST_BYTES: usize = 262_144;
pub const MAX_REPLY_BYTES: usize = 65_536;

#[derive(Clone, Debug)]
pub struct FilesystemConfig {
    pub systemd_run: PathBuf,
    pub systemctl: PathBuf,
    pub python: PathBuf,
    pub hypervisor: PathBuf,
    pub mknod: PathBuf,
    pub kill: PathBuf,
    /// Root-owned manifest of read-only runtime paths, one absolute path per line.
    pub runtime: PathBuf,
    pub worker: PathBuf,
    pub runner: PathBuf,
    pub appliance: PathBuf,
    pub uid: u32,
    pub gid: u32,
}

// No Debug: this request can contain a private host key.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub token: String,
    pub device: PathBuf,
    pub operation: Operation,
}

/// A machine's own identity on its disk. No Debug: it holds a private host key.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub machine: Machine,
    pub os: GuestOs,
    pub operator: String,
    pub machine_id: String,
    pub private_key: String,
    pub public_key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Grow {},
    ImportSquashfs {
        source: PathBuf,
    },
    Personalize(Identity),
    /// A first start's identity and accounts in one appliance session: the
    /// appliance's boot, not the edits, is the cost of each session.
    PersonalizeAccounts {
        identity: Identity,
        accounts: Vec<Account>,
    },
    Accounts {
        machine: String,
        os: GuestOs,
        accounts: Vec<Account>,
        operator: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "status",
    content = "accounts",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reply {
    Done,
    Accounts(Applied),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u32,
    pub token: String,
    pub result: Option<Reply>,
}

impl Request {
    pub fn action(&self) -> &'static str {
        match self.operation {
            Operation::Grow {} => "grow",
            Operation::ImportSquashfs { .. } => "import_squashfs",
            Operation::Personalize(_) => "personalize",
            Operation::PersonalizeAccounts { .. } => "personalize_accounts",
            Operation::Accounts { .. } => "accounts",
        }
    }
    pub fn validate(&self) -> Result<()> {
        if self.version != VERSION || !valid_token(&self.token) || !self.device.is_absolute() {
            bail!("invalid filesystem request envelope");
        }
        Ok(())
    }
    pub fn validate_reply(&self, reply: &Reply) -> Result<()> {
        match (&self.operation, reply) {
            (
                Operation::Accounts { accounts, .. }
                | Operation::PersonalizeAccounts { accounts, .. },
                Reply::Accounts(applied),
            ) => validate_applied(accounts, applied),
            (Operation::Accounts { .. } | Operation::PersonalizeAccounts { .. }, _)
            | (_, Reply::Accounts(_)) => {
                bail!("unexpected filesystem response kind")
            }
            (_, Reply::Done) => Ok(()),
        }
    }
}

fn validate_applied(accounts: &[Account], applied: &Applied) -> Result<()> {
    let mut expected: Vec<_> = accounts.iter().map(|a| a.name.clone()).collect();
    expected.sort();
    if applied.policy != crate::host::accounts::POLICY
        || applied.active != expected
        || applied.homes_created.iter().any(|n| !expected.contains(n))
        || applied.locked.iter().any(|n| {
            !crate::host::accounts::valid_name(n)
                || crate::host::accounts::is_reserved(n)
                || expected.contains(n)
        })
    {
        bail!("invalid filesystem account response");
    }
    Ok(())
}

pub fn valid_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
