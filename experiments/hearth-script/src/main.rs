//! Experimental one-shot guest runner; its caller must journal and authorize calls.
use hearth_script_experiment::protocol::{MAX_REQUEST_BYTES, execute};
use std::io::{Read, Write};

fn main() {
    if let Err(e) = run() {
        eprintln!("hearth-script: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let limit: u64 = args
        .next()
        .ok_or("address-space byte limit required")?
        .parse()
        .map_err(|_| "invalid address-space byte limit")?;
    if args.next().is_some() || !(32 * 1024 * 1024..=4 * 1024 * 1024 * 1024).contains(&limit) {
        return Err("address-space limit must be between 32 MiB and 4 GiB".into());
    }
    limit_address_space(limit)?;
    isolate()?;
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut input)
        .map_err(|e| format!("reading request: {e}"))?;
    let output = execute(&input)?;
    std::io::stdout()
        .lock()
        .write_all(&output)
        .map_err(|e| format!("writing response: {e}"))?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn isolate() -> Result<(), String> {
    hearth_script_experiment::sandbox::enter().map_err(|error| format!("sandbox setup: {error}"))
}

#[cfg(not(target_os = "linux"))]
fn isolate() -> Result<(), String> {
    Err("the sandbox runner requires Linux seccomp".into())
}

#[cfg(target_os = "linux")]
fn limit_address_space(limit: u64) -> Result<(), String> {
    // SAFETY: an all-zero rlimit is a valid initialized value.
    let mut current = unsafe { std::mem::zeroed::<libc::rlimit>() };
    // SAFETY: current is writable for one rlimit and the resource is valid.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut current) } != 0 {
        return Err(format!(
            "reading address-space limit: {}",
            std::io::Error::last_os_error()
        ));
    }
    let cap = limit.min(current.rlim_cur).min(current.rlim_max);
    let constrained = libc::rlimit {
        rlim_cur: cap,
        rlim_max: cap,
    };
    // SAFETY: constrained is a valid rlimit and affects only this process.
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &constrained) } != 0 {
        return Err(format!(
            "setting address-space limit: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn limit_address_space(_limit: u64) -> Result<(), String> {
    Err("the sandbox runner requires Linux address-space limits".into())
}
