//! Test-only protocol surrogate. It does not provide sandbox isolation.
use hearth_script_experiment::protocol::{MAX_REQUEST_BYTES, execute};
use std::io::{Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut input)?;
    let output = execute(&input).map_err(std::io::Error::other)?;
    std::io::stdout().lock().write_all(&output)?;
    Ok(())
}
