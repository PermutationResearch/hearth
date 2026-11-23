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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelConfig, Models};
    use proptest::prelude::*;
    use serde_json::json;
    use std::sync::Arc;

    const MAX_OUTPUT: u32 = 8192;

    /// A key file for the models below: an Anthropic model is not
    /// configured without one. Nothing is ever sent with it.
    fn key_file() -> std::path::PathBuf {
        static KEY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        KEY.get_or_init(|| {
            let path = std::env::temp_dir()
                .join(format!("hearth-pricing-test-key-{}", std::process::id()));
            std::fs::write(&path, "not-a-key\n").expect("a key file");
            path
        })
        .clone()
    }

    /// A model with these prices (input, output, cache read, cache write,
    /// USD per million tokens) and this window, when such a model can be
    /// configured at all.
    fn model(kind: ModelKind, prices: [f64; 4], window: Option<u64>) -> Option<Arc<Model>> {
        let config = ModelConfig {
            name: "priced".into(),
            kind,
            base_url: "http://127.0.0.1:9/v1".into(),
            model: "priced".into(),
            key_file: Some(key_file()),
            input_usd_per_mtok: prices[0],
            output_usd_per_mtok: prices[1],
            cache_read_usd_per_mtok: prices[2],
            cache_write_usd_per_mtok: prices[3],
            context_window_tokens: window,
            max_output_tokens: MAX_OUTPUT,
            timeout_secs: 30,
            prompt_cache: None,
        };
        Models::from_config(&[config], None, None)
            .ok()?
            .get("priced")
    }

    fn kind() -> impl Strategy<Value = ModelKind> {
        prop_oneof![
            Just(ModelKind::Anthropic),
            Just(ModelKind::OpenaiCompatible),
            Just(ModelKind::OpenaiResponses),
        ]
    }

    fn prices() -> impl Strategy<Value = [f64; 4]> {
        proptest::array::uniform4(prop_oneof![Just(0.0), 0.0f64..500.0])
    }

    proptest! {
        /// The hold is the most a call can cost: whatever the provider then
        /// reports, within the window the operator pinned, costs no more.
        /// So a budget checked against holds is never overspent by a
        /// settlement.
        #[test]
        fn a_hold_covers_every_usage_the_window_can_carry(
            kind in kind(),
            prices in prices(),
            window in 1u64..=2_000_000,
            drawn in proptest::array::uniform4(any::<u64>()),
        ) {
            let model = model(kind, prices, Some(window)).expect("a model with plain prices");
            let Ok(held) = reservation(&model, &json!({})) else {
                // Nothing can be held for a model with no price at all.
                prop_assert!(prices.iter().all(|price| *price == 0.0));
                return Ok(());
            };
            // Tokens that fit the window, counted as this API counts them:
            // Anthropic reports cached input apart from input, the others
            // inside it.
            let input = drawn[0] % (window + 1);
            let output = drawn[1] % (window - input + 1);
            let (read, write) = if kind == ModelKind::Anthropic {
                let read = drawn[2] % (window - input - output + 1);
                (read, drawn[3] % (window - input - output - read + 1))
            } else {
                let read = drawn[2] % (input + 1);
                (read, drawn[3] % (input - read + 1))
            };
            let reported = ProviderUsage {
                input_tokens: Some(input),
                output_tokens: Some(output),
                cached_input_tokens: Some(read),
                cache_creation_input_tokens: Some(write),
                ..ProviderUsage::default()
            };
            let usage = measured(&model, Some(reported)).expect("usage inside the window");
            prop_assert!(usage.total_tokens as u64 <= window);
            if let Some(cost) = usage.cost_micros {
                prop_assert!(cost <= held, "{cost} micros measured against {held} held");
            }
        }

        /// A price that is not a plain amount, or a window that is missing
        /// or absurd, refuses the call: nothing is held on a guess.
        #[test]
        fn a_hold_is_refused_rather_than_guessed(
            kind in kind(),
            prices in prices(),
            bad_price in proptest::option::of((
                0usize..4,
                prop_oneof![Just(f64::NAN), Just(f64::INFINITY), Just(-0.5), Just(1e10)],
            )),
            window in prop_oneof![Just(None), Just(Some(0)), Just(Some(1_000_000_001u64)), (1u64..=2_000_000).prop_map(Some)],
        ) {
            let mut prices = prices;
            if let Some((at, price)) = bad_price {
                prices[at] = price;
            }
            let plain = bad_price.is_none()
                && window.is_some_and(|window| (1..=1_000_000_000).contains(&window))
                && prices.iter().any(|price| *price > 0.0);
            // A model that cannot even be configured is refused earlier.
            if let Some(model) = model(kind, prices, window) {
                prop_assert_eq!(reservation(&model, &json!({})).is_ok(), plain);
            }
        }

        /// The output limit a request names is checked, and never shrinks
        /// the hold: the window is what was pinned, not the request.
        #[test]
        fn a_requests_output_limit_never_shrinks_the_hold(
            kind in kind(),
            limit in prop_oneof![Just(0u64), 1u64..=u64::from(MAX_OUTPUT), u64::from(MAX_OUTPUT) + 1..1_000_000],
        ) {
            let model = model(kind, [3.0, 15.0, 0.3, 3.75], Some(200_000)).expect("a plain model");
            let field = if kind == ModelKind::Anthropic { "max_tokens" } else { "max_output_tokens" };
            let unlimited = reservation(&model, &json!({})).expect("a hold");
            let limited = reservation(&model, &json!({field: limit}));
            if limit == 0 || limit > u64::from(MAX_OUTPUT) {
                prop_assert_eq!(limited, Err(StatusCode::BAD_REQUEST));
            } else {
                prop_assert_eq!(limited, Ok(unlimited));
            }
        }
    }
}
