//! Conservative TypeScript declarations for discovered MCP tool schemas.
//!
//! These declarations help authors write scripts; they never validate calls or
//! grant authority. Schema features that cannot be represented become `unknown`.
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write;

use crate::ToolDefinition;
use serde_json::{Map, Value};

const MAX_TOOLS: usize = 256;
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 16_384;
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// A declaration request exceeded a limit or had ambiguous tool names.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeclarationError {
    #[error("too many tools")]
    TooManyTools,
    #[error("empty or duplicate tool name")]
    DuplicateName,
    #[error("schema is too complex")]
    SchemaTooComplex,
    #[error("declaration is too large")]
    OutputTooLarge,
}

/// Generate a `tools` object declaration from activated tool definitions.
///
/// # Errors
/// Returns an error for duplicate names or if the size and complexity bounds
/// are exceeded. An absent or unsupported output schema becomes `unknown`.
pub fn generate_tool_types(tools: &[ToolDefinition]) -> Result<String, DeclarationError> {
    if tools.len() > MAX_TOOLS {
        return Err(DeclarationError::TooManyTools);
    }
    let mut names = HashSet::new();
    let mut output = String::from("declare const tools: {\n");
    let mut remaining = MAX_NODES;
    for tool in tools {
        if tool.name.is_empty() || !names.insert(&tool.name) {
            return Err(DeclarationError::DuplicateName);
        }
        if tool.name.len() > MAX_OUTPUT_BYTES {
            return Err(DeclarationError::OutputTooLarge);
        }
        let input = schema(&tool.parameters, 0, &mut remaining)?;
        let result = match &tool.output_schema {
            Some(value) => schema(value, 0, &mut remaining)?,
            None => "unknown".to_owned(),
        };
        let name = serde_json::to_string(&tool.name).expect("serializing a string cannot fail");
        writeln!(
            &mut output,
            "  readonly {name}: (input: {input}) => Promise<{result}>;"
        )
        .expect("writing to a string cannot fail");
        if output.len() > MAX_OUTPUT_BYTES {
            return Err(DeclarationError::OutputTooLarge);
        }
    }
    output.push_str("};\n");
    Ok(output)
}

fn schema(value: &Value, depth: usize, remaining: &mut usize) -> Result<String, DeclarationError> {
    match value {
        Value::Object(object) => schema_object(object, depth, remaining),
        other => {
            if depth > MAX_DEPTH || *remaining == 0 {
                return Err(DeclarationError::SchemaTooComplex);
            }
            *remaining -= 1;
            if other == &Value::Bool(false) {
                Ok("never".into())
            } else {
                Ok("unknown".into())
            }
        }
    }
}

fn schema_object(
    schema: &Map<String, Value>,
    depth: usize,
    remaining: &mut usize,
) -> Result<String, DeclarationError> {
    if depth > MAX_DEPTH || *remaining == 0 {
        return Err(DeclarationError::SchemaTooComplex);
    }
    *remaining -= 1;
    // These require resolution or semantics that this renderer does not implement.
    if schema.contains_key("$ref") || schema.contains_key("$dynamicRef") {
        return Ok("unknown".into());
    }
    if let Some(value) = schema.get("const") {
        return Ok(literal(value).unwrap_or_else(|| "unknown".into()));
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        if values.len() > *remaining {
            return Err(DeclarationError::SchemaTooComplex);
        }
        *remaining -= values.len();
        let values: Option<Vec<_>> = values.iter().map(literal).collect();
        return Ok(match values {
            Some(values) if values.is_empty() => "never".into(),
            Some(values) => values.join(" | "),
            None => "unknown".into(),
        });
    }
    for (keyword, separator) in [("oneOf", " | "), ("anyOf", " | "), ("allOf", " & ")] {
        if let Some(variants) = schema.get(keyword).and_then(Value::as_array) {
            if variants.is_empty() {
                return Ok("unknown".into());
            }
            let mut types = Vec::with_capacity(variants.len().min(*remaining));
            for variant in variants {
                types.push(format!(
                    "({})",
                    self::schema(variant, depth + 1, remaining)?
                ));
            }
            return Ok(types.join(separator));
        }
    }
    match schema.get("type") {
        Some(Value::String(kind)) => named_type(kind, schema, depth, remaining),
        Some(Value::Array(kinds)) => {
            if kinds.len() > *remaining {
                return Err(DeclarationError::SchemaTooComplex);
            }
            *remaining -= kinds.len();
            let mut types = Vec::new();
            for kind in kinds {
                let Some(kind) = kind.as_str() else {
                    return Ok("unknown".into());
                };
                types.push(named_type(kind, schema, depth + 1, remaining)?);
            }
            if types.is_empty() {
                Ok("unknown".into())
            } else {
                Ok(types.join(" | "))
            }
        }
        _ => Ok("unknown".into()),
    }
}

fn named_type(
    kind: &str,
    schema: &Map<String, Value>,
    depth: usize,
    remaining: &mut usize,
) -> Result<String, DeclarationError> {
    match kind {
        "string" => Ok("string".into()),
        "integer" | "number" => Ok("number".into()),
        "boolean" => Ok("boolean".into()),
        "null" => Ok("null".into()),
        "array" => {
            let item = match schema.get("items") {
                Some(item) => self::schema(item, depth + 1, remaining)?,
                None => "unknown".into(),
            };
            Ok(format!("Array<{item}>"))
        }
        "object" => {
            let mut fields = Vec::new();
            let required = schema.get("required").and_then(Value::as_array);
            if required.is_some_and(|items| items.len() > *remaining) {
                return Err(DeclarationError::SchemaTooComplex);
            }
            let required: BTreeSet<&str> = required
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            *remaining -= required.len();
            let properties = schema.get("properties").and_then(Value::as_object);
            let mut bytes = 0usize;
            if let Some(properties) = properties {
                for (name, property) in properties {
                    if name.len() > MAX_OUTPUT_BYTES {
                        return Err(DeclarationError::OutputTooLarge);
                    }
                    let key =
                        serde_json::to_string(name).expect("serializing a string cannot fail");
                    let optional = if required.contains(name.as_str()) {
                        ""
                    } else {
                        "?"
                    };
                    let field_type = self::schema(property, depth + 1, remaining)?;
                    bytes = bytes
                        .saturating_add(key.len())
                        .saturating_add(field_type.len())
                        .saturating_add(4);
                    if bytes > MAX_OUTPUT_BYTES {
                        return Err(DeclarationError::OutputTooLarge);
                    }
                    fields.push(format!("{key}{optional}: {field_type};"));
                }
            }
            for name in required {
                if properties.is_some_and(|properties| properties.contains_key(name)) {
                    continue;
                }
                if name.len() > MAX_OUTPUT_BYTES {
                    return Err(DeclarationError::OutputTooLarge);
                }
                let key = serde_json::to_string(name).expect("serializing a string cannot fail");
                bytes = bytes.saturating_add(key.len()).saturating_add(11);
                if bytes > MAX_OUTPUT_BYTES {
                    return Err(DeclarationError::OutputTooLarge);
                }
                fields.push(format!("{key}: unknown;"));
            }
            if schema.get("additionalProperties") != Some(&Value::Bool(false)) {
                fields.push("[key: string]: unknown;".into());
            }
            Ok(format!("{{ {} }}", fields.join(" ")))
        }
        _ => Ok("unknown".into()),
    }
}

fn literal(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            Some(value.to_string())
        }
        _ => None,
    }
}
