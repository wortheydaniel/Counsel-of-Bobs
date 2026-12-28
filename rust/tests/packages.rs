//! Keeps the list of outside libraries short.
//! If this fails, the change needs a decision, not just an edit here.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Every outside package in Cargo.lock, including the ones the approved libraries bring along.
const PACKAGES: &str = include_str!("approved-packages.txt");

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn no_new_outside_packages() {
    let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
    let used: BTreeSet<&str> = lock
        .split("[[package]]")
        .filter(|p| p.contains("\nsource = "))
        .filter_map(|p| p.split("name = \"").nth(1)?.split('"').next())
        .collect();
    let approved: BTreeSet<&str> = PACKAGES.lines().filter(|l| !l.is_empty()).collect();
    assert!(!used.is_empty(), "couldn't read Cargo.lock");
    assert_eq!(used, approved, "the outside packages changed");
}
