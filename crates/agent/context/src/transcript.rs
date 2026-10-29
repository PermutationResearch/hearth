//! Provider-agnostic transcript model for context management.
//!
//! Deliberately smaller than upstream's `ResponseItem`: only the item kinds
//! the Company OS agent stack actually produces today. Provider reasoning is
//! retained as private continuation state (never projected as assistant text)
//! because dropping signed/encrypted reasoning items breaks later tool turns.

use serde::{Deserialize, Serialize};

/// The speaker of a transcript message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    /// Instructions supplied as system context.
    System,
    /// Input from a user.
    User,
    /// Output from the assistant.
    Assistant,
}

/// One part of a tool output: text, an image, or an opaque encrypted blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "part", rename_all = "snake_case")]
pub enum OutputPart {
    /// Text returned by a tool.
    Text {
        /// The returned text.
        text: String,
    },
    /// An image represented by a data URL.
    Image {
        /// The image data URL.
        data_url: String,
    },
    /// An opaque encrypted tool output.
    Encrypted {
        /// The encrypted payload.
        payload: String,
    },
}

/// Provider-owned reasoning continuation state.
///
/// `content` is not a user-visible assistant message. `signature` carries an
/// opaque provider proof (for example Anthropic's signed thinking block) and
/// must be replayed byte-for-byte only to a compatible provider adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningItem {
    /// Adapter-defined origin used with `kind` to select compatible replay.
    /// The HTTP adapters use `anthropic`, `openai-compatible`, and
    /// `openai-responses`; other adapters may define their own identifiers.
    pub provider: String,
    /// Adapter-defined representation of the continuation state. The HTTP
    /// adapters use `thinking`, `reasoning_content`, and `reasoning` for the
    /// respective providers above. Preserve both identifiers when replaying.
    pub kind: String,
    /// Opaque continuation content interpreted only by the originating adapter.
    /// For OpenAI Responses this is a serialized reasoning item, not just text.
    pub content: String,
    /// Optional provider proof; keep it unchanged with its continuation state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// One model-visible transcript item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum TranscriptItem {
    /// A speaker's message and any private provider continuation state.
    Message {
        /// The speaker of the message.
        role: MessageRole,
        /// The message text.
        content: String,
        /// Provider-owned continuation state retained for compatible replay.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reasoning: Vec<ReasoningItem>,
    },
    /// A tool call requested by the model.
    ToolCall {
        /// Identifier used to associate the call with its output.
        call_id: String,
        /// Name of the requested tool.
        name: String,
        /// Serialized tool arguments.
        arguments: String,
    },
    /// Output associated with a tool call.
    ToolOutput {
        /// Identifier of the corresponding call.
        call_id: String,
        /// Ordered output parts.
        parts: Vec<OutputPart>,
    },
    /// An installed, gate-admitted compaction summary.
    Compaction {
        /// The summary text.
        summary: String,
    },
}

impl TranscriptItem {
    /// Create a user message with no provider reasoning.
    pub fn user(content: impl Into<String>) -> Self {
        Self::Message {
            role: MessageRole::User,
            content: content.into(),
            reasoning: Vec::new(),
        }
    }

    /// Create an assistant message with no provider reasoning.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::Message {
            role: MessageRole::Assistant,
            content: content.into(),
            reasoning: Vec::new(),
        }
    }

    /// Create an assistant message retaining provider continuation state.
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

    /// Create a tool output containing one text part.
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
