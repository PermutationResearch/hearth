//! Hearth-owned bytecode experiment. Only a synthetic control-plane fixture uses it.
mod javascript;
pub mod protocol;
#[cfg(target_os = "linux")]
pub mod sandbox;
pub mod store;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Snapshot format version recorded with a parked call.
pub const SNAPSHOT_VERSION: u32 = 7;
const PREVIOUS_SNAPSHOT_VERSION: u32 = 6;
const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

// Charge at least one unit per JSON node and one per started 256 bytes of text.
// Stop walking immediately when the available fuel is exhausted.
fn charge(remaining: &mut u64, amount: u64) -> bool {
    if let Some(left) = remaining.checked_sub(amount) {
        *remaining = left;
        true
    } else {
        false
    }
}

fn charge_text(text: &str, remaining: &mut u64) -> bool {
    charge(
        remaining,
        u64::try_from(text.len().div_ceil(256)).unwrap_or(u64::MAX),
    )
}

fn charge_value(value: &Value, remaining: &mut u64) -> bool {
    if !charge(remaining, 1) {
        return false;
    }
    match value {
        Value::String(text) => charge_text(text, remaining),
        Value::Array(values) => values.iter().all(|value| charge_value(value, remaining)),
        Value::Object(values) => values
            .iter()
            .all(|(key, value)| charge_text(key, remaining) && charge_value(value, remaining)),
        _ => true,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Instruction {
    Push(Value),
    Call {
        name: String,
        arguments: usize,
    },
    FilterEquals {
        field: String,
        value: Value,
    },
    FilterStrict {
        field: String,
        value: Value,
    },
    Take(usize),
    Jump(usize),
    JumpIfFalse(usize),
    StrictEqual,
    Store(String),
    Load(String),
    GetField(String),
    Object(Vec<String>),
    Array(usize),
    Pop,
    IterStart(usize),
    IterNext {
        slot: usize,
        variable: String,
        end: usize,
    },
    Return,
}

/// Parse the limited JavaScript-shaped syntax or the experimental line language.
/// Line-language calls take one JSON argument; filtering compares a top-level field.
pub fn parse(source: &str) -> Result<Vec<Instruction>, String> {
    let first = source.trim_start();
    if !(first.starts_with("call ")
        || first.starts_with("filter ")
        || first.starts_with("take ")
        || first.starts_with('#')
        || first == "return"
        || first.starts_with("return\n"))
    {
        return javascript::parse(source);
    }
    let mut program = Vec::new();
    let mut returned = false;
    for (index, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let error = |reason: &str| format!("line {}: {reason}", index + 1);
        if returned {
            return Err(error("instruction after return"));
        }
        let (op, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        match op {
            "call" => {
                let (name, json) = rest
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| error("expected call name and JSON argument"))?;
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                {
                    return Err(error("invalid tool name"));
                }
                let argument: Value = serde_json::from_str(json.trim())
                    .map_err(|_| error("invalid JSON argument"))?;
                program.push(Instruction::Push(argument));
                program.push(Instruction::Call {
                    name: name.to_owned(),
                    arguments: 1,
                });
            }
            "filter" => {
                let (field, json) = rest
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| error("expected field and JSON value"))?;
                if field.is_empty()
                    || !field
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(error("invalid field name"));
                }
                let value =
                    serde_json::from_str(json.trim()).map_err(|_| error("invalid JSON value"))?;
                program.push(Instruction::FilterEquals {
                    field: field.to_owned(),
                    value,
                });
            }
            "take" => {
                let count = rest
                    .parse::<usize>()
                    .map_err(|_| error("invalid row count"))?;
                program.push(Instruction::Take(count));
            }
            "return" if rest.is_empty() => {
                program.push(Instruction::Return);
                returned = true;
            }
            _ => return Err(error("unknown or malformed instruction")),
        }
    }
    if !returned {
        return Err("script must end with return".into());
    }
    Ok(program)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Machine {
    program: Vec<Instruction>,
    pc: usize,
    stack: Vec<Value>,
    fuel: u64,
    pending: Option<Call>,
    cell_id: Option<u64>,
    next_call_id: u64,
    variables: BTreeMap<String, Value>,
    iterators: BTreeMap<usize, Iteration>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Iteration {
    values: Vec<Value>,
    next: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    machine: Machine,
}

#[derive(Serialize)]
struct SnapshotRef<'a> {
    version: u32,
    machine: &'a Machine,
}

/// Serialized state and the digest a caller must store independently.
pub struct SnapshotBytes {
    pub bytes: Vec<u8>,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: u64,
    pub instruction: usize,
    pub name: String,
    pub arguments: Vec<Value>,
}

#[derive(Debug, PartialEq)]
pub enum Stop {
    Call(Call),
    Done(Value),
    FuelExhausted,
}

impl Machine {
    /// The pending host-call proposal, if execution is parked.
    pub fn pending_call(&self) -> Option<&Call> {
        self.pending.as_ref()
    }

    fn charge_work(&self, instruction: &Instruction, remaining: &mut u64) -> bool {
        let stack_top = || self.stack.last();
        let value = |value: Option<&Value>, remaining: &mut u64| {
            value.is_none_or(|value| charge_value(value, remaining))
        };
        match instruction {
            Instruction::Push(item) => charge_value(item, remaining),
            Instruction::Call { name, arguments } => {
                charge_text(name, remaining)
                    && self
                        .stack
                        .iter()
                        .rev()
                        .take(*arguments)
                        .all(|item| charge_value(item, remaining))
            }
            Instruction::FilterEquals {
                field,
                value: needle,
            }
            | Instruction::FilterStrict {
                field,
                value: needle,
            } => {
                charge_text(field, remaining)
                    && charge_value(needle, remaining)
                    && value(stack_top(), remaining)
            }
            Instruction::Take(_)
            | Instruction::Pop
            | Instruction::Return
            | Instruction::JumpIfFalse(_) => value(stack_top(), remaining),
            Instruction::StrictEqual => self
                .stack
                .iter()
                .rev()
                .take(2)
                .all(|item| charge_value(item, remaining)),
            Instruction::Store(name) => {
                charge_text(name, remaining) && value(self.variables.get(name), remaining)
            }
            Instruction::Load(name) => {
                charge_text(name, remaining) && value(self.variables.get(name), remaining)
            }
            Instruction::GetField(name) => {
                charge_text(name, remaining) && value(stack_top(), remaining)
            }
            Instruction::Object(keys) => {
                charge(remaining, u64::try_from(keys.len()).unwrap_or(u64::MAX))
                    && keys.iter().all(|key| charge_text(key, remaining))
            }
            Instruction::Array(count) => {
                charge(remaining, u64::try_from(*count).unwrap_or(u64::MAX))
            }
            Instruction::IterStart(slot) => self
                .iterators
                .get(slot)
                .is_none_or(|iter| iter.values.iter().all(|item| charge_value(item, remaining))),
            Instruction::IterNext { slot, variable, .. } => {
                if !charge_text(variable, remaining)
                    || !value(self.variables.get(variable), remaining)
                {
                    return false;
                }
                self.iterators.get(slot).is_none_or(|iter| {
                    if let Some(item) = iter.values.get(iter.next) {
                        charge_value(item, remaining)
                    } else {
                        iter.values.iter().all(|item| charge_value(item, remaining))
                    }
                })
            }
            Instruction::Jump(_) => true,
        }
    }

    pub fn new(program: Vec<Instruction>, fuel: u64) -> Self {
        Self {
            program,
            pc: 0,
            stack: Vec::new(),
            fuel,
            pending: None,
            cell_id: None,
            next_call_id: 1,
            variables: BTreeMap::new(),
            iterators: BTreeMap::new(),
        }
    }

    /// Bind the runner state to its code-mode cell before it is persisted.
    pub fn bind_cell(&mut self, cell_id: u64) -> Result<(), &'static str> {
        if cell_id == 0 || cell_id > (1_u64 << 53) - 1 || self.cell_id.is_some() {
            return Err("invalid or already bound cell identity");
        }
        self.cell_id = Some(cell_id);
        Ok(())
    }

    /// Refuse a snapshot submitted under a different cell identity.
    pub fn require_cell(&self, cell_id: u64) -> Result<(), &'static str> {
        if self.cell_id == Some(cell_id) {
            Ok(())
        } else {
            Err("snapshot cell identity mismatch")
        }
    }

    pub fn snapshot(&self) -> Result<SnapshotBytes, &'static str> {
        let bytes = serde_json::to_vec(&SnapshotRef {
            version: SNAPSHOT_VERSION,
            machine: self,
        })
        .map_err(|_| "snapshot serialization failed")?;
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err("snapshot exceeds size limit");
        }
        let sha256 = Sha256::digest(&bytes).into();
        Ok(SnapshotBytes { bytes, sha256 })
    }

    pub fn restore(bytes: &[u8], expected_sha256: &[u8; 32]) -> Result<Self, &'static str> {
        Self::restore_versioned(bytes, expected_sha256).map(|(machine, _)| machine)
    }

    /// Restore a snapshot and return the version actually encoded in its bytes.
    pub fn restore_versioned(
        bytes: &[u8],
        expected_sha256: &[u8; 32],
    ) -> Result<(Self, u32), &'static str> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err("snapshot exceeds size limit");
        }
        let actual_sha256: [u8; 32] = Sha256::digest(bytes).into();
        if &actual_sha256 != expected_sha256 {
            return Err("snapshot digest mismatch");
        }
        let snapshot: Snapshot = serde_json::from_slice(bytes).map_err(|_| "invalid snapshot")?;
        if !matches!(
            snapshot.version,
            PREVIOUS_SNAPSHOT_VERSION | SNAPSHOT_VERSION
        ) {
            return Err("unsupported snapshot version");
        }
        Ok((snapshot.machine, snapshot.version))
    }

    pub fn run(&mut self) -> Result<Stop, &'static str> {
        if let Some(call) = &self.pending {
            return Ok(Stop::Call(call.clone()));
        }
        loop {
            let instruction = self.program.get(self.pc).ok_or("program has no return")?;
            // Filtering and truncating visit or drop every row. Charge for the
            // input before touching the stack, so exhaustion cannot leave a
            // partly processed value that later gets mistaken for a result.
            let row_work = match instruction {
                Instruction::FilterEquals { .. }
                | Instruction::FilterStrict { .. }
                | Instruction::Take(_) => self
                    .stack
                    .last()
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
                _ => 0,
            };
            let cost = 1_u64.saturating_add(u64::try_from(row_work).unwrap_or(u64::MAX));
            let Some(mut remaining) = self.fuel.checked_sub(cost) else {
                self.fuel = 0;
                return Ok(Stop::FuelExhausted);
            };
            if !self.charge_work(instruction, &mut remaining) {
                self.fuel = 0;
                return Ok(Stop::FuelExhausted);
            }
            self.fuel = remaining;
            let instruction = instruction.clone();
            self.pc += 1;
            match instruction {
                Instruction::Push(value) => self.stack.push(value),
                Instruction::Call { name, arguments } => {
                    let start = self
                        .stack
                        .len()
                        .checked_sub(arguments)
                        .ok_or("not enough arguments")?;
                    if self.next_call_id > (1_u64 << 53) - 1 {
                        return Err("tool call identity exhausted");
                    }
                    let call = Call {
                        id: self.next_call_id,
                        instruction: self.pc - 1,
                        name,
                        arguments: self.stack.split_off(start),
                    };
                    self.next_call_id += 1;
                    self.pending = Some(call.clone());
                    return Ok(Stop::Call(call));
                }
                Instruction::FilterEquals { field, value } => {
                    let mut rows = self
                        .stack
                        .pop()
                        .and_then(|v| match v {
                            Value::Array(rows) => Some(rows),
                            _ => None,
                        })
                        .ok_or("expected array")?;
                    rows.retain(|row| row.get(&field) == Some(&value));
                    self.stack.push(Value::Array(rows));
                }
                Instruction::FilterStrict { field, value } => {
                    let mut rows = self
                        .stack
                        .pop()
                        .and_then(|v| match v {
                            Value::Array(rows) => Some(rows),
                            _ => None,
                        })
                        .ok_or("expected array")?;
                    if rows.iter().any(Value::is_null) {
                        return Err("cannot read a field of null");
                    }
                    rows.retain(|row| row.get(&field) == Some(&value));
                    self.stack.push(Value::Array(rows));
                }
                Instruction::Take(count) => {
                    let mut rows = self
                        .stack
                        .pop()
                        .and_then(|v| match v {
                            Value::Array(rows) => Some(rows),
                            _ => None,
                        })
                        .ok_or("expected array")?;
                    rows.truncate(count);
                    self.stack.push(Value::Array(rows));
                }
                Instruction::Jump(target) => self.pc = target,
                Instruction::JumpIfFalse(target) => {
                    let condition = self.stack.pop().ok_or("missing condition")?;
                    let truthy = match condition {
                        Value::Null => false,
                        Value::Bool(value) => value,
                        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
                        Value::String(value) => !value.is_empty(),
                        Value::Array(_) | Value::Object(_) => true,
                    };
                    if !truthy {
                        self.pc = target;
                    }
                }
                Instruction::StrictEqual => {
                    let right = self.stack.pop().ok_or("missing comparison operand")?;
                    let left = self.stack.pop().ok_or("missing comparison operand")?;
                    let equal = match (&left, &right) {
                        (Value::Array(_) | Value::Object(_), _)
                        | (_, Value::Array(_) | Value::Object(_)) => {
                            return Err("object identity comparison is not supported");
                        }
                        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
                        _ => left == right,
                    };
                    self.stack.push(Value::Bool(equal));
                }
                Instruction::Store(name) => {
                    let value = self.stack.pop().ok_or("missing variable value")?;
                    self.variables.insert(name, value);
                }
                Instruction::Load(name) => self
                    .stack
                    .push(self.variables.get(&name).ok_or("unknown variable")?.clone()),
                Instruction::GetField(field) => {
                    let value = self.stack.pop().ok_or("missing object")?;
                    self.stack
                        .push(value.get(&field).ok_or("missing object field")?.clone());
                }
                Instruction::Object(keys) => {
                    let start = self
                        .stack
                        .len()
                        .checked_sub(keys.len())
                        .ok_or("missing object value")?;
                    let values = self.stack.split_off(start);
                    self.stack
                        .push(Value::Object(keys.into_iter().zip(values).collect()));
                }
                Instruction::Array(count) => {
                    let start = self
                        .stack
                        .len()
                        .checked_sub(count)
                        .ok_or("missing array value")?;
                    let values = self.stack.split_off(start);
                    self.stack.push(Value::Array(values));
                }
                Instruction::Pop => {
                    self.stack.pop().ok_or("empty stack")?;
                }
                Instruction::IterStart(slot) => {
                    let values = self
                        .stack
                        .pop()
                        .and_then(|value| match value {
                            Value::Array(rows) => Some(rows),
                            _ => None,
                        })
                        .ok_or("for...of requires an array")?;
                    self.iterators.insert(slot, Iteration { values, next: 0 });
                }
                Instruction::IterNext {
                    slot,
                    variable,
                    end,
                } => {
                    let iterator = self.iterators.get_mut(&slot).ok_or("missing iterator")?;
                    if let Some(value) = iterator.values.get(iterator.next) {
                        self.variables.insert(variable, value.clone());
                        iterator.next += 1;
                    } else {
                        self.iterators.remove(&slot);
                        self.pc = end;
                    }
                }
                Instruction::Return => {
                    return self.stack.pop().map(Stop::Done).ok_or("empty return");
                }
            }
        }
    }

    pub fn resolve(&mut self, call_id: u64, result: Value) -> Result<(), &'static str> {
        if self.pending.as_ref().ok_or("no call pending")?.id != call_id {
            return Err("result does not match pending call");
        }
        self.pending = None;
        self.stack.push(result);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn old_snapshot_resumes_after_new_bytecode_version_is_introduced() {
        let mut vm = Machine::new(
            parse("const value = await tools.search({}); return value;").unwrap(),
            1000,
        );
        vm.bind_cell(1).unwrap();
        assert!(matches!(vm.run(), Ok(Stop::Call(_))));
        let mut snapshot: Value = serde_json::from_slice(&vm.snapshot().unwrap().bytes).unwrap();
        assert_eq!(snapshot["version"], 7);
        snapshot["version"] = json!(6);
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        let mut restored = Machine::restore(&bytes, &Sha256::digest(&bytes).into()).unwrap();
        restored.resolve(1, json!("found")).unwrap();
        assert_eq!(restored.run(), Ok(Stop::Done(json!("found"))));
    }

    #[test]
    fn version_six_branch_snapshot_from_previous_build_can_resume() {
        let mut vm = Machine::new(
            parse("if (true) { return await tools.search({}); } else { return 0; }").unwrap(),
            1000,
        );
        vm.bind_cell(2).unwrap();
        assert!(matches!(vm.run(), Ok(Stop::Call(_))));
        let mut snapshot: Value = serde_json::from_slice(&vm.snapshot().unwrap().bytes).unwrap();
        snapshot["version"] = json!(6);
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        let mut restored = Machine::restore(&bytes, &Sha256::digest(&bytes).into()).unwrap();
        restored.resolve(1, json!("found")).unwrap();
        assert_eq!(restored.run(), Ok(Stop::Done(json!("found"))));
    }

    #[test]
    fn comparison_charges_for_both_operands_before_discarding_them() {
        let text = json!("x".repeat(1024));
        let mut vm = Machine::new(
            vec![
                Instruction::Push(text.clone()),
                Instruction::Push(text),
                Instruction::StrictEqual,
                Instruction::Return,
            ],
            15,
        );
        assert_eq!(vm.run(), Ok(Stop::FuelExhausted));
    }

    #[test]
    fn search_filter_pause_and_restore() {
        let mut vm = Machine::new(
            parse("call search \"query\"\nfilter active true\ntake 1\nreturn").unwrap(),
            100,
        );
        let call = Call {
            id: 1,
            instruction: 1,
            name: "search".into(),
            arguments: vec![json!("query")],
        };
        assert_eq!(vm.run(), Ok(Stop::Call(call.clone())));
        let snapshot = vm.snapshot().unwrap();
        let mut restored = Machine::restore(&snapshot.bytes, &snapshot.sha256).unwrap();
        assert_eq!(restored.run(), Ok(Stop::Call(call)));
        restored.resolve(1, json!([{ "active": false }, { "active": true, "id": 7 }, { "active": true, "id": 8 }])).unwrap();
        assert_eq!(
            restored.run(),
            Ok(Stop::Done(json!([{ "active": true, "id": 7 }])))
        );
    }

    #[test]
    fn parser_rejects_invalid_or_unreachable_instructions() {
        assert_eq!(
            parse("call search {bad}\nreturn").unwrap_err(),
            "line 1: invalid JSON argument"
        );
        assert_eq!(
            parse("return\ntake 1").unwrap_err(),
            "line 2: instruction after return"
        );
        assert_eq!(parse("take 1").unwrap_err(), "script must end with return");
    }

    #[test]
    fn stale_result_cannot_complete_the_next_call() {
        let mut vm = Machine::new(
            vec![
                Instruction::Call {
                    name: "first".into(),
                    arguments: 0,
                },
                Instruction::Call {
                    name: "second".into(),
                    arguments: 0,
                },
                Instruction::Return,
            ],
            10,
        );
        assert!(matches!(
            vm.run(),
            Ok(Stop::Call(Call { instruction: 0, .. }))
        ));
        vm.resolve(1, json!("first result")).unwrap();
        assert!(matches!(
            vm.run(),
            Ok(Stop::Call(Call { instruction: 1, .. }))
        ));
        let snapshot = vm.snapshot().unwrap();
        let mut restored = Machine::restore(&snapshot.bytes, &snapshot.sha256).unwrap();
        assert_eq!(
            restored.resolve(1, json!("stale")),
            Err("result does not match pending call")
        );
        restored.resolve(2, json!("second result")).unwrap();
        assert_eq!(restored.run(), Ok(Stop::Done(json!("second result"))));
    }

    #[test]
    fn fuel_remains_depleted_after_restore() {
        let mut vm = Machine::new(vec![Instruction::Push(json!(1)), Instruction::Return], 1);
        assert_eq!(vm.run(), Ok(Stop::FuelExhausted));
        let snapshot = vm.snapshot().unwrap();
        let mut restored = Machine::restore(&snapshot.bytes, &snapshot.sha256).unwrap();
        assert_eq!(restored.run(), Ok(Stop::FuelExhausted));
    }

    #[test]
    fn filtering_charges_per_row_before_changing_the_result() {
        let mut vm = Machine::new(
            vec![
                Instruction::Push(json!([{ "active": true }, { "active": false }])),
                Instruction::FilterEquals {
                    field: "active".into(),
                    value: json!(true),
                },
                Instruction::Return,
            ],
            12,
        );
        assert_eq!(vm.run(), Ok(Stop::FuelExhausted));
        let snapshot = vm.snapshot().unwrap();
        let mut restored = Machine::restore(&snapshot.bytes, &snapshot.sha256).unwrap();
        assert_eq!(restored.run(), Ok(Stop::FuelExhausted));

        let mut enough = Machine::new(
            vec![
                Instruction::Push(json!([{ "active": true }, { "active": false }])),
                Instruction::FilterEquals {
                    field: "active".into(),
                    value: json!(true),
                },
                Instruction::Return,
            ],
            100,
        );
        assert_eq!(enough.run(), Ok(Stop::Done(json!([{ "active": true }]))));
    }

    #[test]
    fn snapshots_are_reproducible_and_detect_corruption() {
        let mut first = Machine::new(parse("call search {}\nreturn").unwrap(), 10);
        let mut second = Machine::new(parse("call search {}\nreturn").unwrap(), 10);
        assert_eq!(first.run().unwrap(), second.run().unwrap());
        let one = first.snapshot().unwrap();
        let two = second.snapshot().unwrap();
        assert_eq!(one.bytes, two.bytes);
        assert_eq!(one.sha256, two.sha256);
        let mut altered = one.bytes.clone();
        altered[0] ^= 1;
        assert!(matches!(
            Machine::restore(&altered, &one.sha256),
            Err("snapshot digest mismatch")
        ));
        assert!(Machine::restore(&one.bytes, &one.sha256).is_ok());
    }
}
