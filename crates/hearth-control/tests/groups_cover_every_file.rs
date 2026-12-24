//! Every test file runs in exactly one test binary. Cargo does not look for
//! them (`autotests = false`), so a file that no group names would never
//! compile or run, and nothing else would say so.

use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn every_test_file_is_in_exactly_one_binary() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root.join("tests")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path.file_stem().unwrap().to_string_lossy().into_owned());
        }
    }
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let binaries: Vec<&str> = manifest
        .split("[[test]]\n")
        .skip(1)
        .filter_map(|table| table.strip_prefix("name = \"")?.split('"').next())
        .collect();
    assert!(!binaries.is_empty(), "no [[test]] tables in Cargo.toml");

    let mut named: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for binary in binaries {
        named.entry(binary.to_owned()).or_default().push(binary);
        let source = root.join("tests").join(format!("{binary}.rs"));
        // Only a group's own modules: a file's private ones are not test files.
        if binary.starts_with("it_") {
            for line in std::fs::read_to_string(source).unwrap().lines() {
                if let Some(module) = line.strip_prefix("mod ").and_then(|l| l.strip_suffix(';')) {
                    named.entry(module.to_owned()).or_default().push(binary);
                }
            }
        }
    }
    let problems: Vec<String> = files
        .iter()
        .filter_map(|file| match named.get(file).map(Vec::as_slice) {
            Some([_]) => None,
            Some(many) => Some(format!("{file}.rs is in {many:?}")),
            None => Some(format!(
                "{file}.rs is in no binary: add `mod {file};` to a tests/it_*.rs"
            )),
        })
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
