//! Durable run checkpoints outside disposable workers and test harness dirs.
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use uuid::Uuid;
pub(super) struct Evidence {
    pub root: PathBuf,
    state: Value,
    finished: bool,
}
impl Evidence {
    pub fn new(base: &Path, configuration: Value) -> Self {
        assert!(
            base.is_absolute() && base.is_dir(),
            "qualified artifact root must already exist outside the staging checkout"
        );
        let root = base.join(format!("real-heartbox-{}", Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let mut evidence = Self {
            root,
            state: json!({"status":"preparing","configuration":configuration}),
            finished: false,
        };
        evidence.checkpoint("preparing", json!({}));
        evidence
    }
    pub fn checkpoint(&mut self, stage: &str, detail: Value) {
        self.state["stage"] = json!(stage);
        if !self.state["checkpoints"].is_object() {
            self.state["checkpoints"] = json!({});
        }
        self.state["checkpoints"][stage] = detail.clone();
        let record = json!({"stage":stage,"detail":detail});
        let mut history = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(self.root.join("checkpoints.jsonl"))
            .unwrap();
        writeln!(history, "{record}").unwrap();
        history.sync_all().unwrap();
        let temporary = self.root.join(format!(".manifest-{}", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .unwrap();
        file.write_all(
            serde_json::to_string_pretty(&self.state)
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        file.write_all(b"\n").unwrap();
        file.sync_all().unwrap();
        std::fs::rename(temporary, self.root.join("manifest.json")).unwrap();
        File::open(&self.root).unwrap().sync_all().unwrap();
    }
    pub fn finish(&mut self, success: bool) {
        self.state["status"] = json!(if success { "passed" } else { "failed" });
        self.checkpoint(
            "finished",
            json!({"success":success,"postgres_and_artifacts_preserved":true}),
        );
        self.finished = true;
    }
}
impl Drop for Evidence {
    fn drop(&mut self) {
        if !self.finished {
            self.state["status"] = json!("interrupted");
            let _ = std::fs::write(self.root.join("interrupted.json"), self.state.to_string());
        }
    }
}
