//! Manifest rules: the workspace lint table, test-support features, and the
//! number of integration test binaries.

use std::collections::{BTreeMap, BTreeSet};

use super::{metadata, strings};

#[test]
fn a_test_support_feature_is_requested_only_by_a_dev_dependency() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let mut violations = Vec::new();
    for package in metadata["packages"].as_array().expect("workspace packages") {
        let Some(id) = package["id"].as_str() else {
            continue;
        };
        if !members.contains(&id) {
            continue;
        }
        for dependency in package["dependencies"].as_array().into_iter().flatten() {
            let dev_only = dependency["kind"].as_str() == Some("dev");
            let test_support = strings(&dependency["features"]).contains(&"test-support");
            if test_support && !dev_only {
                violations.push(format!(
                    "{} requests the test-support feature of {} outside a dev-dependency",
                    package["name"].as_str().unwrap_or(id),
                    dependency["name"].as_str().unwrap_or("?"),
                ));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

/// Crates allowed a third integration-test binary, each for a process of its
/// own: `http_policy` replaces the libtest harness to serve its fixture modes.
/// An entry records the exact count it allows.
const TEST_BINARY_EXCEPTIONS: [(&str, usize); 1] = [("garcon-cli", 3)];

/// Each `tests/*.rs` file or `tests/<suite>/main.rs` links its crate and
/// dev-dependencies once more, so a crate keeps its integration tests in at
/// most two binaries with one module per subject.
#[test]
fn every_crate_keeps_its_integration_tests_in_at_most_two_binaries() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let actual: BTreeMap<&str, Vec<&str>> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|package| members.contains(&package["id"].as_str().unwrap()))
        .map(|package| {
            let binaries = package["targets"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|target| strings(&target["kind"]).contains(&"test"))
                .map(|target| target["name"].as_str().unwrap())
                .collect();
            (package["name"].as_str().unwrap(), binaries)
        })
        .collect();
    let exceptions: BTreeMap<&str, usize> = TEST_BINARY_EXCEPTIONS.into_iter().collect();
    let mut violations: Vec<String> = actual
        .iter()
        .filter_map(|(krate, binaries)| {
            let found = format!(
                "{krate} has {} integration-test binaries ({})",
                binaries.len(),
                binaries.join(", ")
            );
            match exceptions.get(krate) {
                Some(&allowed) if binaries.len() != allowed => Some(format!(
                    "{found}, but TEST_BINARY_EXCEPTIONS records {allowed}"
                )),
                None if binaries.len() > 2 => Some(format!("{found}, more than 2")),
                _ => None,
            }
        })
        .collect();
    violations.extend(
        exceptions
            .keys()
            .filter(|krate| !actual.contains_key(*krate))
            .map(|krate| format!("{krate} in TEST_BINARY_EXCEPTIONS is not a workspace crate")),
    );
    assert!(
        violations.is_empty(),
        "{}\n\nA new test file joins an existing binary as a module of \
         tests/<suite>/main.rs. A test that needs a process of its own reruns its \
         binary with an exact selector rather than adding a binary.",
        violations.join("\n")
    );
}

/// Whether a manifest inherits the workspace lint table.
fn takes_workspace_lints(manifest: &str) -> bool {
    let mut in_lints = false;
    manifest.lines().map(str::trim).any(|line| {
        if line.starts_with('[') {
            in_lints = line == "[lints]";
            return false;
        }
        let line = line.replace(' ', "");
        (in_lints && line == "workspace=true") || line == "lints.workspace=true"
    })
}

#[test]
fn every_workspace_crate_takes_the_workspace_lints() {
    assert!(takes_workspace_lints(
        "[package]\nname = \"a\"\n\n[lints]\nworkspace = true\n"
    ));
    assert!(!takes_workspace_lints(
        "[lints]\n\n[dependencies]\nworkspace = true\n"
    ));
    assert!(!takes_workspace_lints("[package]\nname = \"a\"\n"));
    let metadata = metadata();
    let members: BTreeSet<&str> = strings(&metadata["workspace_members"])
        .into_iter()
        .collect();
    let missing: Vec<_> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|package| members.contains(package["id"].as_str().unwrap()))
        .filter(|package| {
            let manifest =
                std::fs::read_to_string(package["manifest_path"].as_str().unwrap()).unwrap();
            !takes_workspace_lints(&manifest)
        })
        .map(|package| package["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        missing.is_empty(),
        "these crates do not inherit [workspace.lints], so the workspace's denied \
         lints (todo!, unimplemented!, dbg! among them) do not apply to them; add \
         `[lints]` with `workspace = true` to their manifests: {missing:?}"
    );
}
