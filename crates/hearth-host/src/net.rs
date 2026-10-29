use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::{Result, bail};

/// Each machine owns one /30 out of 172.30.0.0/16: `.1` is the host end of its
/// TAP device and `.2` is the guest. The guest MAC encodes the guest IP as
/// `06:00:<ip bytes>`, which the guest's `fcnet-setup.sh` turns back into its
/// address, so no DHCP server is needed.
/// Only machine slots in `1..=MAX_SLOT` can be constructed or deserialized.
///
/// ```compile_fail
/// use hearth_host::net::Slot;
/// let reserved = Slot(0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Slot(u16);

/// Highest machine slot; slot zero is reserved for the host.
pub const MAX_SLOT: u16 = 16_383;
const SUBNET_BASE: u32 = u32::from_be_bytes([172, 30, 0, 0]);

impl TryFrom<u16> for Slot {
    type Error = crate::Error;

    fn try_from(value: u16) -> Result<Self> {
        if !(1..=MAX_SLOT).contains(&value) {
            bail!("network slot must be in 1..={MAX_SLOT}, got {value}");
        }
        Ok(Self(value))
    }
}

impl From<Slot> for u16 {
    fn from(slot: Slot) -> Self {
        slot.0
    }
}

impl Slot {
    /// The validated numeric slot in `1..=MAX_SLOT`.
    pub const fn get(self) -> u16 {
        self.0
    }

    fn base(self) -> u32 {
        SUBNET_BASE + u32::from(self.0) * 4
    }

    /// Host-side address of this slot's `/30` subnet.
    pub fn host_ip(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base() + 1)
    }

    /// Guest-side address of this slot's `/30` subnet.
    pub fn guest_ip(self) -> Ipv4Addr {
        Ipv4Addr::from(self.base() + 2)
    }

    /// Guest MAC address encoding the guest IPv4 address.
    pub fn mac(self) -> String {
        let [a, b, c, d] = self.guest_ip().octets();
        format!("06:00:{a:02x}:{b:02x}:{c:02x}:{d:02x}")
    }

    /// Host TAP device name for this slot.
    pub fn tap(self) -> String {
        format!("hth{}", self.0)
    }
}

/// Lowest free slot. Slot 0 is never handed out so the subnet's first /30 stays
/// free for the host itself. Returns an error when every machine slot is used.
pub fn allocate(used: impl IntoIterator<Item = Slot>) -> Result<Slot> {
    let used: BTreeSet<u16> = used.into_iter().map(|s| s.0).collect();
    match (1..=MAX_SLOT).find(|n| !used.contains(n)) {
        Some(n) => Slot::try_from(n),
        None => bail!("no free network slots: {MAX_SLOT} machines already exist on this host"),
    }
}
