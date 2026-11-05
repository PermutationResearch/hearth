//! Checks a staged cache and writes the directory to publish, so stock Nix can be pointed at
//! exactly that (scripts/nix-cache-differential.py).
//!
//!     publication_view STAGED OUT KEY ROOT...
//!
//! Prints `accepted` and exits 0, or prints why it refused and exits 1.

use std::collections::BTreeSet;
use std::env;
use std::error::Error;
use std::path::Path;
use std::process::ExitCode;

use hearth_nix_cache::{Expected, StorePath, TrustedKeys, verify_staged};

fn write_view(
    staged: &Path,
    out: &Path,
    key: &str,
    roots: &[String],
) -> Result<(), Box<dyn Error>> {
    let keys = TrustedKeys::new([key.parse()?])?;
    let roots = roots
        .iter()
        .map(|root| StorePath::from_base_name(root))
        .collect::<Result<BTreeSet<StorePath>, _>>()?;
    let expected = Expected {
        roots: &roots,
        keys: &keys,
        max_nar_bytes: u64::MAX,
    };
    verify_staged(staged, &expected)?.write_view(staged, out)?;
    Ok(())
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [staged, out, key, roots @ ..] = arguments.as_slice() else {
        eprintln!("usage: publication_view STAGED OUT KEY ROOT...");
        return ExitCode::from(2);
    };
    match write_view(Path::new(staged), Path::new(out), key, roots) {
        Ok(()) => {
            println!("accepted");
            ExitCode::SUCCESS
        }
        Err(refusal) => {
            println!("refused: {refusal}");
            ExitCode::FAILURE
        }
    }
}
