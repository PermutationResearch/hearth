//! The configuration record (docs/verification/evals; eval harness, phase 3):
//! the code's prompt text and built-in tools digest to what `CONFIGURATION`
//! records. A change to either fails here until the record is updated, and
//! the commit hook then asks for the change's verdict.

use hearth_control::threads::code_configuration_digest;

#[test]
fn the_record_is_the_codes_configuration() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/verification/evals/CONFIGURATION"
    );
    let recorded = std::fs::read_to_string(path).expect("docs/verification/evals/CONFIGURATION");
    let code = code_configuration_digest();
    assert_eq!(
        recorded.trim(),
        code,
        "the prompt text or a built-in tool changed. Write {code} to \
         docs/verification/evals/CONFIGURATION and commit it with its verdict \
         (docs/verification/evals/README.md)"
    );
}
