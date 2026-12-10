use std::collections::{BTreeMap, BTreeSet};

use super::{metadata, strings, workspace_root};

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

const TEST_BINARY_EXCEPTIONS: [(&str, usize); 1] = [("garcon-cli", 3)];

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

fn lint_levels(manifest: &str, table: &str) -> BTreeMap<String, String> {
    let mut tool = None;
    let mut levels = BTreeMap::new();
    for line in manifest.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            tool = header
                .strip_suffix(']')
                .and_then(|header| header.strip_prefix(table))
                .and_then(|rest| rest.strip_prefix('.'))
                .map(str::to_owned);
        } else if let Some(tool) = &tool
            && !line.starts_with('#')
            && let Some((lint, level)) = line.split_once('=')
        {
            levels.insert(format!("{tool}.{}", lint.trim()), level.replace(' ', ""));
        }
    }
    levels
}

#[test]
fn the_native_client_denies_the_workspace_lints() {
    assert_eq!(
        lint_levels(
            "[workspace.lints.clippy]\ntodo = \"deny\"\n\n[profile.dev]\ndebug = 0\n",
            "workspace.lints"
        ),
        BTreeMap::from([("clippy.todo".to_owned(), "\"deny\"".to_owned())])
    );
    let workspace = std::fs::read_to_string(workspace_root().join("Cargo.toml")).unwrap();
    let native =
        std::fs::read_to_string(workspace_root().join("native/src-tauri/Cargo.toml")).unwrap();
    let expected = lint_levels(&workspace, "workspace.lints");
    assert!(!expected.is_empty());
    assert_eq!(
        lint_levels(&native, "lints"),
        expected,
        "native/src-tauri is its own workspace, so its [lints] tables repeat \
         [workspace.lints]; keep the two equal"
    );
}
