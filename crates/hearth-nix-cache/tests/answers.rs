//! What a reader may send. Stock Nix acts on fields no signature covers, so only verified
//! fields may reach it, and a request is answered only from the publication it asks about.

mod common;

use std::fs;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{DEP, DEP_NAR, MULTI, SRC, Staged, TOP, check, trusted};
use ed25519_dalek::{Signer, SigningKey};
use hearth_nix_cache::{
    Answer, Expected, NarInfo, PublicKey, Refusal, Request, StorePath, TrustedKeys, verify_staged,
};
use tempfile::TempDir;

fn text_answer(publication: &hearth_nix_cache::Publication, path: &str) -> String {
    let request = Request::parse(path).expect("a form a reader serves");
    match publication.answer(&request) {
        Some(Answer::Text(text)) => text,
        other => panic!("{path}: {other:?}"),
    }
}

#[test]
fn a_rendered_narinfo_verifies_and_keeps_its_fingerprint() {
    let staged = Staged::new();
    let publication = check(&staged.root).expect("real Nix's cache verifies");
    for hash in [TOP, MULTI, DEP, SRC] {
        let original = NarInfo::parse(&staged.narinfo(hash)).expect("parse real Nix's narinfo");
        let rendered = text_answer(&publication, &format!("{hash}.narinfo"));
        let parsed = NarInfo::parse(&rendered).expect("what is served parses");
        assert_eq!(parsed.fingerprint(), original.fingerprint(), "{hash}");
        parsed.verify(&trusted()).expect("what is served verifies");
    }
}

/// Each of these passed an earlier version of this crate. On stock Nix 2.35.2 a false `CA`
/// fails the substitution, or stops the process on an assertion when the path refers to
/// itself, and an unparsable `Priority` fails opening the cache.
#[test]
fn fields_no_signature_covers_never_reach_a_client() {
    let staged = Staged::new();
    staged.append_narinfo(MULTI, &format!("CA: text:sha256:{}", "0".repeat(52)));
    staged.append_narinfo(TOP, "CA: hello");
    let other_key = format!("Sig: someone@else:{}==", "A".repeat(86));
    staged.append_narinfo(TOP, &other_key);
    fs::write(
        staged.root.join("nix-cache-info"),
        "StoreDir: /nix/store\nPriority: \nWantMassQuery: x\n",
    )
    .expect("rewrite the cache info");

    let publication = check(&staged.root).expect("none of these is signed, so none can refuse");

    for hash in [TOP, MULTI, DEP, SRC] {
        let rendered = text_answer(&publication, &format!("{hash}.narinfo"));
        assert!(!rendered.contains("CA:"), "{rendered}");
        assert!(!rendered.contains("Deriver:"), "{rendered}");
        assert!(!rendered.contains("someone@else"), "{rendered}");
        assert_eq!(rendered.matches("Sig: ").count(), 1, "{rendered}");
    }
    assert_eq!(
        text_answer(&publication, "nix-cache-info"),
        "StoreDir: /nix/store\n"
    );
}

#[test]
fn a_nar_is_answered_with_its_signed_size() {
    let staged = Staged::new();
    let publication = check(&staged.root).expect("real Nix's cache verifies");
    let request = Request::parse(&format!("nar/{DEP_NAR}.nar")).expect("a NAR's path parses");
    let bytes = fs::read(staged.nar_path(DEP_NAR)).expect("read the NAR");
    assert!(matches!(
        publication.answer(&request),
        Some(Answer::Nar { size, .. }) if size == bytes.len() as u64
    ));
}

/// A valid-looking request for something this publication does not hold is not found,
/// whatever the directory holds: another team's path looks exactly like this.
#[test]
fn a_path_outside_the_publication_has_no_answer() {
    let staged = Staged::new();
    let publication = check(&staged.root).expect("real Nix's cache verifies");
    let absent_path = Request::parse(&format!("{}.narinfo", "0".repeat(32))).expect("valid form");
    let absent_nar = Request::parse(&format!("nar/{}.nar", "0".repeat(52))).expect("valid form");
    assert_eq!(publication.answer(&absent_path), None);
    assert_eq!(publication.answer(&absent_nar), None);
}

#[test]
fn the_total_size_counts_the_signed_nar_sizes() {
    let staged = Staged::new();
    let publication = check(&staged.root).expect("real Nix's cache verifies");
    let on_disk: u64 = fs::read_dir(staged.root.join("nar"))
        .expect("list the NARs")
        .map(|entry| {
            entry
                .expect("read an entry")
                .metadata()
                .expect("read a size")
                .len()
        })
        .sum();
    assert!(on_disk > 0, "real NARs have bytes");
    assert_eq!(publication.nar_bytes(), on_disk);
}

#[test]
fn a_narrower_root_needs_a_narrower_cache() {
    let staged = Staged::new();
    fs::remove_file(staged.narinfo_path(MULTI)).expect("remove");
    fs::remove_file(staged.narinfo_path(SRC)).expect("remove");
    let info_multi_nar = "0fvzh8d66yyn70rhx4pl6q4bixx8px4yfrkljsc8rfn80jlhbjz1";
    let info_src_nar = "1fh8i0lz2kr7w0mfxsr9py36j1xc43kj3gvk529dj1qq8jxfy0sb";
    fs::remove_file(staged.nar_path(info_multi_nar)).expect("remove");
    fs::remove_file(staged.nar_path(info_src_nar)).expect("remove");
    let keys = trusted();
    let roots = std::collections::BTreeSet::from([StorePath::from_base_name(&format!(
        "{TOP}-hearth-fixture-top"
    ))
    .expect("valid")]);
    let publication = verify_staged(
        &staged.root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: u64::MAX,
        },
    )
    .expect("top and dep are the closure of top");
    assert_eq!(publication.paths().len(), 2);
}

/// Two store paths can have identical bytes. Real Nix then writes one NAR file, so signing
/// happens here: the fixture has no such pair.
#[test]
fn a_nar_two_paths_share_is_counted_once() {
    let staged = Staged::new();
    let dep = staged.narinfo(DEP);
    let nar = fs::read(staged.nar_path(DEP_NAR)).expect("read the NAR");

    let signing = SigningKey::from_bytes(&[7u8; 32]);
    let public = format!(
        "test-1:{}",
        STANDARD.encode(signing.verifying_key().to_bytes())
    );
    let key: PublicKey = public.parse().expect("parse the test key");
    let keys = TrustedKeys::new([key]).expect("one key has no duplicate");

    let dir = TempDir::new().expect("create a temporary directory");
    fs::create_dir(dir.path().join("nar")).expect("create the NAR directory");
    fs::write(dir.path().join("nix-cache-info"), "StoreDir: /nix/store\n").expect("write");
    fs::write(dir.path().join(format!("nar/{DEP_NAR}.nar")), &nar).expect("write the NAR");

    let mut roots = std::collections::BTreeSet::new();
    for (hash, name) in [
        ("0000000000000000000000000000000a", "shared-a"),
        ("0000000000000000000000000000000b", "shared-b"),
    ] {
        let unsigned: String = dep
            .lines()
            .filter(|line| !line.starts_with("Sig: ") && !line.starts_with("Deriver: "))
            .map(|line| {
                if line.starts_with("StorePath: ") {
                    format!("StorePath: /nix/store/{hash}-{name}\n")
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        let fingerprint = NarInfo::parse(&unsigned)
            .expect("the form is valid")
            .fingerprint();
        let signature = STANDARD.encode(signing.sign(fingerprint.as_bytes()).to_bytes());
        fs::write(
            dir.path().join(format!("{hash}.narinfo")),
            format!("{unsigned}Sig: test-1:{signature}\n"),
        )
        .expect("write a narinfo");
        roots.insert(StorePath::from_base_name(&format!("{hash}-{name}")).expect("valid"));
    }

    let publication = verify_staged(
        dir.path(),
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: nar.len() as u64,
        },
    )
    .expect("two paths may share one NAR, within a limit of its size");
    assert_eq!(publication.paths().len(), 2);
    assert_eq!(publication.nar_bytes(), nar.len() as u64);

    let out = dir.path().with_extension("view");
    publication
        .write_view(dir.path(), &out)
        .expect("a shared NAR is copied once");
    fs::remove_dir_all(&out).expect("remove the view");
}

fn view_of(staged: &Staged) -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().expect("create a temporary directory");
    let out = dir.path().join("view");
    check(&staged.root)
        .expect("the cache verifies")
        .write_view(&staged.root, &out)
        .expect("write the view");
    (dir, out)
}

/// The directory to publish holds only what a signature or a check stands behind, and it
/// passes the same check itself.
#[test]
fn the_view_holds_only_verified_metadata_and_verifies_again() {
    let staged = Staged::new();
    staged.append_narinfo(TOP, "CA: hello");
    fs::write(
        staged.root.join("nix-cache-info"),
        "StoreDir: /nix/store\nPriority: \n",
    )
    .expect("rewrite the cache info");
    let (_dir, out) = view_of(&staged);

    assert_eq!(
        fs::read_to_string(out.join("nix-cache-info")).expect("read"),
        "StoreDir: /nix/store\n"
    );
    for hash in [TOP, MULTI, DEP, SRC] {
        let text = fs::read_to_string(out.join(format!("{hash}.narinfo"))).expect("read");
        assert!(!text.contains("CA:"), "{text}");
        assert!(!text.contains("Deriver:"), "{text}");
    }
    assert!(!out.join("log").exists());
    let publication = check(&out).expect("the view verifies");
    assert_eq!(publication.paths().len(), 4);
}

#[test]
fn a_nar_changed_after_it_was_checked_is_not_copied() {
    let staged = Staged::new();
    let publication = check(&staged.root).expect("the cache verifies");
    let path = staged.nar_path(DEP_NAR);
    let mut bytes = fs::read(&path).expect("read the NAR");
    let last = bytes.last_mut().expect("the NAR has bytes");
    *last ^= 1;
    fs::write(&path, &bytes).expect("rewrite the NAR");

    let dir = TempDir::new().expect("create a temporary directory");
    let refusal = publication
        .write_view(&staged.root, &dir.path().join("view"))
        .expect_err("the copy must be checked");
    assert!(matches!(refusal, Refusal::NarMismatch { .. }), "{refusal}");
}

#[test]
fn a_view_is_never_written_over_something_that_exists() {
    let staged = Staged::new();
    let publication = check(&staged.root).expect("the cache verifies");
    let dir = TempDir::new().expect("create a temporary directory");
    let refusal = publication
        .write_view(&staged.root, dir.path())
        .expect_err("the directory exists");
    assert!(matches!(refusal, Refusal::Io { .. }), "{refusal}");
}
