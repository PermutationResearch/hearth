//! Billing records and statements (Cloud). Usage is metered once a minute
//! into `usage_samples` (migration 31); a statement prices one team's month:
//! compute (vCPU-hours) and memory (GiB-hours) while running, disk (GiB-months)
//! while the machine exists, and model calls from the model ledger at the
//! prices the ledger recorded (a call recorded at zero or without a price is
//! counted as unpriced, as the usage page does). No invoice is sent and no payment is taken.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::db::GenericClient;
use crate::{Error, Result};

/// `[billing]` in the control plane's config. Prices are in millionths of
/// `currency`; zero means not priced (quantities are still reported).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Prices {
    pub currency: String,
    pub vcpu_hour_micros: u64,
    pub mem_gib_hour_micros: u64,
    pub disk_gib_month_micros: u64,
}

impl Default for Prices {
    fn default() -> Self {
        Prices {
            currency: "USD".into(),
            vcpu_hour_micros: 0,
            mem_gib_hour_micros: 0,
            disk_gib_month_micros: 0,
        }
    }
}

/// Record what every machine holds this minute. Idempotent within a minute,
/// whichever instance runs it. Returns the rows written.
pub async fn sample(client: &impl GenericClient, assumed_disk_gib: u32) -> Result<u64> {
    Ok(client
        .execute(
            "INSERT INTO usage_samples (machine_id, team_id, minute, running, vcpus, mem_mib, disk_gib)
             SELECT id, team_id, date_trunc('minute', clock_timestamp()), state = 'running',
                    vcpus, mem_mib, coalesce(disk_gib, $1)
               FROM machines WHERE state IN ('running', 'stopped')
             ON CONFLICT DO NOTHING",
            &[&i32::try_from(assumed_disk_gib).unwrap_or(i32::MAX)],
        )
        .await?)
}

/// A month as `YYYY-MM`, UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Month {
    pub year: i32,
    pub month: u32,
}

impl std::str::FromStr for Month {
    type Err = Error;
    fn from_str(s: &str) -> Result<Month> {
        let bad = || Error::Invalid(format!("month {s:?} is not YYYY-MM"));
        let (y, m) = s.split_once('-').ok_or_else(bad)?;
        let year: i32 = y.parse().map_err(|_| bad())?;
        let month: u32 = m.parse().map_err(|_| bad())?;
        if y.len() != 4
            || m.len() != 2
            || !(2000..=2999).contains(&year)
            || !(1..=12).contains(&month)
        {
            return Err(bad());
        }
        Ok(Month { year, month })
    }
}

impl std::fmt::Display for Month {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}", self.year, self.month)
    }
}

/// Quantities metered for one team and month.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metered {
    pub machines: i64,
    pub running_minutes: i64,
    pub vcpu_minutes: i64,
    pub mem_mib_minutes: i64,
    pub disk_gib_minutes: i64,
    pub minutes_in_month: i64,
    pub model_calls: i64,
    pub model_micros: i64,
    pub unpriced_model_calls: i64,
}

/// One priced line; `amount_micros = round(quantity × unit price)`.
pub fn lines(metered: &Metered, prices: &Prices) -> Vec<Value> {
    let priced = |numerator: i128, denominator: i128, unit_micros: u64| -> i64 {
        if denominator == 0 {
            return 0;
        }
        let exact = numerator * i128::from(unit_micros);
        i64::try_from((exact + denominator / 2) / denominator).unwrap_or(i64::MAX)
    };
    let hours = |minutes: i64| minutes as f64 / 60.0;
    vec![
        json!({
            "item": "compute",
            "unit": "vCPU-hour",
            "quantity": hours(metered.vcpu_minutes),
            "unit_price_micros": prices.vcpu_hour_micros,
            "amount_micros": priced(i128::from(metered.vcpu_minutes), 60, prices.vcpu_hour_micros),
        }),
        json!({
            "item": "memory",
            "unit": "GiB-hour",
            "quantity": metered.mem_mib_minutes as f64 / 1024.0 / 60.0,
            "unit_price_micros": prices.mem_gib_hour_micros,
            "amount_micros": priced(i128::from(metered.mem_mib_minutes), 1024 * 60, prices.mem_gib_hour_micros),
        }),
        json!({
            "item": "disk",
            "unit": "GiB-month",
            "quantity": if metered.minutes_in_month == 0 { 0.0 } else {
                metered.disk_gib_minutes as f64 / metered.minutes_in_month as f64
            },
            "unit_price_micros": prices.disk_gib_month_micros,
            "amount_micros": priced(
                i128::from(metered.disk_gib_minutes),
                i128::from(metered.minutes_in_month),
                prices.disk_gib_month_micros,
            ),
        }),
        json!({
            "item": "models",
            "unit": "call",
            "quantity": metered.model_calls,
            "unpriced_calls": metered.unpriced_model_calls,
            "amount_micros": metered.model_micros,
        }),
    ]
}

/// Measure one team's month from the samples and the model ledger.
pub async fn meter(client: &impl GenericClient, team: Uuid, month: Month) -> Result<Metered> {
    let (start, end) = (
        "make_timestamptz($2, $3, 1, 0, 0, 0, 'UTC')",
        "make_timestamptz($2, $3, 1, 0, 0, 0, 'UTC') + interval '1 month'",
    );
    let month_no = i32::try_from(month.month).unwrap_or(1);
    let usage = client
        .query_one(
            &format!(
                "SELECT count(DISTINCT machine_id), count(*) FILTER (WHERE running),
                        coalesce(sum(vcpus) FILTER (WHERE running), 0)::bigint,
                        coalesce(sum(mem_mib) FILTER (WHERE running), 0)::bigint,
                        coalesce(sum(disk_gib), 0)::bigint,
                        (extract(epoch FROM ({end}) - ({start})) / 60)::bigint
                   FROM usage_samples
                  WHERE team_id = $1 AND minute >= {start} AND minute < {end}"
            ),
            &[&team, &month.year, &month_no],
        )
        .await?;
    let models = client
        .query_one(
            &format!(
                "SELECT count(*), coalesce(sum(cost_micros), 0)::bigint,
                        count(*) FILTER (WHERE coalesce(cost_micros, 0) = 0)
                   FROM model_calls_accounted
                  WHERE team_id = $1 AND outcome IS NOT NULL
                    AND finished_at >= {start} AND finished_at < {end}"
            ),
            &[&team, &month.year, &month_no],
        )
        .await?;
    Ok(Metered {
        machines: usage.get(0),
        running_minutes: usage.get(1),
        vcpu_minutes: usage.get(2),
        mem_mib_minutes: usage.get(3),
        disk_gib_minutes: usage.get(4),
        minutes_in_month: usage.get(5),
        model_calls: models.get(0),
        model_micros: models.get(1),
        unpriced_model_calls: models.get(2),
    })
}

/// A team's priced statement for a month.
pub fn statement(team: &str, month: Month, metered: &Metered, prices: &Prices) -> Value {
    let lines = lines(metered, prices);
    let total: i64 = lines
        .iter()
        .filter_map(|l| l["amount_micros"].as_i64())
        .sum();
    json!({
        "team": team,
        "month": month.to_string(),
        "currency": prices.currency,
        "machines": metered.machines,
        "running_minutes": metered.running_minutes,
        "lines": lines,
        "total_micros": total,
        "notes": [
            "Compute and memory are metered per minute while a machine runs; disk per minute while it exists.",
            "Minutes when no control-plane instance was running are not metered.",
            "Model amounts are the prices recorded per call; calls recorded without a price (or at zero) are counted as unpriced, not as free.",
            "A statement, not an invoice: nothing is sent or charged.",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_are_strict() {
        assert_eq!(
            "2026-10".parse::<Month>().unwrap(),
            Month {
                year: 2026,
                month: 10
            }
        );
        for bad in ["2026-13", "2026-1", "26-10", "2026/10", "1999-12", ""] {
            assert!(bad.parse::<Month>().is_err(), "{bad}");
        }
    }

    #[test]
    fn amounts_are_exact_micros_rounded_once() {
        let prices = Prices {
            currency: "EUR".into(),
            vcpu_hour_micros: 12_000,      // 0.012 per vCPU-hour
            mem_gib_hour_micros: 3_000,    // 0.003 per GiB-hour
            disk_gib_month_micros: 80_000, // 0.08 per GiB-month
        };
        let metered = Metered {
            // 2 vCPUs for 90 minutes = 3 vCPU-hours.
            vcpu_minutes: 180,
            // 1.5 GiB for 90 minutes = 2.25 GiB-hours.
            mem_mib_minutes: 1536 * 90,
            // 10 GiB for half of a 30-day month.
            disk_gib_minutes: 10 * 21_600,
            minutes_in_month: 43_200,
            model_calls: 4,
            model_micros: 2_500,
            unpriced_model_calls: 1,
            ..Metered::default()
        };
        let lines = lines(&metered, &prices);
        let amount = |i: usize| lines[i]["amount_micros"].as_i64().unwrap();
        assert_eq!(amount(0), 36_000);
        assert_eq!(amount(1), 6_750);
        assert_eq!(amount(2), 400_000);
        assert_eq!(amount(3), 2_500);
        assert_eq!(lines[3]["unpriced_calls"], 1);
        let s = statement("acme", "2026-10".parse().unwrap(), &metered, &prices);
        assert_eq!(s["total_micros"], 36_000 + 6_750 + 400_000 + 2_500);
        assert_eq!(s["currency"], "EUR");
    }
}
