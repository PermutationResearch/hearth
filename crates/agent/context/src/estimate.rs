//! Token estimation and receipted truncation primitives.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex/src/model/compaction.rs`, pinned
//! at commit `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - Estimates operate on this crate's [`TranscriptItem`] model, not the
//!   OpenAI Responses `ResponseItem` wire type.
//! - The native image-decoding path (`image` crate + SHA-1 LRU cache) for
//!   `detail: original` estimates is NOT ported; every base64 image uses the
//!   conservative resized-image estimate. Decoding untrusted image bytes in
//!   process is an attack surface Company OS does not need for an estimate.
//! - WASM variants are dropped.
//!
//! Ported unchanged: bytes/4 ceiling token approximation, char-boundary-safe
//! middle truncation with the explicit `…N tokens truncated…` receipt, the
//! resized-image byte estimate (7 373), and the encrypted-output 9/16
//! adjustment.

pub(crate) use crate::token_count::{approx_tokens, APPROX_BYTES_PER_TOKEN};
use crate::token_count::{ApproxTokenCounter, TokenCounter};
use crate::transcript::{MessageRole, OutputPart, TranscriptItem};

/// Serialized-byte estimate for an image after provider-side resizing.
pub(crate) const RESIZED_IMAGE_BYTES_ESTIMATE: usize = 7_373;

/// Middle truncation to a token budget, preserving head and tail around an
/// explicit truncation receipt. Never splits a UTF-8 character.
pub fn truncate_middle_with_token_budget(text: &str, max_tokens: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let max_bytes = max_tokens.saturating_mul(APPROX_BYTES_PER_TOKEN);
    if max_tokens > 0 && text.len() <= max_bytes {
        return text.to_owned();
    }
    if max_bytes == 0 {
        return format!("…{} tokens truncated…", approx_tokens(text.len()));
    }
    let left_budget = max_bytes / 2;
    let right_budget = max_bytes - left_budget;
    let prefix_end = floor_char_boundary(text, left_budget);
    let suffix_start =
        ceil_char_boundary(text, text.len().saturating_sub(right_budget)).max(prefix_end);
    let removed = approx_tokens(text.len().saturating_sub(max_bytes));
    format!(
        "{}…{removed} tokens truncated…{}",
        &text[..prefix_end],
        &text[suffix_start..]
    )
}

fn floor_char_boundary(text: &str, target: usize) -> usize {
    let mut boundary = target.min(text.len());
    while !text.is_char_boundary(boundary) {
        boundary = boundary.saturating_sub(1);
    }
    boundary
}

fn ceil_char_boundary(text: &str, target: usize) -> usize {
    let mut boundary = target.min(text.len());
    while !text.is_char_boundary(boundary) {
        boundary = boundary.saturating_add(1);
    }
    boundary
}

/// Estimated model-visible tokens for one transcript item (bytes ÷ 4).
pub fn estimate_item_tokens(item: &TranscriptItem) -> u64 {
    estimate_item_tokens_with(&ApproxTokenCounter, item)
}

/// Model-visible tokens for one transcript item under `counter`.
///
/// A length-proportional counter charges the whole serialized item by its
/// adjusted length. A tokenizer counts the item's text fields and charges
/// the rest (JSON envelope, escapes, image and encrypted estimates) through
/// [`TokenCounter::count_bytes`].
pub fn estimate_item_tokens_with(counter: &dyn TokenCounter, item: &TranscriptItem) -> u64 {
    let visible = model_visible_len(item);
    let tokens = if counter.is_length_proportional() {
        counter.count_bytes(visible)
    } else {
        let (text_tokens, text_bytes) =
            model_visible_texts(item).fold((0usize, 0usize), |(tokens, bytes), text| {
                (
                    tokens.saturating_add(counter.count_text(text)),
                    bytes.saturating_add(text.len()),
                )
            });
        text_tokens.saturating_add(counter.count_bytes(visible.saturating_sub(text_bytes)))
    };
    u64::try_from(tokens).unwrap_or(u64::MAX)
}

/// The text fields of an item that a tokenizer should see.
fn model_visible_texts(item: &TranscriptItem) -> Box<dyn Iterator<Item = &str> + '_> {
    match item {
        TranscriptItem::Message {
            content, reasoning, ..
        } => Box::new(
            std::iter::once(content.as_str()).chain(reasoning.iter().map(|r| r.content.as_str())),
        ),
        TranscriptItem::ToolCall {
            name, arguments, ..
        } => Box::new([name.as_str(), arguments.as_str()].into_iter()),
        TranscriptItem::ToolOutput { parts, .. } => {
            Box::new(parts.iter().filter_map(|part| match part {
                OutputPart::Text { text } => Some(text.as_str()),
                OutputPart::Image { .. } | OutputPart::Encrypted { .. } => None,
            }))
        }
        TranscriptItem::Compaction { summary } => Box::new(std::iter::once(summary.as_str())),
    }
}

/// Estimated model-visible serialized length, with the upstream adjustments:
/// base64 image payloads count as their post-resize estimate and encrypted
/// payloads count at 9/16 of their base64 length.
fn model_visible_len(item: &TranscriptItem) -> usize {
    let raw = serde_json::to_vec(item).map_or(0, |encoded| encoded.len());
    let (payload, replacement) = estimate_adjustments(item);
    raw.saturating_sub(payload).saturating_add(replacement)
}

fn estimate_adjustments(item: &TranscriptItem) -> (usize, usize) {
    let TranscriptItem::ToolOutput { parts, .. } = item else {
        return (0, 0);
    };
    parts.iter().fold(
        (0usize, 0usize),
        |(payload, replacement), part| match part {
            OutputPart::Image { data_url } => match base64_image_payload(data_url) {
                Some(image_payload) => (
                    payload.saturating_add(image_payload.len()),
                    replacement.saturating_add(RESIZED_IMAGE_BYTES_ESTIMATE),
                ),
                None => (payload, replacement),
            },
            OutputPart::Encrypted { payload: encrypted } => (
                payload.saturating_add(encrypted.len()),
                replacement.saturating_add(encrypted.len().saturating_mul(9).div_ceil(16)),
            ),
            OutputPart::Text { .. } => (payload, replacement),
        },
    )
}

/// Extracts the base64 payload of an `image/*` data URL, or `None` for
/// remote URLs and non-image payloads (those serialize at face value).
fn base64_image_payload(image_url: &str) -> Option<&str> {
    if !image_url
        .get(.."data:".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let (metadata, payload) = image_url.split_once(',')?;
    let mut metadata = metadata["data:".len()..].split(';');
    let mime = metadata.next().unwrap_or_default();
    let base64 = metadata.any(|part| part.eq_ignore_ascii_case("base64"));
    (mime
        .get(.."image/".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
        && base64)
        .then_some(payload)
}

/// Total estimated tokens for a slice of items (bytes ÷ 4).
pub fn estimate_items_tokens(items: &[TranscriptItem]) -> u64 {
    estimate_items_tokens_with(&ApproxTokenCounter, items)
}

/// Total tokens for a slice of items under `counter`.
pub fn estimate_items_tokens_with(counter: &dyn TokenCounter, items: &[TranscriptItem]) -> u64 {
    items
        .iter()
        .map(|item| estimate_item_tokens_with(counter, item))
        .fold(0, u64::saturating_add)
}

/// Text token count of a message item (images/other roles contribute zero).
pub(crate) fn message_text_token_count(counter: &dyn TokenCounter, item: &TranscriptItem) -> usize {
    let TranscriptItem::Message { content, .. } = item else {
        return 0;
    };
    counter.count_text(content)
}

/// True for items the model produced (assistant output, tool calls, or an
/// installed compaction summary) as opposed to caller-supplied input.
pub(crate) fn is_model_generated(item: &TranscriptItem) -> bool {
    match item {
        TranscriptItem::Message { role, .. } => *role == MessageRole::Assistant,
        TranscriptItem::ToolCall { .. } | TranscriptItem::Compaction { .. } => true,
        TranscriptItem::ToolOutput { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{MessageRole, OutputPart, TranscriptItem};

    #[test]
    fn default_estimate_is_bytes_over_four_of_the_serialized_item() {
        let item = TranscriptItem::user("x".repeat(1_000));
        let serialized = serde_json::to_vec(&item).unwrap().len();
        assert_eq!(
            estimate_item_tokens(&item),
            u64::try_from(serialized.div_ceil(4)).unwrap()
        );
        assert_eq!(
            estimate_item_tokens_with(&ApproxTokenCounter, &item),
            estimate_item_tokens(&item)
        );
    }

    /// Counts one token per whitespace-separated word, like a word-level
    /// tokenizer; envelope bytes still go through bytes ÷ 4.
    #[derive(Debug)]
    struct WordCounter;

    impl TokenCounter for WordCounter {
        fn count_text(&self, text: &str) -> usize {
            text.split_whitespace().count()
        }

        fn source(&self) -> crate::TokenCountSource {
            crate::TokenCountSource::Tokenizer {
                name: "words".into(),
            }
        }
    }

    #[test]
    fn tokenizer_counters_count_text_fields_and_charge_the_envelope_by_bytes() {
        let content = "alpha beta gamma ".repeat(100);
        let item = TranscriptItem::user(content.clone());
        let serialized = serde_json::to_vec(&item).unwrap().len();
        let envelope = serialized - content.len();
        assert_eq!(
            estimate_item_tokens_with(&WordCounter, &item),
            u64::try_from(300 + envelope.div_ceil(4)).unwrap()
        );
        // 17 bytes per 3 words: fewer tokens than bytes ÷ 4 would charge.
        assert!(estimate_item_tokens_with(&WordCounter, &item) < estimate_item_tokens(&item));
    }

    #[test]
    fn tokenizer_counters_still_use_the_resized_image_estimate() {
        let item = TranscriptItem::ToolOutput {
            call_id: "c".into(),
            parts: vec![
                OutputPart::Text {
                    text: "one two three".into(),
                },
                OutputPart::Image {
                    data_url: format!("data:image/png;base64,{}", "A".repeat(400_000)),
                },
            ],
        };
        let tokens = estimate_item_tokens_with(&WordCounter, &item);
        assert!((1_800..3_000).contains(&tokens), "{tokens}");
    }

    #[test]
    fn middle_truncation_keeps_head_tail_and_receipt() {
        let text = "a".repeat(100);
        let truncated = truncate_middle_with_token_budget(&text, 10);
        assert!(truncated.len() < text.len());
        assert!(truncated.contains("tokens truncated…"));
        assert!(truncated.starts_with("aaaa"));
        assert!(truncated.ends_with("aaaa"));
        // Within budget: returned verbatim.
        assert_eq!(truncate_middle_with_token_budget("short", 10), "short");
    }

    #[test]
    fn middle_truncation_never_splits_multibyte_chars() {
        let text = "家".repeat(200); // 3 bytes each
        let truncated = truncate_middle_with_token_budget(&text, 10);
        assert!(truncated.contains("tokens truncated…"));
        // Would panic on a bad boundary; also must remain valid UTF-8 slices.
        assert!(truncated
            .chars()
            .all(|c| c == '家' || "…0123456789 tokensruncated".contains(c)));
    }

    #[test]
    fn zero_budget_yields_receipt_only() {
        let out = truncate_middle_with_token_budget(&"x".repeat(40), 0);
        assert_eq!(out, "…10 tokens truncated…");
    }

    #[test]
    fn image_data_urls_are_estimated_at_resized_size() {
        let big_payload = "A".repeat(400_000);
        let with_image = TranscriptItem::ToolOutput {
            call_id: "c".into(),
            parts: vec![OutputPart::Image {
                data_url: format!("data:image/png;base64,{big_payload}"),
            }],
        };
        let tokens = estimate_item_tokens(&with_image);
        // The 400k payload must have collapsed to the ~7.4k estimate.
        assert!(tokens < 3_000, "estimate too large: {tokens}");
        // Remote URLs are NOT adjusted.
        let remote = TranscriptItem::ToolOutput {
            call_id: "c".into(),
            parts: vec![OutputPart::Image {
                data_url: "https://example.com/big.png".into(),
            }],
        };
        assert!(estimate_item_tokens(&remote) < 100);
    }

    #[test]
    fn encrypted_payloads_use_the_nine_sixteenths_adjustment() {
        let payload = "E".repeat(16_000);
        let item = TranscriptItem::ToolOutput {
            call_id: "c".into(),
            parts: vec![OutputPart::Encrypted { payload }],
        };
        let tokens = estimate_item_tokens(&item);
        // 16000 * 9/16 = 9000 bytes -> ~2250 tokens (plus envelope).
        assert!((2_000..3_000).contains(&tokens), "{tokens}");
    }

    #[test]
    fn model_generated_classification() {
        assert!(is_model_generated(&TranscriptItem::Message {
            role: MessageRole::Assistant,
            content: "hi".into(),
            reasoning: Vec::new(),
        }));
        assert!(!is_model_generated(&TranscriptItem::Message {
            role: MessageRole::User,
            content: "hi".into(),
            reasoning: Vec::new(),
        }));
        assert!(is_model_generated(&TranscriptItem::Compaction {
            summary: "s".into(),
        }));
    }
}
