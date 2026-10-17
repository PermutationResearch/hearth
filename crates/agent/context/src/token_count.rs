//! Token counting: the one interface every Company OS token estimate goes
//! through.
//!
//! Three backends, chosen per model route by the caller (the monolith's
//! `llm::token_counting` registry):
//!
//! 1. [`HfTokenizerCounter`] (feature `hf-tokenizers`): exact counts from the
//!    model's own `tokenizer.json`, for open-weight models.
//! 2. [`CalibratedTokenCounter`]: a bytes-per-token ratio learned from the
//!    prompt token counts providers already report in `usage`. Hosted models
//!    (Anthropic, OpenAI, Gemini) do not publish their tokenizers, so this is
//!    the most accurate local count available for them without an extra
//!    `count_tokens` round-trip per estimate.
//! 3. [`ApproxTokenCounter`]: the bytes ÷ 4 ceiling every estimator in the
//!    repository used to hand-roll. It is the fallback, and the counter used
//!    wherever no model route is known (memory chunks, tool-output receipts).

use std::fmt;
use std::sync::Mutex;

use serde::Serialize;

/// Bytes per token assumed when nothing better is known.
pub const APPROX_BYTES_PER_TOKEN: usize = 4;

/// The bytes ÷ 4 ceiling: `0 → 0`, `1..=4 → 1`, `5 → 2`.
pub const fn approx_tokens(bytes: usize) -> usize {
    bytes.saturating_add(APPROX_BYTES_PER_TOKEN - 1) / APPROX_BYTES_PER_TOKEN
}

/// [`approx_tokens`] of a string's UTF-8 length.
pub fn approx_text_tokens(text: &str) -> usize {
    approx_tokens(text.len())
}

/// Where a token count came from, for receipts and diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum TokenCountSource {
    /// Bytes ÷ 4.
    Approximate,
    /// Bytes ÷ a ratio learned from provider-reported prompt tokens.
    ProviderCalibrated {
        samples: u64,
        /// Learned bytes per token, in thousandths (4000 = 4.0).
        milli_bytes_per_token: u64,
    },
    /// The model's own tokenizer.
    Tokenizer { name: String },
}

/// Counts tokens for one model route.
pub trait TokenCounter: Send + Sync + fmt::Debug {
    /// Tokens for model-visible text.
    fn count_text(&self, text: &str) -> usize;

    /// Tokens for serialized material that has no text to tokenize: JSON
    /// envelopes and the image/encrypted-payload byte estimates.
    fn count_bytes(&self, bytes: usize) -> usize {
        approx_tokens(bytes)
    }

    /// True when [`Self::count_text`] depends only on the text's byte length,
    /// so a whole serialized transcript item can be charged by its length.
    fn is_length_proportional(&self) -> bool {
        false
    }

    fn source(&self) -> TokenCountSource;
}

/// The bytes ÷ 4 fallback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApproxTokenCounter;

impl TokenCounter for ApproxTokenCounter {
    fn count_text(&self, text: &str) -> usize {
        approx_text_tokens(text)
    }

    fn is_length_proportional(&self) -> bool {
        true
    }

    fn source(&self) -> TokenCountSource {
        TokenCountSource::Approximate
    }
}

/// Observations needed before a learned ratio replaces bytes ÷ 4.
pub const CALIBRATION_MIN_SAMPLES: u64 = 3;
/// Observations smaller than this are dominated by fixed per-request
/// overhead (chat template, role markers) and are ignored.
pub const CALIBRATION_MIN_PROMPT_BYTES: usize = 256;
/// Learned ratios are clamped to this range so one malformed `usage`
/// object cannot make every later budget absurd.
pub const CALIBRATION_MIN_BYTES_PER_TOKEN: f64 = 1.0;
pub const CALIBRATION_MAX_BYTES_PER_TOKEN: f64 = 12.0;
/// Weight of the newest observation in the moving average.
const CALIBRATION_SMOOTHING: f64 = 0.2;

#[derive(Clone, Copy, Debug)]
struct Calibration {
    bytes_per_token: f64,
    samples: u64,
}

/// Bytes ÷ a ratio learned from provider-reported prompt tokens.
///
/// Counts exactly like [`ApproxTokenCounter`] until
/// [`CALIBRATION_MIN_SAMPLES`] observations have been recorded.
#[derive(Debug)]
pub struct CalibratedTokenCounter {
    state: Mutex<Calibration>,
}

impl Default for CalibratedTokenCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl CalibratedTokenCounter {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(Calibration {
                bytes_per_token: APPROX_BYTES_PER_TOKEN as f64,
                samples: 0,
            }),
        }
    }

    /// Records one provider response: `prompt_bytes` of material this
    /// process measured were billed as `reported_prompt_tokens`. Returns
    /// whether the observation was used.
    pub fn observe(&self, prompt_bytes: usize, reported_prompt_tokens: u64) -> bool {
        if reported_prompt_tokens == 0 || prompt_bytes < CALIBRATION_MIN_PROMPT_BYTES {
            return false;
        }
        let observed = (prompt_bytes as f64 / reported_prompt_tokens as f64).clamp(
            CALIBRATION_MIN_BYTES_PER_TOKEN,
            CALIBRATION_MAX_BYTES_PER_TOKEN,
        );
        let mut state = self.lock();
        state.bytes_per_token = if state.samples == 0 {
            observed
        } else {
            state.bytes_per_token + CALIBRATION_SMOOTHING * (observed - state.bytes_per_token)
        };
        state.samples = state.samples.saturating_add(1);
        true
    }

    /// The ratio counts currently use: bytes ÷ 4 until calibrated.
    pub fn effective_bytes_per_token(&self) -> f64 {
        let state = *self.lock();
        if state.samples < CALIBRATION_MIN_SAMPLES {
            APPROX_BYTES_PER_TOKEN as f64
        } else {
            state.bytes_per_token
        }
    }

    pub fn samples(&self) -> u64 {
        self.lock().samples
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Calibration> {
        // A poisoned lock only means a panic elsewhere mid-update; the
        // stored ratio is always a finite clamped value.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl TokenCounter for CalibratedTokenCounter {
    fn count_text(&self, text: &str) -> usize {
        self.count_bytes(text.len())
    }

    fn count_bytes(&self, bytes: usize) -> usize {
        (bytes as f64 / self.effective_bytes_per_token()).ceil() as usize
    }

    fn is_length_proportional(&self) -> bool {
        true
    }

    fn source(&self) -> TokenCountSource {
        let state = *self.lock();
        if state.samples < CALIBRATION_MIN_SAMPLES {
            TokenCountSource::Approximate
        } else {
            TokenCountSource::ProviderCalibrated {
                samples: state.samples,
                milli_bytes_per_token: (state.bytes_per_token * 1000.0).round() as u64,
            }
        }
    }
}

/// A `tokenizer.json` failed to load.
#[derive(Debug, thiserror::Error)]
#[error("tokenizer `{name}` could not be loaded: {detail}")]
pub struct TokenizerLoadError {
    pub name: String,
    pub detail: String,
}

/// Exact counts from a Hugging Face `tokenizer.json`.
#[cfg(feature = "hf-tokenizers")]
pub struct HfTokenizerCounter {
    name: String,
    tokenizer: tokenizers::Tokenizer,
}

#[cfg(feature = "hf-tokenizers")]
impl HfTokenizerCounter {
    pub fn from_file(
        path: impl AsRef<std::path::Path>,
        name: impl Into<String>,
    ) -> Result<Self, TokenizerLoadError> {
        let name = name.into();
        tokenizers::Tokenizer::from_file(path)
            .map(|tokenizer| Self {
                name: name.clone(),
                tokenizer,
            })
            .map_err(|error| TokenizerLoadError {
                name,
                detail: error.to_string(),
            })
    }

    pub fn from_json(json: &str, name: impl Into<String>) -> Result<Self, TokenizerLoadError> {
        let name = name.into();
        json.parse::<tokenizers::Tokenizer>()
            .map(|tokenizer| Self {
                name: name.clone(),
                tokenizer,
            })
            .map_err(|error| TokenizerLoadError {
                name,
                detail: error.to_string(),
            })
    }
}

#[cfg(feature = "hf-tokenizers")]
impl fmt::Debug for HfTokenizerCounter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HfTokenizerCounter")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "hf-tokenizers")]
impl TokenCounter for HfTokenizerCounter {
    fn count_text(&self, text: &str) -> usize {
        // Special tokens belong to the chat template, not the text.
        self.tokenizer
            .encode_fast(text, false)
            .map_or_else(|_| approx_text_tokens(text), |encoding| encoding.len())
    }

    fn source(&self) -> TokenCountSource {
        TokenCountSource::Tokenizer {
            name: self.name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approx_tokens_is_a_byte_ceiling() {
        assert_eq!(approx_tokens(0), 0);
        assert_eq!(approx_tokens(1), 1);
        assert_eq!(approx_tokens(4), 1);
        assert_eq!(approx_tokens(5), 2);
        // Bytes, not chars: three 3-byte chars are 9 bytes.
        assert_eq!(approx_text_tokens("家家家"), 3);
    }

    #[test]
    fn calibrated_counter_matches_approx_until_enough_samples() {
        let counter = CalibratedTokenCounter::new();
        let text = "x".repeat(1_000);
        assert!(counter.observe(1_000, 500));
        assert!(counter.observe(1_000, 500));
        assert_eq!(counter.count_text(&text), approx_text_tokens(&text));
        assert_eq!(counter.source(), TokenCountSource::Approximate);

        assert!(counter.observe(1_000, 500));
        assert_eq!(
            counter.count_text(&text),
            500,
            "2 bytes/token after calibration"
        );
        assert_eq!(
            counter.source(),
            TokenCountSource::ProviderCalibrated {
                samples: 3,
                milli_bytes_per_token: 2_000
            }
        );
    }

    #[test]
    fn calibration_ignores_tiny_or_empty_observations_and_clamps_outliers() {
        let counter = CalibratedTokenCounter::new();
        assert!(!counter.observe(10, 5), "below the minimum prompt size");
        assert!(!counter.observe(10_000, 0), "no reported tokens");
        for _ in 0..CALIBRATION_MIN_SAMPLES {
            assert!(counter.observe(1_000_000, 1));
        }
        assert_eq!(
            counter.effective_bytes_per_token(),
            CALIBRATION_MAX_BYTES_PER_TOKEN
        );
    }

    #[test]
    fn calibration_moves_toward_new_observations() {
        let counter = CalibratedTokenCounter::new();
        for _ in 0..CALIBRATION_MIN_SAMPLES {
            counter.observe(4_000, 1_000);
        }
        counter.observe(2_000, 1_000);
        let ratio = counter.effective_bytes_per_token();
        assert!(
            (3.0..4.0).contains(&ratio),
            "one 2.0 observation pulls 4.0 down but not all the way: {ratio}"
        );
    }

    #[cfg(feature = "hf-tokenizers")]
    #[test]
    fn hf_tokenizer_counts_word_level_tokens() {
        let json = r#"{
            "version": "1.0",
            "truncation": null,
            "padding": null,
            "added_tokens": [],
            "normalizer": null,
            "pre_tokenizer": {"type": "Whitespace"},
            "post_processor": null,
            "decoder": null,
            "model": {
                "type": "WordLevel",
                "vocab": {"[UNK]": 0, "hello": 1, "world": 2},
                "unk_token": "[UNK]"
            }
        }"#;
        let counter = HfTokenizerCounter::from_json(json, "fixture-wordlevel").unwrap();
        // 23 bytes would be 6 approximate tokens; the tokenizer sees 4 words.
        assert_eq!(counter.count_text("hello world hello there"), 4);
        assert_eq!(counter.count_text("hello"), 1);
        assert!(!counter.is_length_proportional());
        assert_eq!(
            counter.source(),
            TokenCountSource::Tokenizer {
                name: "fixture-wordlevel".into()
            }
        );
    }

    #[cfg(feature = "hf-tokenizers")]
    #[test]
    fn hf_tokenizer_rejects_malformed_json() {
        let error = HfTokenizerCounter::from_json("{not json", "broken").unwrap_err();
        assert_eq!(error.name, "broken");
    }
}
