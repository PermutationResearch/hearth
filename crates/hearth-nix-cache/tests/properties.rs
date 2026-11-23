//! Properties over inputs no fixture lists: parsers never panic, one hash has one
//! spelling, and no request can name a path outside a cache.

use std::path::Component;

use hearth_nix_cache::{NarHash, NarInfo, PublicKey, Request};
use proptest::prelude::*;

/// Real pairs from `shasum -a 256` and the NAR names real Nix gave the same files. This
/// is the reference model: it does not come from this crate's encoder.
#[test]
fn a_hash_encodes_as_real_nix_named_it() {
    let pairs = [
        (
            "e7fbbf8959307be3623b930debaa96865c0080029ca8fb1df0f0191c5cec4956",
            "0mj9xif1q6ghy0fzpa4w0a000p46jsmfn3ck7dif6yrhb64vzyz7",
        ),
        (
            "84cf6a3101f4cee404504dbdb4e92634b623e195f8f7e802761ebbbb394f818f",
            "13w19wwvpfqyfq1fixzqjphj7dil4vlv9gada02f9kpl04qnmkw4",
        ),
    ];
    for (hex, nix32) in pairs {
        let mut bytes = [0u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            let pair = &hex[index * 2..index * 2 + 2];
            *byte = u8::from_str_radix(pair, 16).expect("the test's hex is valid");
        }
        let hash = NarHash::from_bytes(bytes);
        assert_eq!(hash.to_string(), nix32, "encoding {hex}");
        assert_eq!(
            nix32.parse::<NarHash>().expect("parse real Nix's hash"),
            hash
        );
    }
}

#[test]
fn a_hash_with_bits_above_256_is_refused() {
    let overflowing = format!("z{}", "0".repeat(51));
    assert!(overflowing.parse::<NarHash>().is_err());
    // 52 characters hold 260 bits, so only the lowest bit of the first is part of a hash.
    assert!(format!("1{}", "0".repeat(51)).parse::<NarHash>().is_ok());
    assert!(format!("2{}", "0".repeat(51)).parse::<NarHash>().is_err());
}

fn escapes_or_goes_deep(path: &str) -> bool {
    let path = std::path::Path::new(path);
    !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
        || path.components().count() > 2
}

proptest! {
    #[test]
    fn a_hash_round_trips(bytes in any::<[u8; 32]>()) {
        let hash = NarHash::from_bytes(bytes);
        let text = hash.to_string();
        prop_assert_eq!(text.len(), 52);
        prop_assert_eq!(text.parse::<NarHash>().expect("a hash's own text parses"), hash);
    }

    #[test]
    fn a_hash_text_that_parses_is_its_only_spelling(
        text in "[0123456789abcdfghijklmnpqrsvwxyz]{52}"
    ) {
        if let Ok(hash) = text.parse::<NarHash>() {
            prop_assert_eq!(hash.to_string(), text);
        }
    }

    #[test]
    fn parsing_a_narinfo_never_panics(text in "\\PC*") {
        let _ = NarInfo::parse(&text);
    }

    #[test]
    fn parsing_a_narinfo_shaped_text_never_panics(
        lines in proptest::collection::vec(
            ("(StorePath|URL|Compression|FileHash|FileSize|NarHash|NarSize|References|Deriver|CA|Sig)",
             "[ -~]{0,80}"),
            0..16,
        )
    ) {
        let text: String = lines.iter().map(|(key, value)| format!("{key}: {value}\n")).collect();
        let _ = NarInfo::parse(&text);
    }

    #[test]
    fn parsing_a_key_never_panics(text in "\\PC*") {
        let _ = text.parse::<PublicKey>();
    }

    /// Random text almost never has a valid form, so this generates forms that do, with
    /// a name whose characters may also include what could climb out of a directory.
    #[test]
    fn no_request_in_a_valid_form_escapes_a_cache(
        name in "[0123456789abcdfghijklmnpqrsvwxyz./]{32}"
    ) {
        for path in [format!("{name}.narinfo"), format!("/{name}.narinfo")] {
            if let Some(request) = Request::parse(&path) {
                prop_assert!(!escapes_or_goes_deep(&request.path()), "{}", path);
            }
        }
    }

    #[test]
    fn every_narinfo_name_of_valid_characters_is_served_under_that_name(
        hash in "[0123456789abcdfghijklmnpqrsvwxyz]{32}"
    ) {
        let path = format!("{hash}.narinfo");
        let request = Request::parse(&path).expect("a valid name parses");
        prop_assert!(!escapes_or_goes_deep(&request.path()));
        prop_assert_eq!(request.path(), path);
    }

    #[test]
    fn every_nar_is_served_under_its_own_name(bytes in any::<[u8; 32]>()) {
        let hash = NarHash::from_bytes(bytes);
        let path = format!("nar/{hash}.nar");
        let request = Request::parse(&path).expect("a NAR's own path parses");
        prop_assert!(!escapes_or_goes_deep(&request.path()));
        prop_assert_eq!(request.path(), path);
    }
}

#[test]
fn only_the_three_forms_of_request_are_served() {
    let hash = "13w19wwvpfqyfq1fixzqjphj7dil4vlv9gada02f9kpl04qnmkw4";
    let path_hash = "x5il8rfkil9s4xxw828aikg1kn6lzqhs";
    for served in [
        "nix-cache-info".to_owned(),
        "/nix-cache-info".to_owned(),
        format!("{path_hash}.narinfo"),
        format!("/{path_hash}.narinfo"),
        format!("nar/{hash}.nar"),
        format!("/nar/{hash}.nar"),
    ] {
        assert!(Request::parse(&served).is_some(), "{served} must be served");
    }
    for refused in [
        String::new(),
        "/".to_owned(),
        "//nix-cache-info".to_owned(),
        "nar/".to_owned(),
        "../nix-cache-info".to_owned(),
        format!("nar/../{path_hash}.narinfo"),
        format!("nar/{hash}.nar.xz"),
        format!("nar/{hash}.nar?sha256=x"),
        format!("nar/{hash}%2enar"),
        format!("{path_hash}.narinfo/"),
        format!("{path_hash}.ls"),
        format!("log/{path_hash}"),
        format!("../{path_hash}.narinfo"),
        format!("{}.narinfo", &path_hash[1..]),
        "e".repeat(32) + ".narinfo",
    ] {
        assert!(
            Request::parse(&refused).is_none(),
            "{refused} must not be served"
        );
    }
}
