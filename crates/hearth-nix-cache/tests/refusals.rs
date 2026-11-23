//! Every way a staged cache is refused. Each test damages one thing in a copy of what
//! real Nix wrote, so what it refuses is that damage and nothing else.

mod common;

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::symlink;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{DEP, DEP_NAR, MULTI, SRC, Staged, TOP, check, store_path, trusted, xz_narinfo};
use hearth_nix_cache::{
    Expected, MAX_NARINFO_BYTES, MAX_SIGNATURES, NarInfo, PublicKey, Refusal, StorePath,
    TrustedKeys, verify_staged,
};

fn refused(staged: &Staged) -> Refusal {
    check(&staged.root).expect_err("the damaged cache must be refused")
}

fn without_line(text: &str, prefix: &str) -> String {
    text.lines()
        .filter(|line| !line.starts_with(prefix))
        .map(|line| format!("{line}\n"))
        .collect()
}

fn replace_field(text: &str, field: &str, value: &str) -> String {
    text.lines()
        .map(|line| {
            if line.starts_with(&format!("{field}: ")) {
                format!("{field}: {value}\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect()
}

/// A valid key that signed nothing in the fixture.
const OTHER_TEAM_KEY: &str = "other-team-1:O2onvM62pC1io6jQKm8Nc2UyFXcd4kOmOsBIoYtZ2ik=";

/// A hash with no file behind it.
const ABSENT_NAR: &str = "0000000000000000000000000000000000000000000000000000";

// Signatures.

#[test]
fn a_path_with_no_signature_is_refused() {
    let staged = Staged::new();
    staged.write_narinfo(DEP, &without_line(&staged.narinfo(DEP), "Sig: "));
    assert!(matches!(refused(&staged), Refusal::NotTrusted { path } if path.contains(DEP)));
}

/// Stock Nix accepts this: it exempts content-addressed paths from signatures. Hearth
/// requires one on every path, so a publication must be signed when it is copied.
#[test]
fn a_content_addressed_path_with_no_signature_is_refused() {
    let staged = Staged::new();
    staged.write_narinfo(SRC, &without_line(&staged.narinfo(SRC), "Sig: "));
    assert!(matches!(refused(&staged), Refusal::NotTrusted { path } if path.contains(SRC)));
}

#[test]
fn a_cache_signed_by_another_teams_key_is_refused() {
    let staged = Staged::new();
    let other: PublicKey = OTHER_TEAM_KEY.parse().expect("parse the other team's key");
    let keys = TrustedKeys::new([other]).expect("one key has no duplicate");
    let roots = common::roots();
    let refusal = verify_staged(
        &staged.root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: u64::MAX,
        },
    )
    .expect_err("the fixture's key is not trusted");
    assert!(matches!(refusal, Refusal::NotTrusted { .. }), "{refusal}");
}

/// The name on a signature is only a label. A trusted name on a signature that key did
/// not make must not pass.
#[test]
fn a_trusted_key_name_on_a_signature_it_did_not_make_is_refused() {
    let staged = Staged::new();
    let forged = format!("hearth-fixture-1:{}==", "A".repeat(86));
    let text = replace_field(&staged.narinfo(DEP), "Sig", &forged);
    staged.write_narinfo(DEP, &text);
    assert!(matches!(refused(&staged), Refusal::NotTrusted { .. }));
}

/// A small-order key with R as the identity and S as zero verifies any message under plain
/// Ed25519. Libsodium, which Nix uses, refuses it, so this must too.
#[test]
fn a_signature_only_weak_verification_accepts_is_refused() {
    let mut key = [0u8; 32];
    key[0] = 1;
    let mut signature = [0u8; 64];
    signature[0] = 1;
    let weak: PublicKey = format!("weak:{}", STANDARD.encode(key))
        .parse()
        .expect("the identity point decodes");
    let keys = TrustedKeys::new([weak]).expect("one key has no duplicate");
    let staged = Staged::new();
    let line = format!("weak:{}", STANDARD.encode(signature));
    let info = NarInfo::parse(&replace_field(&staged.narinfo(DEP), "Sig", &line))
        .expect("the form is valid");
    let refusal = info
        .verify(&keys)
        .expect_err("a weak signature must not verify");
    assert!(matches!(refusal, Refusal::NotTrusted { .. }), "{refusal}");
}

#[test]
fn a_signature_from_another_path_is_refused() {
    let staged = Staged::new();
    let top_signature = staged
        .narinfo(TOP)
        .lines()
        .find_map(|line| line.strip_prefix("Sig: ").map(str::to_owned))
        .expect("the fixture is signed");
    let text = replace_field(&staged.narinfo(DEP), "Sig", &top_signature);
    staged.write_narinfo(DEP, &text);
    assert!(matches!(refused(&staged), Refusal::NotTrusted { .. }));
}

#[test]
fn changing_the_signed_size_breaks_the_signature() {
    let staged = Staged::new();
    let info = NarInfo::parse(&staged.narinfo(DEP)).expect("parse the fixture");
    let bigger = (info.nar_size() + 1).to_string();
    let text = replace_field(&staged.narinfo(DEP), "NarSize", &bigger);
    let text = replace_field(&text, "FileSize", &bigger);
    staged.write_narinfo(DEP, &text);
    assert!(matches!(refused(&staged), Refusal::NotTrusted { .. }));
}

#[test]
fn removing_a_reference_breaks_the_signature() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(TOP), "References", "");
    staged.write_narinfo(TOP, &text);
    assert!(matches!(refused(&staged), Refusal::NotTrusted { path } if path.contains(TOP)));
}

#[test]
fn too_many_signature_lines_are_refused() {
    let staged = Staged::new();
    let line = staged
        .narinfo(DEP)
        .lines()
        .find(|line| line.starts_with("Sig: "))
        .expect("the fixture is signed")
        .to_owned();
    let extra = format!("{line}\n").repeat(MAX_SIGNATURES);
    let text = format!("{}{extra}", staged.narinfo(DEP));
    let refusal = NarInfo::parse(&text).expect_err("each signature costs a verification");
    assert!(matches!(refusal, Refusal::Malformed { field: "Sig", .. }));
}

/// Nix ignores these, so someone else's signature, however odd, must not refuse the path.
#[test]
fn a_foreign_or_malformed_signature_does_not_refuse_the_path() {
    let staged = Staged::new();
    staged.append_narinfo(DEP, &format!("Sig: a+b@c:{}==", "A".repeat(86)));
    staged.append_narinfo(DEP, "Sig: wrong-length:AAAA");
    staged.append_narinfo(DEP, "Sig: no colon at all");
    check(&staged.root).expect("the path still has a valid trusted signature");
}

#[test]
fn a_malformed_signature_alone_is_not_a_signature() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(DEP), "Sig", "hearth-fixture-1:AAAA");
    staged.write_narinfo(DEP, &text);
    assert!(matches!(refused(&staged), Refusal::NotTrusted { .. }));
}

#[test]
fn two_keys_with_one_name_are_refused() {
    let one: PublicKey = OTHER_TEAM_KEY.parse().expect("parse the key");
    let refusal = TrustedKeys::new([one.clone(), one]).expect_err("a name must mean one key");
    assert!(matches!(refusal, Refusal::DuplicateKey { .. }));
}

// NARs.

#[test]
fn a_truncated_nar_is_refused() {
    let staged = Staged::new();
    let path = staged.nar_path(DEP_NAR);
    let bytes = fs::read(&path).expect("read the NAR");
    fs::write(&path, &bytes[..bytes.len() - 1]).expect("truncate the NAR");
    assert!(matches!(
        refused(&staged),
        Refusal::NarMismatch {
            reason: "is not the signed size",
            ..
        }
    ));
}

/// Stock Nix 2.35.2 accepts this, so this check is not a repeat of the client's.
#[test]
fn a_nar_with_bytes_appended_is_refused() {
    let staged = Staged::new();
    let mut nar = OpenOptions::new()
        .append(true)
        .open(staged.nar_path(DEP_NAR))
        .expect("open the NAR");
    nar.write_all(b"x").expect("extend the NAR");
    assert!(matches!(
        refused(&staged),
        Refusal::NarMismatch {
            reason: "is not the signed size",
            ..
        }
    ));
}

#[test]
fn a_nar_with_the_right_size_and_other_bytes_is_refused() {
    let staged = Staged::new();
    let path = staged.nar_path(DEP_NAR);
    let mut bytes = fs::read(&path).expect("read the NAR");
    let last = bytes.last_mut().expect("the NAR has bytes");
    *last ^= 1;
    fs::write(&path, &bytes).expect("rewrite the NAR");
    assert!(matches!(
        refused(&staged),
        Refusal::NarMismatch {
            reason: "is not the signed hash",
            ..
        }
    ));
}

#[test]
fn a_missing_nar_is_refused() {
    let staged = Staged::new();
    fs::remove_file(staged.nar_path(DEP_NAR)).expect("remove the NAR");
    assert!(matches!(
        refused(&staged),
        Refusal::NarMismatch {
            reason: "is missing",
            ..
        }
    ));
}

#[test]
fn a_nar_no_narinfo_names_is_refused() {
    let staged = Staged::new();
    fs::write(staged.nar_path(ABSENT_NAR), "x").expect("write a stray NAR");
    assert!(matches!(
        refused(&staged),
        Refusal::UnexpectedEntry { entry } if entry.starts_with("nar/")
    ));
}

#[test]
fn a_file_in_the_nar_directory_with_another_name_is_refused() {
    let staged = Staged::new();
    fs::write(staged.root.join("nar").join("notes.txt"), "x").expect("write a file");
    assert!(matches!(
        refused(&staged),
        Refusal::UnexpectedEntry { entry } if entry == "nar/notes.txt"
    ));
}

#[test]
fn a_narinfo_whose_file_name_is_not_a_hash_is_refused() {
    let staged = Staged::new();
    fs::write(staged.root.join("notes.narinfo"), "x").expect("write a file");
    assert!(matches!(
        refused(&staged),
        Refusal::UnexpectedEntry { entry } if entry == "notes.narinfo"
    ));
}

#[test]
fn a_cache_with_no_nar_directory_is_refused() {
    let staged = Staged::new();
    fs::remove_dir_all(staged.root.join("nar")).expect("remove the directory");
    assert!(matches!(
        refused(&staged),
        Refusal::Malformed {
            field: "nar",
            reason: "is missing"
        }
    ));
}

/// Someone holding another link to a NAR could change it after it was checked.
#[test]
fn a_hard_linked_nar_is_refused() {
    let staged = Staged::new();
    let other = staged.root.with_file_name("other-link");
    fs::hard_link(staged.nar_path(DEP_NAR), other).expect("link the NAR");
    assert!(matches!(refused(&staged), Refusal::HardLinked { .. }));
}

#[test]
fn a_cache_over_the_byte_limit_is_refused_by_its_signed_sizes() {
    let staged = Staged::new();
    let total = check(&staged.root).expect("verifies").nar_bytes();
    // Damaging a NAR shows the limit is applied first: no hash is reached.
    let path = staged.nar_path(DEP_NAR);
    let mut bytes = fs::read(&path).expect("read the NAR");
    bytes[0] ^= 1;
    fs::write(&path, &bytes).expect("rewrite the NAR");

    let keys = trusted();
    let roots = common::roots();
    let refusal = verify_staged(
        &staged.root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: total - 1,
        },
    )
    .expect_err("one byte over the limit");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "publication",
            ..
        }
    ));
}

#[test]
fn a_cache_at_exactly_the_byte_limit_is_accepted() {
    let staged = Staged::new();
    let total = check(&staged.root).expect("verifies").nar_bytes();
    let keys = trusted();
    let roots = common::roots();
    verify_staged(
        &staged.root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: total,
        },
    )
    .expect("the limit is inclusive");
}

// Which build this is.

/// A valid signature cannot show which build a path belongs to: a team's key signs all it
/// builds. So a directory with nothing in it must not pass.
#[test]
fn an_empty_cache_is_refused_because_its_root_is_missing() {
    let staged = Staged::new();
    for entry in fs::read_dir(&staged.root).expect("list the cache") {
        let path = entry.expect("read an entry").path();
        if path
            .extension()
            .is_some_and(|extension| extension == "narinfo")
        {
            fs::remove_file(path).expect("remove a narinfo");
        }
    }
    for entry in fs::read_dir(staged.root.join("nar")).expect("list the NARs") {
        fs::remove_file(entry.expect("read an entry").path()).expect("remove a NAR");
    }
    assert!(matches!(refused(&staged), Refusal::MissingRoot { .. }));
}

/// With no narinfos and no roots, the closure check has nothing to find, so only the check
/// for empty roots can refuse this.
#[test]
fn no_roots_are_refused_even_for_an_empty_cache() {
    let staged = Staged::new();
    for entry in fs::read_dir(&staged.root).expect("list the cache") {
        let path = entry.expect("read an entry").path();
        if path
            .extension()
            .is_some_and(|extension| extension == "narinfo")
        {
            fs::remove_file(path).expect("remove a narinfo");
        }
    }
    for entry in fs::read_dir(staged.root.join("nar")).expect("list the NARs") {
        fs::remove_file(entry.expect("read an entry").path()).expect("remove a NAR");
    }
    let keys = trusted();
    let roots = BTreeSet::new();
    let refusal = verify_staged(
        &staged.root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: u64::MAX,
        },
    )
    .expect_err("nothing was expected");
    assert!(matches!(refusal, Refusal::Malformed { field: "roots", .. }));
}

/// Top's closure is top and dep, so multi and src belong to something else.
#[test]
fn a_path_outside_the_closure_of_the_roots_is_refused() {
    let staged = Staged::new();
    let keys = trusted();
    let roots = BTreeSet::from([store_path(TOP, "top")]);
    let refusal = verify_staged(
        &staged.root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: u64::MAX,
        },
    )
    .expect_err("multi and src are not top's");
    assert!(
        matches!(refusal, Refusal::UnexpectedPath { .. }),
        "{refusal}"
    );
}

#[test]
fn a_closure_missing_a_reference_is_refused() {
    let staged = Staged::new();
    fs::remove_file(staged.narinfo_path(DEP)).expect("remove the narinfo");
    fs::remove_file(staged.nar_path(DEP_NAR)).expect("remove the NAR");
    assert!(matches!(
        refused(&staged),
        Refusal::MissingReference { reference, .. } if reference.contains(DEP)
    ));
}

/// A narinfo validly signed for one path, filed under another's hash, would make Nix
/// fetch the wrong path's metadata.
#[test]
fn a_narinfo_filed_under_another_paths_hash_is_refused() {
    let staged = Staged::new();
    let misfiled = "0000000000000000000000000000000a";
    fs::rename(staged.narinfo_path(DEP), staged.narinfo_path(misfiled)).expect("rename");
    assert!(matches!(refused(&staged), Refusal::Misfiled { .. }));
}

// The directory.

#[test]
fn an_extra_file_is_refused() {
    let staged = Staged::new();
    fs::write(staged.root.join("notes.txt"), "hello").expect("write an extra file");
    assert!(matches!(
        refused(&staged),
        Refusal::UnexpectedEntry { entry } if entry == "notes.txt"
    ));
}

/// Real Nix creates `log` and `build-trace-v2` empty, so empty is accepted. A file in one
/// is covered by no signature, so it is not.
#[test]
fn a_file_in_a_directory_nix_leaves_empty_is_refused() {
    for directory in ["log", "build-trace-v2"] {
        let staged = Staged::new();
        fs::write(staged.root.join(directory).join("x"), "hello").expect("write a file");
        assert!(
            matches!(refused(&staged), Refusal::UnexpectedEntry { entry } if entry == directory),
            "{directory}"
        );
    }
}

#[test]
fn a_file_where_nix_leaves_an_empty_directory_is_refused() {
    let staged = Staged::new();
    fs::remove_dir(staged.root.join("log")).expect("remove the directory");
    fs::write(staged.root.join("log"), "hello").expect("write a file in its place");
    assert!(matches!(
        refused(&staged),
        Refusal::WrongFileType { entry } if entry == "log"
    ));
}

#[test]
fn a_symlinked_narinfo_is_refused() {
    let staged = Staged::new();
    let path = staged.narinfo_path(DEP);
    let moved = staged.root.with_file_name("outside.narinfo");
    fs::rename(&path, &moved).expect("move the narinfo out");
    symlink(&moved, &path).expect("link it back");
    assert!(matches!(refused(&staged), Refusal::WrongFileType { .. }));
}

#[test]
fn a_symlinked_nar_is_refused() {
    let staged = Staged::new();
    let path = staged.nar_path(DEP_NAR);
    let moved = staged.root.with_file_name("outside.nar");
    fs::rename(&path, &moved).expect("move the NAR out");
    symlink(&moved, &path).expect("link it back");
    assert!(matches!(refused(&staged), Refusal::WrongFileType { .. }));
}

#[test]
fn a_symlinked_nar_directory_is_refused() {
    let staged = Staged::new();
    let path = staged.root.join("nar");
    let moved = staged.root.with_file_name("outside-nar");
    fs::rename(&path, &moved).expect("move the directory out");
    symlink(&moved, &path).expect("link it back");
    assert!(matches!(refused(&staged), Refusal::WrongFileType { .. }));
}

#[test]
fn a_symlinked_cache_directory_is_refused_with_or_without_a_trailing_slash() {
    let staged = Staged::new();
    let link = staged.root.with_file_name("link");
    symlink(&staged.root, &link).expect("link the cache");
    let slashed = std::path::PathBuf::from(format!("{}/", link.display()));
    for path in [&link, &slashed] {
        let refusal = check(path).expect_err("a symlink is not a directory");
        assert!(
            matches!(refusal, Refusal::WrongFileType { .. }),
            "{path:?}: {refusal}"
        );
    }
}

/// Every line here is one that is accepted, so only the size limit can refuse this.
#[test]
fn an_oversized_cache_info_is_refused() {
    let staged = Staged::new();
    let text = format!("StoreDir: /nix/store\n{}", "Priority: 30\n".repeat(1000));
    fs::write(staged.root.join("nix-cache-info"), text).expect("rewrite");
    assert!(matches!(
        refused(&staged),
        Refusal::Malformed {
            field: "cache file",
            reason: "is too large"
        }
    ));
}

#[test]
fn an_unknown_field_in_the_cache_info_is_refused() {
    let staged = Staged::new();
    fs::write(
        staged.root.join("nix-cache-info"),
        "StoreDir: /nix/store\nOther: x\n",
    )
    .expect("rewrite");
    assert!(matches!(
        refused(&staged),
        Refusal::Malformed {
            reason: "has an unknown field",
            ..
        }
    ));
}

#[test]
fn a_cache_for_another_store_directory_is_refused() {
    let staged = Staged::new();
    fs::write(
        staged.root.join("nix-cache-info"),
        "StoreDir: /other/store\n",
    )
    .expect("rewrite");
    assert!(matches!(
        refused(&staged),
        Refusal::Malformed {
            reason: "names another store",
            ..
        }
    ));
}

#[test]
fn a_cache_info_naming_no_store_is_refused() {
    let staged = Staged::new();
    fs::write(staged.root.join("nix-cache-info"), "Priority: 30\n").expect("rewrite");
    assert!(matches!(
        refused(&staged),
        Refusal::Malformed {
            reason: "names no store",
            ..
        }
    ));
}

#[test]
fn a_cache_with_no_cache_info_is_refused() {
    let staged = Staged::new();
    fs::remove_file(staged.root.join("nix-cache-info")).expect("remove");
    assert!(matches!(
        refused(&staged),
        Refusal::Malformed {
            field: "nix-cache-info",
            reason: "is missing"
        }
    ));
}

// The form of a narinfo.

#[test]
fn a_compressed_narinfo_real_nix_wrote_is_refused() {
    let refusal = NarInfo::parse(&xz_narinfo()).expect_err("xz is not accepted");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "Compression",
            reason: "must be none"
        }
    ));
}

/// Everything else says uncompressed, so only the compression check can refuse this.
#[test]
fn a_compression_field_alone_is_enough_to_refuse() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(DEP), "Compression", "xz");
    NarInfo::parse(&text).expect_err("xz is not accepted");
}

#[test]
fn a_url_naming_another_file_is_refused() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(TOP), "URL", &format!("nar/{DEP_NAR}.nar"));
    let refusal = NarInfo::parse(&text).expect_err("URL is not signed, so it may not vary");
    assert!(matches!(refusal, Refusal::Malformed { field: "URL", .. }));
}

#[test]
fn a_url_escaping_the_cache_is_refused() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(TOP), "URL", "../../etc/passwd");
    let refusal = NarInfo::parse(&text).expect_err("URL may not leave the cache");
    assert!(matches!(refusal, Refusal::Malformed { field: "URL", .. }));
}

#[test]
fn an_unknown_field_is_refused() {
    let staged = Staged::new();
    let text = format!("{}System: x86_64-linux\n", staged.narinfo(DEP));
    let refusal = NarInfo::parse(&text).expect_err("unknown fields are refused");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            reason: "has an unknown field",
            ..
        }
    ));
}

/// Two `NarHash` lines would let a reader and Nix disagree about which one counts.
#[test]
fn a_repeated_field_is_refused() {
    let staged = Staged::new();
    let text = staged.narinfo(DEP);
    let line = text
        .lines()
        .find(|line| line.starts_with("NarHash: "))
        .expect("the narinfo has a hash");
    let repeated = format!("{text}{line}\n");
    let refusal = NarInfo::parse(&repeated).expect_err("repeated fields are refused");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "NarHash",
            reason: "appears twice"
        }
    ));
}

#[test]
fn a_file_hash_differing_from_the_nar_hash_is_refused() {
    let staged = Staged::new();
    let text = replace_field(
        &staged.narinfo(TOP),
        "FileHash",
        &format!("sha256:{DEP_NAR}"),
    );
    let refusal = NarInfo::parse(&text).expect_err("uncompressed hashes must match");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "FileHash",
            ..
        }
    ));
}

#[test]
fn a_file_size_differing_from_the_nar_size_is_refused() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(DEP), "FileSize", "1");
    let refusal = NarInfo::parse(&text).expect_err("uncompressed sizes must match");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "FileSize",
            ..
        }
    ));
}

#[test]
fn a_hash_in_another_algorithm_is_refused() {
    let staged = Staged::new();
    let hash = NarInfo::parse(&staged.narinfo(DEP))
        .expect("parse the fixture")
        .nar_hash()
        .to_string();
    let text = replace_field(&staged.narinfo(DEP), "NarHash", &format!("md5:{hash}"));
    let refusal = NarInfo::parse(&text).expect_err("only sha256 is signed here");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "NarHash",
            reason: "must be sha256"
        }
    ));
}

/// With both sizes zero, only the zero check can refuse this.
#[test]
fn a_zero_nar_size_is_refused() {
    let staged = Staged::new();
    let text = replace_field(&staged.narinfo(DEP), "NarSize", "0");
    let text = replace_field(&text, "FileSize", "0");
    let refusal = NarInfo::parse(&text).expect_err("Nix cannot sign an unknown size");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "NarSize",
            reason: "must not be zero"
        }
    ));
}

#[test]
fn a_size_not_in_canonical_form_is_refused() {
    let staged = Staged::new();
    let info = NarInfo::parse(&staged.narinfo(DEP)).expect("parse the fixture");
    for spelling in [
        format!("0{}", info.nar_size()),
        format!("+{}", info.nar_size()),
    ] {
        let text = replace_field(&staged.narinfo(DEP), "NarSize", &spelling);
        let refusal = NarInfo::parse(&text).expect_err("one size has one spelling");
        assert!(
            matches!(
                refusal,
                Refusal::Malformed {
                    field: "NarSize",
                    ..
                }
            ),
            "{spelling}: {refusal}"
        );
    }
}

#[test]
fn a_reference_listed_twice_is_refused() {
    let staged = Staged::new();
    let name = format!("{DEP}-hearth-fixture-dep");
    let text = replace_field(
        &staged.narinfo(TOP),
        "References",
        &format!("{name} {name}"),
    );
    let refusal = NarInfo::parse(&text).expect_err("references are a set");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "References",
            ..
        }
    ));
}

#[test]
fn a_store_path_outside_the_store_is_refused() {
    let staged = Staged::new();
    let text = replace_field(
        &staged.narinfo(DEP),
        "StorePath",
        &format!("/other/store/{DEP}-hearth-fixture-dep"),
    );
    let refusal = NarInfo::parse(&text).expect_err("only one store directory is signed");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            field: "store path",
            ..
        }
    ));
}

#[test]
fn a_narinfo_with_no_final_newline_is_refused() {
    let staged = Staged::new();
    let text = staged.narinfo(DEP);
    let refusal = NarInfo::parse(text.trim_end()).expect_err("a truncated file is refused");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            reason: "does not end with a newline",
            ..
        }
    ));
}

#[test]
fn a_narinfo_cut_off_mid_line_is_refused() {
    let staged = Staged::new();
    let text = staged.narinfo(DEP);
    let cut = text.find("NarSize").expect("the narinfo has a size") + 3;
    NarInfo::parse(&format!("{}\n", &text[..cut])).expect_err("a cut file is refused");
}

#[test]
fn an_oversized_narinfo_is_refused_before_it_is_parsed() {
    let oversized = "x".repeat(MAX_NARINFO_BYTES + 1);
    let refusal = NarInfo::parse(&oversized).expect_err("too large");
    assert!(matches!(
        refusal,
        Refusal::Malformed {
            reason: "is too large",
            ..
        }
    ));
}

// Store path names follow Nix's rule.

#[test]
fn names_nix_allows_are_allowed_and_names_it_reserves_are_not() {
    let hash = DEP;
    for name in [".gitignore", ".envrc", "..a", "a.b-c_d+e?f=g"] {
        StorePath::from_base_name(&format!("{hash}-{name}"))
            .unwrap_or_else(|refusal| panic!("{name}: {refusal}"));
    }
    let too_long = "a".repeat(212);
    for name in [
        "",
        ".",
        "..",
        ".-x",
        "..-x",
        "a/b",
        "a b",
        "a\nb",
        too_long.as_str(),
    ] {
        assert!(
            StorePath::from_base_name(&format!("{hash}-{name}")).is_err(),
            "{name:?}"
        );
    }
    assert!(StorePath::from_base_name(&format!("{MULTI}x-name")).is_err());
    assert!(StorePath::from_base_name(&format!("{}-name", "e".repeat(32))).is_err());
}
