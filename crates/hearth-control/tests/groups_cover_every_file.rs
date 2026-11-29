//! Every test file is in exactly one group binary. The integration tests are
//! grouped by hand (`tests/groups/`), and a file no group names would never
//! compile or run.

use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn every_test_file_is_in_exactly_one_group() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut named: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in std::fs::read_dir(tests.join("groups")).unwrap() {
        let path = entry.unwrap().path();
        let group = path.file_stem().unwrap().to_string_lossy().into_owned();
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            if let Some(file) = line
                .strip_prefix("#[path = \"../")
                .and_then(|l| l.strip_suffix(".rs\"]"))
            {
                named
                    .entry(file.to_owned())
                    .or_default()
                    .push(group.clone());
            }
        }
    }
    let mut problems = Vec::new();
    for entry in std::fs::read_dir(&tests).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            let file = path.file_stem().unwrap().to_string_lossy().into_owned();
            match named.get(&file).map(Vec::len) {
                Some(1) => {}
                Some(n) => problems.push(format!("{file}.rs is in {n} groups")),
                None => problems.push(format!("{file}.rs is in no group under tests/groups/")),
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
