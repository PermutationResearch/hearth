//! A narinfo comes from a team's builder, which runs that team's code, and a request path
//! comes from a guest. Neither may panic the host, nothing may verify with no trusted key,
//! and no request may name a path outside the cache. Seeds: fuzz/seeds/nix_cache, the
//! narinfos real Nix wrote. `verify_staged` reads a directory, so it is not fuzzed here.

#![no_main]

use std::path::{Component, Path};

use hearth_nix_cache::{NarInfo, PublicKey, Request, TrustedKeys};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(info) = NarInfo::parse(text) {
        // What parsed has a fingerprint, and its file name is the one its hash gives.
        let fingerprint = info.fingerprint();
        assert!(fingerprint.starts_with("1;/nix/store/"), "{fingerprint}");
        let file = format!("nar/{}.nar", info.nar_hash());
        assert!(Request::parse(&file).is_some(), "{file}");
        assert!(
            info.verify(&TrustedKeys::default()).is_err(),
            "nothing verifies with no trusted key"
        );
    }
    let _ = text.parse::<PublicKey>();
    if let Some(request) = Request::parse(text) {
        let path = request.path();
        assert!(
            Path::new(&path)
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
            "{path:?}"
        );
        assert_eq!(
            Request::parse(&path),
            Some(request),
            "a request's own path must parse back to it"
        );
    }
});
