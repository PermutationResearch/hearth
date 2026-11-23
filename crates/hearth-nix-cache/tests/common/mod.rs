//! The fixture real Nix wrote, and copies of it for a test to damage.

#![allow(dead_code, reason = "each test binary uses a different part of this")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use hearth_nix_cache::{
    Expected, PublicKey, Publication, Refusal, StorePath, TrustedKeys, verify_staged,
};
use tempfile::TempDir;

/// Four store paths. `multi` refers to `top`, `dep`, `src` and itself; `top` refers to
/// `dep`. `src` is content-addressed.
pub const TOP: &str = "8qjk5pmi6bvyggx713rskvcdnbmcn37b";
pub const MULTI: &str = "p9davpd4xl88fabsh90hgaf941m5l906";
pub const DEP: &str = "x5il8rfkil9s4xxw828aikg1kn6lzqhs";
pub const SRC: &str = "y7knyhkfzqj25rybw9zbhi1hdap49i3h";
pub const DEP_NAR: &str = "13w19wwvpfqyfq1fixzqjphj7dil4vlv9gada02f9kpl04qnmkw4";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real-nix-2.35.2")
}

pub fn trusted() -> TrustedKeys {
    let text = fs::read_to_string(fixture().join("trusted.pub")).expect("read the fixture's key");
    let key: PublicKey = text
        .trim()
        .parse()
        .expect("parse the key real Nix generated");
    TrustedKeys::new([key]).expect("one key has no duplicate")
}

pub fn store_path(hash: &str, name: &str) -> StorePath {
    StorePath::from_base_name(&format!("{hash}-hearth-fixture-{name}"))
        .expect("the fixture's path is valid")
}

/// The output of the build the fixture holds: its closure is the whole cache.
pub fn roots() -> BTreeSet<StorePath> {
    BTreeSet::from([store_path(MULTI, "multi")])
}

/// Checks a cache against what the fixture's build should be.
pub fn check(root: &Path) -> Result<Publication, Refusal> {
    let keys = trusted();
    let roots = roots();
    verify_staged(
        root,
        &Expected {
            roots: &roots,
            keys: &keys,
            max_nar_bytes: u64::MAX,
        },
    )
}

pub fn xz_narinfo() -> String {
    let path = fixture().join("xz").join(format!("{TOP}.narinfo"));
    fs::read_to_string(path).expect("read the compressed narinfo")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create a directory in the copy");
    for entry in fs::read_dir(from).expect("list the fixture") {
        let entry = entry.expect("read a fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("read a type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy a fixture file");
        }
    }
}

/// A private, writable copy of the signed cache.
pub struct Staged {
    _dir: TempDir,
    pub root: PathBuf,
}

impl Staged {
    pub fn new() -> Self {
        let dir = TempDir::new().expect("create a temporary directory");
        let root = dir.path().join("cache");
        copy_tree(&fixture().join("plain"), &root);
        // Real Nix also wrote these, empty. Git cannot hold an empty directory, so a test
        // that skipped this would pass on a cache real Nix never writes.
        for empty in ["log", "build-trace-v2"] {
            fs::create_dir(root.join(empty)).expect("create an empty directory");
        }
        Self { _dir: dir, root }
    }

    pub fn narinfo_path(&self, hash: &str) -> PathBuf {
        self.root.join(format!("{hash}.narinfo"))
    }

    pub fn nar_path(&self, hash: &str) -> PathBuf {
        self.root.join("nar").join(format!("{hash}.nar"))
    }

    pub fn narinfo(&self, hash: &str) -> String {
        fs::read_to_string(self.narinfo_path(hash)).expect("read a narinfo")
    }

    pub fn write_narinfo(&self, hash: &str, text: &str) {
        fs::write(self.narinfo_path(hash), text).expect("write a narinfo");
    }

    pub fn append_narinfo(&self, hash: &str, line: &str) {
        let text = format!("{}{line}\n", self.narinfo(hash));
        self.write_narinfo(hash, &text);
    }
}
