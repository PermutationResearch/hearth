use super::*;
use crate::models::{Model, ModelKind, Usage};
use hearth_agent_transport::ProviderUsage;
use serde_json::Value;

fn rates(model: &Model) -> Option<(f64, f64)> {
    let config = &model.config;
    let prices = [
        config.input_usd_per_mtok,
        config.output_usd_per_mtok,
        config.cache_read_usd_per_mtok,
        config.cache_write_usd_per_mtok,
    ];
    if prices
        .iter()
        .any(|price| !price.is_finite() || *price < 0.0 || *price > 1e9)
    {
        return None;
    }
    Some((prices[0].max(prices[2]).max(prices[3]), prices[1]))
}
/// Funding is conditional on the operator's pinned upstream contract: capacity
/// bounds ALL billable input/output/cache tokens, and configured rates cover
/// every token category. This is not a tokenizer-derived or universal vendor
/// guarantee; unknown non-token fees remain unqualified. Hold the full envelope
/// even when an unchanged native request omits an explicit output limit.
pub(crate) fn reservation(model: &Model, value: &Value) -> std::result::Result<i64, StatusCode> {
    let (input_price, output_price) = rates(model).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let capacity = model
        .config
        .context_window_tokens
        .filter(|capacity| (1..=1_000_000_000).contains(capacity))
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let field = if model.config.kind == ModelKind::Anthropic {
        "max_tokens"
    } else {
        "max_output_tokens"
    };
    if let Some(value) = value.get(field) {
        let maximum = value.as_u64().ok_or(StatusCode::BAD_REQUEST)?;
        if maximum == 0 || maximum > u64::from(model.config.max_output_tokens) {
            return Err(StatusCode::BAD_REQUEST);
        }
    }
    // A local output default does not constrain an unchanged upstream request.
    // Approximate byte/token counts therefore never authorize a smaller hold.
    let cost = (capacity as f64 * input_price.max(output_price)).ceil();
    if !cost.is_finite() || cost <= 0.0 || cost >= i64::MAX as f64 {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok(cost as i64)
}
pub(super) fn measured(model: &Model, reported: Option<ProviderUsage>) -> Option<Usage> {
    let reported = reported?;
    rates(model)?;
    let input = reported.input_tokens?;
    let output = reported.output_tokens?;
    let read = reported.cached_input_tokens.unwrap_or(0);
    let write = reported.cache_creation_input_tokens.unwrap_or(0);
    let total = if model.config.kind == ModelKind::Anthropic {
        input
            .checked_add(read)?
            .checked_add(write)?
            .checked_add(output)?
    } else {
        if read.checked_add(write)? > input {
            return None;
        }
        input.checked_add(output)?
    };
    if total > i64::MAX as u64 {
        return None;
    }
    let uncached = if model.config.kind == ModelKind::Anthropic {
        input
    } else {
        input.checked_sub(read.checked_add(write)?)?
    };
    let c = &model.config;
    let cost = uncached as f64 * c.input_usd_per_mtok
        + output as f64 * c.output_usd_per_mtok
        + read as f64 * c.cache_read_usd_per_mtok
        + write as f64 * c.cache_write_usd_per_mtok;
    if !cost.is_finite() || cost < 0.0 || cost.round() >= i64::MAX as f64 {
        return None;
    }
    model.usage(Some(&reported)).ok()
}
