//! Exact asset amounts without floating point or implicit currency conversion.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Error, Result};

/// Atomic units bounded by the PostgreSQL ledger's signed integer columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AtomicAmount(i64);

impl AtomicAmount {
    /// Parses canonical, unsigned decimal atomic units, including zero.
    ///
    /// # Errors
    /// Rejects signs, leading zeroes, fractional amounts and ledger overflow.
    pub fn parse(value: &str) -> Result<Self> {
        if value.is_empty()
            || (value.len() > 1 && value.starts_with('0'))
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(Error::Invalid(
                "amount must be canonical atomic units".into(),
            ));
        }
        value
            .parse::<i64>()
            .map(Self)
            .map_err(|_| Error::Invalid("amount exceeds the commerce ledger range".into()))
    }

    /// Returns the exact amount for parameterized ledger queries.
    pub fn units(self) -> i64 {
        self.0
    }
}

impl Serialize for AtomicAmount {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for AtomicAmount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// Adds a basis-point markup and fixed fee, rounding the markup up once.
///
/// # Errors
/// Rejects a resulting retail amount that exceeds the ledger range.
pub fn retail_price(
    upstream: AtomicAmount,
    markup_bps: u32,
    fee: AtomicAmount,
) -> Result<AtomicAmount> {
    const BASIS_POINTS: i128 = 10_000;
    let upstream = i128::from(upstream.0);
    let markup = (upstream * i128::from(markup_bps) + BASIS_POINTS - 1) / BASIS_POINTS;
    i64::try_from(upstream + markup + i128::from(fee.0))
        .map(AtomicAmount)
        .map_err(|_| Error::Invalid("retail price exceeds the commerce ledger range".into()))
}
