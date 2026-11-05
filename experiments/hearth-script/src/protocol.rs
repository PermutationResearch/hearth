//! One-shot protocol for an external supervisor. Tool calls are proposals only.
use crate::{Machine, Stop, parse};
use base64::{Engine, engine::general_purpose::STANDARD};
use hearth_agent_tools::code_mode::RuntimeEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Maximum request bytes, including an encoded snapshot and tool result.
pub const MAX_REQUEST_BYTES: usize = 24 * 1024 * 1024;
/// Maximum encoded response bytes, including the snapshot and repeated event data.
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Start {
        cell_id: u64,
        source: String,
        fuel: u64,
    },
    Resume {
        cell_id: u64,
        snapshot: String,
        sha256: String,
        call_id: u64,
        result: Value,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Response {
    Call {
        call: crate::Call,
        event: RuntimeEvent,
        snapshot: String,
        sha256: String,
    },
    Done {
        result: Value,
        event: RuntimeEvent,
    },
    FuelExhausted {
        event: RuntimeEvent,
    },
}

/// A decoded runner response whose call and snapshot agree with each other.
/// This is not authorization to execute the proposed call.
#[derive(Debug, PartialEq)]
pub enum ValidatedResponse {
    Call {
        call: crate::Call,
        snapshot: Vec<u8>,
        sha256: [u8; 32],
    },
    Done(Value),
    FuelExhausted,
}

/// Validate the runner's response before publishing a snapshot or proposing a call.
///
/// The caller must independently authorize the call and journal its result.
pub fn validate_response(response: Value, expected_cell: u64) -> Result<ValidatedResponse, String> {
    if expected_cell == 0 || expected_cell > (1_u64 << 53) - 1 {
        return Err("invalid expected cell identity".into());
    }
    let response: Response = serde_json::from_value(response)
        .map_err(|error| format!("invalid runner response: {error}"))?;
    match response {
        Response::Call {
            call,
            event,
            snapshot,
            sha256,
        } => {
            let [input] = call.arguments.as_slice() else {
                return Err("tool call requires one object argument".into());
            };
            if !input.is_object() || call.id == 0 {
                return Err("invalid tool call".into());
            }
            if event
                != (RuntimeEvent::ToolCall {
                    cell_id: expected_cell,
                    id: call.id,
                    name: call.name.clone(),
                    input: input.clone(),
                })
            {
                return Err("tool event does not match the proposal".into());
            }
            if snapshot.len() > crate::MAX_SNAPSHOT_BYTES.div_ceil(3) * 4 {
                return Err("snapshot exceeds size limit".into());
            }
            let bytes = STANDARD
                .decode(snapshot)
                .map_err(|_| "invalid snapshot encoding")?;
            let digest = decode_digest(&sha256)?;
            let machine = Machine::restore(&bytes, &digest).map_err(str::to_owned)?;
            machine.require_cell(expected_cell).map_err(str::to_owned)?;
            if machine.pending.as_ref() != Some(&call) {
                return Err("snapshot pending call does not match the proposal".into());
            }
            Ok(ValidatedResponse::Call {
                call,
                snapshot: bytes,
                sha256: digest,
            })
        }
        Response::Done { result, event } => {
            let expected = RuntimeEvent::Done {
                cell_id: expected_cell,
                content: vec![serde_json::json!({"type":"text", "text":result.to_string()})],
                stored: BTreeMap::new(),
            };
            if event != expected {
                return Err("done event does not match the result".into());
            }
            Ok(ValidatedResponse::Done(result))
        }
        Response::FuelExhausted { event } => {
            let expected = RuntimeEvent::Error {
                cell_id: expected_cell,
                message: "script fuel exhausted".into(),
                content: Vec::new(),
                stored: BTreeMap::new(),
            };
            if event != expected {
                return Err("fuel event does not match the cell".into());
            }
            Ok(ValidatedResponse::FuelExhausted)
        }
    }
}

/// Decode one bounded request and run it to completion or a parked call.
/// The caller is responsible for authorizing and journaling any proposed call.
pub fn execute(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.len() > MAX_REQUEST_BYTES {
        return Err("request exceeds size limit".into());
    }
    let request: Request =
        serde_json::from_slice(input).map_err(|e| format!("invalid request: {e}"))?;
    let (cell_id, mut vm) = match request {
        Request::Start {
            cell_id,
            source,
            fuel,
        } => {
            let mut vm = Machine::new(Vec::new(), fuel);
            vm.bind_cell(cell_id).map_err(str::to_owned)?;
            if !crate::charge_text(&source, &mut vm.fuel) {
                return encode_response(&fuel_exhausted(cell_id));
            }
            vm.program = parse(&source)?;
            (cell_id, vm)
        }
        Request::Resume {
            cell_id,
            snapshot,
            sha256,
            call_id,
            result,
        } => {
            let bytes = STANDARD
                .decode(snapshot)
                .map_err(|_| "invalid snapshot encoding")?;
            let digest = decode_digest(&sha256)?;
            let mut vm = Machine::restore(&bytes, &digest).map_err(str::to_owned)?;
            vm.require_cell(cell_id).map_err(str::to_owned)?;
            vm.resolve(call_id, result).map_err(str::to_owned)?;
            (cell_id, vm)
        }
    };
    let response = match vm.run().map_err(str::to_owned)? {
        Stop::Call(call) => {
            let [input] = call.arguments.as_slice() else {
                return Err("tool call requires one object argument".into());
            };
            if !input.is_object() {
                return Err("tool call requires one object argument".into());
            }
            let event = RuntimeEvent::ToolCall {
                cell_id,
                id: call.id,
                name: call.name.clone(),
                input: input.clone(),
            };
            let snapshot = vm.snapshot().map_err(str::to_owned)?;
            Response::Call {
                call,
                event,
                snapshot: STANDARD.encode(snapshot.bytes),
                sha256: hex(&snapshot.sha256),
            }
        }
        Stop::Done(result) => Response::Done {
            event: RuntimeEvent::Done {
                cell_id,
                content: vec![serde_json::json!({"type":"text", "text":result.to_string()})],
                stored: BTreeMap::new(),
            },
            result,
        },
        Stop::FuelExhausted => fuel_exhausted(cell_id),
    };
    encode_response(&response)
}

fn fuel_exhausted(cell_id: u64) -> Response {
    Response::FuelExhausted {
        event: RuntimeEvent::Error {
            cell_id,
            message: "script fuel exhausted".into(),
            content: Vec::new(),
            stored: BTreeMap::new(),
        },
    }
}

fn encode_response(response: &Response) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(response).map_err(|e| format!("cannot encode response: {e}"))?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err("response exceeds size limit".into());
    }
    Ok(bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        text.push(DIGITS[(b >> 4) as usize] as char);
        text.push(DIGITS[(b & 15) as usize] as char);
    }
    text
}

pub fn decode_digest(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid SHA-256 digest".into());
    }
    let mut bytes = [0; 32];
    for (i, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let digit = |b: u8| {
            if b.is_ascii_digit() {
                b - b'0'
            } else {
                b - b'a' + 10
            }
        };
        bytes[i] = digit(pair[0]) * 16 + digit(pair[1]);
    }
    Ok(bytes)
}
