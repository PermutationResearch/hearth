//! Provider-agnostic transcript model for context management.
//!
//! Deliberately smaller than upstream's `ResponseItem`: only the item kinds
//! the Company OS agent stack actually produces today. Provider reasoning is
//! retained as private continuation state (never projected as assistant text)
//! because dropping signed/encrypted reasoning items breaks later tool turns.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

/// One part of a tool output: text, an image, or an opaque encrypted blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "part", rename_all = "snake_case")]
pub enum OutputPart {
    Text { text: String },
    Image { data_url: String },
    Encrypted { payload: String },
}

/// Provider-owned reasoning continuation state.
///
/// `content` is not a user-visible assistant message. `signature` carries an
/// opaque provider proof (for example Anthropic's signed thinking block) and
/// must be replayed byte-for-byte only to a compatible provider adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningItem {
    pub provider: String,
    pub kind: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// One model-visible transcript item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum TranscriptItem {
    Message {
        role: MessageRole,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reasoning: Vec<ReasoningItem>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    ToolOutput {
        call_id: String,
        parts: Vec<OutputPart>,
    },
    /// An installed, gate-admitted compaction summary.
    Compaction { summary: String },
}

impl TranscriptItem {
    pub fn user(content: impl Into<String>) -> Self {
        Self::Message {
            role: MessageRole::User,
            content: content.into(),
            reasoning: Vec::new(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::Message {
            role: MessageRole::Assistant,
            content: content.into(),
            reasoning: Vec::new(),
        }
    }

    pub fn assistant_with_reasoning(
        content: impl Into<String>,
        reasoning: Vec<ReasoningItem>,
    ) -> Self {
        Self::Message {
            role: MessageRole::Assistant,
            content: content.into(),
            reasoning,
        }
    }

    pub fn tool_output_text(call_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self::ToolOutput {
            call_id: call_id.into(),
            parts: vec![OutputPart::Text { text: text.into() }],
        }
    }

    pub(crate) fn is_user_message(&self) -> bool {
        matches!(
            self,
            Self::Message {
                role: MessageRole::User,
                ..
            }
        )
    }
}
