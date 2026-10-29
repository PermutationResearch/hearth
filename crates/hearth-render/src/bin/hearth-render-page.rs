//! One page, one reply: what `hearth-render@.service` runs for each
//! connection to `hearth-render.socket`. The request is read from stdin
//! and the reply written to stdout (both the connection); see the crate
//! documentation for the wire format.

use std::io::{self, Write};
use std::process::ExitCode;

use hearth_render::{Chromium, Reply, Request, draw, read_frame, write_frame};

fn main() -> ExitCode {
    let reply = match read_frame::<Request>(&mut io::stdin().lock()) {
        Ok(page) => match work_dir() {
            Ok(work) => {
                let reply = draw(&Chromium::from_env(), &page, &work);
                let _ = std::fs::remove_dir_all(&work);
                reply
            }
            Err(e) => Reply::Error(format!("could not make a working directory: {e}")),
        },
        Err(e) => Reply::Error(format!("not a valid request: {e}")),
    };
    let mut out = io::stdout().lock();
    match write_frame(&mut out, &reply).and_then(|()| out.flush()) {
        Ok(()) if matches!(reply, Reply::Drawn(_)) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// A fresh directory under the temporary directory (the unit's private
/// /tmp, so nothing is shared with another request).
fn work_dir() -> io::Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("hearth-render-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}
