use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::{Result, bail};

/// Each machine owns one /30 out of 172.30.0.0/16: `.1` is the host end of its
/// TAP device and `.2` is the guest. The guest MAC encodes the guest IP as
/// `06:00:<ip bytes>`, which the guest's `fcnet-setup.sh` turns back into its
/// address, so no DHCP server is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Slot(pub u16);

pub const MAX_SLOT: u16 = 16_383;
const SUBNET_BASE: u32 = u32::from_be_bytes([172, 30, 0, 0]);

impl Slot {
    fn base(self) -> u32 {
        SUBNET_BASE + u32::from(self.0) * 4
    }

    pub fn host_ip(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base() + 1)
    }

    pub fn guest_ip(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base() + 2)
    }

    pub fn mac(self) -> String {
        let [a, b, c, d] = self.guest_ip().octets();
        format!("06:00:{a:02x}:{b:02x}:{c:02x}:{d:02x}")
    }

    pub fn tap(self) -> String {
        format!("hth{}", self.0)
    }
}

/// Lowest free slot. Slot 0 is never handed out so the subnet's first /30 stays
/// free for the host itself.
pub fn allocate(used: impl IntoIterator<Item = Slot>) -> Result<Slot> {
    let used: BTreeSet<u16> = used.into_iter().map(|s| s.0).collect();
    match (1..=MAX_SLOT).find(|n| !used.contains(n)) {
        Some(n) => Ok(Slot(n)),
        None => bail!("no free network slots: {MAX_SLOT} machines already exist on this host"),
    }
}
