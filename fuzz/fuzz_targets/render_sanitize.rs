//! Any rendered page through the snapshot sanitizer: a page may be refused
//! as unsettled, but never as unsafe (the allowlist must leave nothing the
//! independent check finds), and a snapshot sanitized again is unchanged.
#![no_main]
use hearth_render_sanitize::{sanitize, violations, Refused};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|page: &str| {
    match sanitize(page) {
        Ok(snapshot) => {
            assert!(violations(snapshot.page()).is_empty());
            assert_eq!(sanitize(snapshot.page()).as_ref(), Ok(&snapshot));
        }
        Err(Refused::Unsettled) => {}
        Err(Refused::Unsafe(found)) => panic!("the allowlist left {found:?}"),
    }
});
