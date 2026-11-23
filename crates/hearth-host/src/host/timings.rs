//! Phase timings for `create` and `start`, written beside the machine's state.
//!
//! These are observations, not authority: an unwritable state directory, a
//! full disk or a refused rename must never change what a start does, so the
//! write is best-effort and its error is discarded. One file per operation,
//! overwritten each time, so the record cannot grow without bound.
//!
//! Marks are milliseconds since the operation was received. A start that
//! failed keeps the marks it reached and `"ok": false`, which is what tells a
//! reader whether an absent `ssh_ready` means "still booting" or "failed".

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::store::write_json_atomic;

/// Operations whose timings are kept. `stop` and the rest are not measured:
/// the matrix only splits create and start.
pub const OPS: [&str; 2] = ["create", "start"];

pub struct Timings {
    dir: PathBuf,
    machine: String,
    op: &'static str,
    base: Instant,
    ok: Cell<bool>,
    marks: RefCell<Vec<(&'static str, f64)>>,
}

impl Timings {
    /// Begin timing `op` for `machine`; marks land in `dir`.
    pub fn start(dir: PathBuf, machine: &str, op: &'static str) -> Self {
        Timings {
            dir,
            machine: machine.into(),
            op,
            base: Instant::now(),
            ok: Cell::new(false),
            marks: RefCell::new(Vec::new()),
        }
    }

    /// Record mark `name` at this instant. `request` is always 0.
    pub fn mark(&self, name: &'static str) {
        let elapsed = self.base.elapsed().as_secs_f64() * 1000.0;
        self.marks
            .borrow_mut()
            .push((name, (elapsed * 10.0).round() / 10.0));
    }

    /// The operation finished its normal path.
    pub fn finish_ok(&self) {
        self.ok.set(true);
    }
}

impl Drop for Timings {
    fn drop(&mut self) {
        let marks = std::mem::take(&mut *self.marks.borrow_mut());
        let mut map = Map::new();
        for (name, ms) in marks {
            map.insert(name.into(), json!(ms));
        }
        let value = json!({
            "machine": self.machine,
            "op": self.op,
            "ok": self.ok.get(),
            "marks_ms": Value::Object(map),
        });
        // Best effort: telemetry never fails a start.
        let _ = write_json_atomic(&self.dir.join(format!("{}.json", self.op)), &value);
    }
}

/// The newest `create` and `start` records for a machine; `null` where an
/// operation has not run or its file was removed.
pub fn read(dir: &Path) -> Value {
    let mut out = Map::new();
    for op in OPS {
        let value = std::fs::read_to_string(dir.join(format!("{op}.json")))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or(Value::Null);
        out.insert(op.into(), value);
    }
    Value::Object(out)
}
