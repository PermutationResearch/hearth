//! Roll back resources owned by a failed machine create. Keep cleanup errors
//! alongside the original failure so an orphan never goes unreported.

use std::fs;
use std::io::ErrorKind;

use super::{DEVICE_TIMEOUT, Host, POLL};
use crate::sys::Sys;
use crate::{Error, Result, bail};

impl<S: Sys> Host<S> {
    pub(super) fn rollback_create(&self, name: &str, cloned: bool, original: Error) -> Error {
        if let Err(incomplete) = self.require_complete_filesystem() {
            return Error::msg(format!(
                "{original}; {incomplete}; retaining dataset and state"
            ));
        }
        let mut failures = Vec::new();
        if cloned {
            let dataset = self.machine_dataset(name);
            if let Err(err) = self.retry_busy("zfs", &["destroy", "-r", &dataset]) {
                failures.push(format!(
                    "could not remove newly created dataset {dataset}: {err}"
                ));
            }
        }
        let state = self.layout.machine_dir(name);
        if let Err(err) = fs::remove_dir_all(&state)
            && err.kind() != ErrorKind::NotFound
        {
            failures.push(format!("could not remove {}: {err}", state.display()));
        }
        if failures.is_empty() {
            original
        } else {
            Error::msg(format!(
                "{original}; rollback incomplete: {}",
                failures.join("; ")
            ))
        }
    }

    /// A newly created zvol can still be busy with device discovery. Retry
    /// that transient error only, for at most DEVICE_TIMEOUT worth of sleeps.
    pub(super) fn retry_busy(&self, program: &str, args: &[&str]) -> Result<String> {
        let mut remaining = DEVICE_TIMEOUT.as_millis() / POLL.as_millis();
        loop {
            let out = self.sys.run(program, args)?;
            if out.success() {
                return Ok(out.stdout);
            }
            if remaining > 0 && out.stderr.to_ascii_lowercase().contains("busy") {
                remaining -= 1;
                self.sys.sleep(POLL);
                continue;
            }
            bail!(
                "{program} {} failed (exit {}): {}",
                args.join(" "),
                out.code,
                out.stderr.trim()
            );
        }
    }
}
