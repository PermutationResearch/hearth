//! Passive bounded provider usage observation. Callers forward original bytes unchanged.
//! Unknown evidence never means zero usage and must not authorize a refund.
use hearth_agent_transport::ProviderUsage;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Number, Value};
use std::fmt;
const LIMIT: usize = 64 * 1024;
const MAX: u64 = i64::MAX as u64;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Anthropic,
    Responses,
}

pub struct SseUsageObserver {
    protocol: Protocol,
    frame: Vec<u8>,
    line_start: usize,
    unknown: bool,
    terminal: bool,
    done: bool,
    started: bool,
    delta_output: bool,
    usage: ProviderUsage,
}
impl SseUsageObserver {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            frame: Vec::new(),
            line_start: 0,
            unknown: false,
            terminal: false,
            done: false,
            started: false,
            delta_output: false,
            usage: ProviderUsage::default(),
        }
    }
    /// Copies at most one bounded event, even when the forwarded chunk/stream is larger.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.unknown {
            return;
        }
        for &byte in bytes {
            if self.frame.len() == LIMIT {
                self.invalidate();
                return;
            }
            self.frame.push(byte);
            if byte != b'\n' {
                continue;
            }
            let end = self.frame.len() - 1;
            let content_end = if end > self.line_start && self.frame[end - 1] == b'\r' {
                end - 1
            } else {
                end
            };
            if content_end == self.line_start {
                let mut frame = std::mem::take(&mut self.frame);
                if self.event(&mut frame).is_none() {
                    self.unknown = true;
                }
                frame.clear();
                self.frame = frame;
                self.line_start = 0;
                if self.unknown {
                    return;
                }
            } else {
                self.line_start = self.frame.len();
            }
        }
    }
    pub fn finish(self) -> Option<ProviderUsage> {
        if self.unknown || !self.terminal || !self.frame.is_empty() {
            None
        } else {
            complete(self.protocol, self.usage)
        }
    }
    fn invalidate(&mut self) {
        self.unknown = true;
        self.frame.clear();
        self.line_start = 0;
    }
    fn event(&mut self, bytes: &mut [u8]) -> Option<()> {
        let (event, len) = sse_data(bytes)?;
        if len == 0 {
            return event.is_none().then_some(());
        }
        let data = bytes[..len].trim_ascii();
        if data == b"[DONE]" {
            if self.protocol != Protocol::Responses || !self.terminal || self.done {
                return None;
            }
            self.done = true;
            return Some(());
        }
        if self.terminal {
            return None;
        }
        let value = parse(data)?;
        let object = value.as_object()?;
        let payload_kind = match object.get("type") {
            Some(value) => Some(value.as_str()?),
            None => None,
        };
        if event
            .as_deref()
            .zip(payload_kind)
            .is_some_and(|(a, b)| a != b)
        {
            return None;
        }
        let kind = payload_kind.or(event.as_deref())?;
        match self.protocol {
            Protocol::Anthropic => match kind {
                "message_start" => {
                    if self.started {
                        return None;
                    }
                    patch_anthropic(&value["message"]["usage"], &mut self.usage)?;
                    self.usage.input_tokens?;
                    self.started = true;
                }
                "message_delta" => {
                    if !self.started {
                        return None;
                    }
                    let counters = &value["usage"];
                    patch_anthropic(counters, &mut self.usage)?;
                    if counters.get("output_tokens").is_some() {
                        self.delta_output = true;
                    }
                }
                "message_stop" => {
                    if !self.started || !self.delta_output {
                        return None;
                    }
                    complete(self.protocol, self.usage.clone())?;
                    self.terminal = true;
                }
                "ping" => {}
                "content_block_start" | "content_block_delta" | "content_block_stop" => {
                    if !self.started {
                        return None;
                    }
                }
                _ => return None,
            },
            Protocol::Responses => {
                if let Some(status) = kind
                    .strip_prefix("response.")
                    .filter(|s| terminal_status(s))
                {
                    let response = value.get("response")?.as_object()?;
                    if response.get("object").is_some_and(|v| v != "response")
                        || response.get("status").is_some_and(|v| v != status)
                    {
                        return None;
                    }
                    self.usage = parse_responses(response.get("usage")?)?;
                    self.terminal = true;
                } else if !kind.starts_with("response.") {
                    return None;
                }
            }
        }
        Some(())
    }
}
/// Nonstream bodies must themselves prove their protocol family and terminal state.
pub fn decode_json(protocol: Protocol, bytes: &[u8]) -> Option<ProviderUsage> {
    let value = parse(bytes)?;
    match protocol {
        Protocol::Anthropic => {
            if value["type"] != "message" || value["stop_reason"].as_str().is_none_or(str::is_empty)
            {
                return None;
            }
            let mut usage = ProviderUsage::default();
            patch_anthropic(&value["usage"], &mut usage)?;
            complete(protocol, usage)
        }
        Protocol::Responses => {
            if value["object"] != "response"
                || !value["status"].as_str().is_some_and(terminal_status)
            {
                return None;
            }
            parse_responses(&value["usage"])
        }
    }
}
fn terminal_status(status: &str) -> bool {
    matches!(status, "completed" | "incomplete" | "failed")
}
fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= MAX)
}
fn optional(map: &Map<String, Value>, key: &str) -> Option<Option<u64>> {
    map.get(key).map(count).map_or(Some(None), |v| v.map(Some))
}
fn patch_anthropic(value: &Value, usage: &mut ProviderUsage) -> Option<()> {
    let map = value.as_object()?;
    for (name, slot) in [
        ("input_tokens", &mut usage.input_tokens),
        ("output_tokens", &mut usage.output_tokens),
        ("cache_read_input_tokens", &mut usage.cached_input_tokens),
        (
            "cache_creation_input_tokens",
            &mut usage.cache_creation_input_tokens,
        ),
    ] {
        if let Some(new) = optional(map, name)? {
            if slot.is_some_and(|old| new < old) {
                return None;
            }
            *slot = Some(new);
        }
    }
    total(Protocol::Anthropic, usage)?;
    Some(())
}
fn parse_responses(value: &Value) -> Option<ProviderUsage> {
    let map = value.as_object()?;
    let mut usage = ProviderUsage {
        input_tokens: Some(count(map.get("input_tokens")?)?),
        output_tokens: Some(count(map.get("output_tokens")?)?),
        ..ProviderUsage::default()
    };
    if let Some(details) = map.get("input_tokens_details") {
        usage.cached_input_tokens = optional(details.as_object()?, "cached_tokens")?;
    }
    let total = total(Protocol::Responses, &usage)?;
    if let Some(reported) = map.get("total_tokens")
        && count(reported)? != total
    {
        return None;
    }
    complete(Protocol::Responses, usage)
}
fn total(protocol: Protocol, usage: &ProviderUsage) -> Option<u64> {
    let input = usage.input_tokens.unwrap_or(0);
    let output = usage.output_tokens.unwrap_or(0);
    let cached = usage.cached_input_tokens.unwrap_or(0);
    let created = usage.cache_creation_input_tokens.unwrap_or(0);
    let total = match protocol {
        Protocol::Anthropic => input
            .checked_add(cached)?
            .checked_add(created)?
            .checked_add(output)?,
        Protocol::Responses => {
            if cached > input {
                return None;
            }
            input.checked_add(output)?
        }
    };
    (total <= MAX).then_some(total)
}
fn complete(protocol: Protocol, usage: ProviderUsage) -> Option<ProviderUsage> {
    usage.input_tokens?;
    usage.output_tokens?;
    total(protocol, &usage)?;
    Some(usage)
}
/// Compacts SSE data fields in-place. Original forwarded bytes are never modified.
fn sse_data(bytes: &mut [u8]) -> Option<(Option<String>, usize)> {
    let mut read = 0;
    let mut write = 0;
    let mut data_fields = 0;
    let mut event = None;
    while read < bytes.len() {
        let newline = bytes[read..].iter().position(|b| *b == b'\n')? + read;
        let end = if newline > read && bytes[newline - 1] == b'\r' {
            newline - 1
        } else {
            newline
        };
        std::str::from_utf8(&bytes[read..end]).ok()?;
        if read != end && bytes[read] != b':' {
            let colon = bytes[read..end]
                .iter()
                .position(|b| *b == b':')
                .map(|i| read + i);
            let field_end = colon.unwrap_or(end);
            let mut value_start = colon.map_or(end, |i| i + 1);
            if value_start < end && bytes[value_start] == b' ' {
                value_start += 1;
            }
            match &bytes[read..field_end] {
                b"data" => {
                    if data_fields > 0 {
                        bytes[write] = b'\n';
                        write += 1;
                    }
                    let n = end - value_start;
                    bytes.copy_within(value_start..end, write);
                    write += n;
                    data_fields += 1;
                }
                b"event" => {
                    if event.is_some() || end - value_start > 128 {
                        return None;
                    }
                    event = Some(
                        std::str::from_utf8(&bytes[value_start..end])
                            .ok()?
                            .to_owned(),
                    );
                }
                _ => {}
            }
        }
        read = newline + 1;
    }
    Some((event, write))
}
fn parse(bytes: &[u8]) -> Option<Value> {
    if bytes.len() > LIMIT {
        return None;
    }
    serde_json::from_slice::<Unique>(bytes).ok().map(|v| v.0)
}
/// Duplicate JSON counters/terminal fields are ambiguous evidence, not last-write wins.
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(UniqueVisitor)
    }
}
struct UniqueVisitor;
impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = Unique;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("unambiguous JSON")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Unique, E> {
        Ok(Unique(Value::Bool(v)))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Unique, E> {
        Ok(Unique(Value::Number(v.into())))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Unique, E> {
        Ok(Unique(Value::Number(v.into())))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Unique, E> {
        Number::from_f64(v)
            .map(|v| Unique(Value::Number(v)))
            .ok_or_else(|| E::custom("invalid number"))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Unique, E> {
        Ok(Unique(Value::String(v.to_owned())))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<Unique, E> {
        Ok(Unique(Value::String(v)))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
        Ok(Unique(Value::Null))
    }
    fn visit_none<E: de::Error>(self) -> Result<Unique, E> {
        self.visit_unit()
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
        let mut values = Vec::new();
        while let Some(v) = a.next_element::<Unique>()? {
            values.push(v.0);
        }
        Ok(Unique(Value::Array(values)))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
        let mut values = Map::new();
        while let Some(key) = a.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(de::Error::custom("duplicate JSON field"));
            }
            values.insert(key, a.next_value::<Unique>()?.0);
        }
        Ok(Unique(Value::Object(values)))
    }
}
