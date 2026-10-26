//! JSONL bridge to Hearth's actual OptChat tree and experimental AKV policy.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};

use hearth_agent_provider_http::AkvCachePolicy;
use hearth_optchat::{Limits, LogEntry, MessageKind, NodeSource, Part, Tree, Zoom};
use serde_json::{Value, json};

struct Driver {
    tree: Tree,
    requested: HashSet<Part>,
    compressor_nodes: usize,
    fallback_nodes: usize,
    verbatim_nodes: usize,
}

impl Driver {
    fn new(limits: Limits) -> Self {
        Self {
            tree: Tree::new(limits),
            requested: HashSet::new(),
            compressor_nodes: 0,
            fallback_nodes: 0,
            verbatim_nodes: 0,
        }
    }

    fn state(&self) -> Value {
        let parts: Vec<_> = self
            .tree
            .view()
            .iter()
            .map(|p| json!({"level": p.level, "index": p.index, "id": p.start(), "n": p.span()}))
            .collect();
        json!({
            "entries": self.tree.len(), "view_bytes": self.tree.view_bytes(),
            "view_parts": parts, "view_target": self.tree.view_target(),
            "pending": self.tree.pending(), "compressor_nodes": self.compressor_nodes,
            "fallback_nodes": self.fallback_nodes, "verbatim_nodes": self.verbatim_nodes,
        })
    }

    fn execute(&mut self, input: Value) -> Result<Value, String> {
        match text(&input, "op")? {
            "init" => {
                let source = input.get("limits").unwrap_or(&input);
                let defaults = Limits::default();
                let limits = Limits {
                    node_bytes: size(source, "node_bytes", defaults.node_bytes)?,
                    view_bytes: size(source, "view_bytes", defaults.view_bytes)?,
                    context_bytes: size(source, "context_bytes", defaults.context_bytes)?,
                };
                *self = Self::new(limits);
                Ok(json!({"limits": {
                    "node_bytes": limits.node_bytes, "view_bytes": limits.view_bytes,
                    "context_bytes": limits.context_bytes,
                }, "state": self.state()}))
            }
            "append" => {
                let kind = MessageKind::from_tag(text(&input, "kind")?)
                    .ok_or_else(|| "kind must be user, talk, or tool".to_owned())?;
                let at = match input.get("at") {
                    Some(value) => value.as_i64().ok_or("at must be a signed integer")?,
                    None => i64::try_from(self.tree.len()).map_err(|e| format!("at: {e}"))?,
                };
                self.tree
                    .push(LogEntry::new(kind, text(&input, "text")?, at));
                Ok(json!({"state": self.state()}))
            }
            "plan" => {
                let plan = self.tree.plan(1, &HashSet::new());
                self.verbatim_nodes += plan.verbatim.len();
                let mut build = Vec::new();
                for part in plan.build {
                    let request = self
                        .tree
                        .request(part)
                        .ok_or_else(|| format!("missing sources for {part:?}"))?;
                    self.requested.insert(part);
                    build.push(json!({"level": part.level, "index": part.index,
                        "system": request.system, "user": request.user}));
                }
                Ok(json!({"build": build, "verbatim": plan.verbatim.len(),
                    "unbuilt": self.tree.pending(), "state": self.state()}))
            }
            "resolve" => {
                let part_input = input.get("part").unwrap_or(&input);
                let part = Part {
                    level: u32::try_from(integer(part_input, "level")?)
                        .map_err(|e| format!("level: {e}"))?,
                    index: integer(part_input, "index")?,
                };
                if !self.requested.contains(&part) {
                    return Err("resolve requires a part returned by plan".to_owned());
                }
                let (line, source) = self.tree.line_from_reply(part, text(&input, "reply")?);
                self.tree.resolve(part, line.clone(), source);
                self.requested.remove(&part);
                match source {
                    NodeSource::Compressor => self.compressor_nodes += 1,
                    NodeSource::Fallback => self.fallback_nodes += 1,
                    NodeSource::Verbatim => self.verbatim_nodes += 1,
                }
                Ok(json!({"line": line, "source": source.tag(), "state": self.state()}))
            }
            "render" => {
                let rendered = self
                    .tree
                    .render()
                    .map_err(|e| format!("unbuilt OptChat view: {e:?}"))?;
                Ok(json!({"text": rendered, "state": self.state()}))
            }
            "zoom" => {
                let id = integer(&input, "id")?;
                match self.tree.zoom(id, integer(&input, "n")?) {
                    Zoom::Lines(lines) => Ok(json!({"kind": "lines", "text": lines})),
                    Zoom::Refused(reason) => Err(reason),
                    Zoom::Message(seq) => {
                        let entry = self.tree.entry(seq).ok_or("zoom message is missing")?;
                        let original = entry.text.as_deref().ok_or("zoom text is unloaded")?;
                        Ok(json!({"kind": "message", "message_kind": entry.kind.tag(),
                            "text": original, "at": entry.at, "id": seq}))
                    }
                }
            }
            "akv" => {
                let retain = size(&input, "retain", 12)?;
                let reposition = size(&input, "reposition_every", 12)?;
                let mut payload = input.get("payload").cloned().ok_or("missing payload")?;
                let policy = AkvCachePolicy::new(retain, reposition)
                    .map_err(|e| format!("AKV policy: {e}"))?;
                policy
                    .apply(&mut payload)
                    .map_err(|e| format!("AKV payload: {e}"))?;
                Ok(json!({"payload": payload}))
            }
            other => Err(format!("unknown op: {other}")),
        }
    }
}

fn text<'a>(input: &'a Value, field: &str) -> Result<&'a str, String> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{field} must be a string"))
}

fn integer(input: &Value, field: &str) -> Result<u64, String> {
    input
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{field} must be a nonnegative integer"))
}

fn size(input: &Value, field: &str, default: usize) -> Result<usize, String> {
    let n = match input.get(field) {
        Some(_) => usize::try_from(integer(input, field)?).map_err(|e| format!("{field}: {e}"))?,
        None => default,
    };
    if n == 0 {
        return Err(format!("{field} must be positive"));
    }
    Ok(n)
}

fn main() -> io::Result<()> {
    let mut driver = Driver::new(Limits::default());
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = line?;
        let result = serde_json::from_str(&line)
            .map_err(|e| format!("invalid JSON: {e}"))
            .and_then(|input| driver.execute(input));
        let response = match result {
            Ok(mut value) => {
                value["ok"] = json!(true);
                value
            }
            Err(error) => json!({"error": error}),
        };
        serde_json::to_writer(&mut stdout, &response)?;
        writeln!(stdout)?;
        stdout.flush()?;
    }
    Ok(())
}
