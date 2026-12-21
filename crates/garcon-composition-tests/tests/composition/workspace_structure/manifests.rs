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

#[test]
fn test_fixtures_are_only_ever_dev_dependencies() {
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
            let name = dependency["name"].as_str().expect("dependency name");
            if matches!(name, "garcon-cases" | "garcon-test-doubles") && dependency["kind"] != "dev"
            {
                violations.push(format!(
                    "{} depends on {name} outside its dev-dependencies",
                    package["name"].as_str().unwrap_or(id),
                ));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

fn enables_test_support(entry: &str) -> bool {
    entry == "test-support"
        || entry
            .rsplit_once('/')
            .is_some_and(|(_, feature)| feature == "test-support")
}

#[test]
fn only_a_test_support_feature_enables_another() {
    assert!(enables_test_support("test-support"));
    assert!(enables_test_support("garcon-base/test-support"));
    assert!(enables_test_support("garcon-base?/test-support"));
    assert!(!enables_test_support("dep:tempfile"));
    assert!(!enables_test_support("rusqlite/trace"));
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let mut violations = Vec::new();
    for package in metadata["packages"].as_array().expect("workspace packages") {
        if !package["id"]
            .as_str()
            .is_some_and(|id| members.contains(&id))
        {
            continue;
        }
        let name = package["name"].as_str().unwrap_or("?");
        for (feature, entries) in package["features"].as_object().into_iter().flatten() {
            if feature == "test-support" {
                continue;
            }
            for entry in strings(entries) {
                if enables_test_support(entry) {
                    violations.push(format!("{name}'s feature {feature} enables {entry}"));
                }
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

fn unsupported_lints(table: &str, number: usize, line: &str) -> String {
    format!(
        "line {number}: `{line}` declares lints in a form this test does not read; write \
         them as [{table}.<tool>] tables of `name = \"level\"` lines, or teach the test \
         the new form"
    )
}

fn lint_levels(manifest: &str, table: &str) -> Result<BTreeMap<String, String>, String> {
    let mut tool: Option<String> = None;
    let mut levels = BTreeMap::new();
    for (index, line) in manifest.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            tool = line
                .strip_prefix(&format!("[{table}."))
                .and_then(|rest| rest.strip_suffix(']'))
                .filter(|name| {
                    !name.is_empty()
                        && name
                            .chars()
                            .all(|letter| letter.is_ascii_lowercase() || letter == '_')
                })
                .map(str::to_owned);
            if tool.is_none() && line.contains("lints") {
                return Err(unsupported_lints(table, index + 1, line));
            }
        } else if let Some(tool) = &tool {
            let Some((lint, level)) = line.split_once('=') else {
                return Err(unsupported_lints(table, index + 1, line));
            };
            let (lint, level) = (lint.trim(), level.trim());
            let named = !lint.is_empty()
                && lint
                    .chars()
                    .all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-'));
            if !named || !["\"allow\"", "\"warn\"", "\"deny\"", "\"forbid\""].contains(&level) {
                return Err(unsupported_lints(table, index + 1, line));
            }
            levels.insert(format!("{tool}.{lint}"), level.trim_matches('"').to_owned());
        } else if line
            .split_once('=')
            .is_some_and(|(key, _)| key.contains("lints"))
        {
            return Err(unsupported_lints(table, index + 1, line));
        }
    }
    Ok(levels)
}

#[test]
fn lint_levels_read_the_canonical_form_and_refuse_every_other() {
    assert_eq!(
        lint_levels(
            "[workspace.lints.clippy]\ntodo = \"deny\"\n\n[profile.dev]\ndebug = 0\n",
            "workspace.lints"
        ),
        Ok(BTreeMap::from([(
            "clippy.todo".to_owned(),
            "deny".to_owned()
        )]))
    );
    for (manifest, table) in [
        ("[lints]\nrust.unsafe_code = \"allow\"\n", "lints"),
        (
            "[workspace.lints]\nclippy.todo = \"deny\"\n",
            "workspace.lints",
        ),
        (
            "[workspace]\nlints.clippy.todo = \"deny\"\n",
            "workspace.lints",
        ),
        (
            "workspace.lints.clippy.todo = \"deny\"\n",
            "workspace.lints",
        ),
        ("lints.clippy.todo = \"deny\"\n", "lints"),
        (
            "[lints.rust] # native override\nunsafe_code = \"deny\"\n",
            "lints",
        ),
        ("[ lints.clippy ]\ntodo = \"deny\"\n", "lints"),
        (
            "[lints.clippy]\npedantic = { level = \"warn\", priority = -1 }\n",
            "lints",
        ),
        (
            "[lints.clippy]\npedantic = { priority = -1, level = \"warn\" }\n",
            "lints",
        ),
        (
            "[lints.clippy.pedantic]\nlevel = \"warn\"\npriority = -1\n",
            "lints",
        ),
        ("[lints.clippy]\ntodo = 'deny'\n", "lints"),
        ("[lints.clippy]\ntodo = { level = \"deny\" }\n", "lints"),
        ("[lints.clippy]\ntodo = \"deny\" # note\n", "lints"),
        (
            "[lints.rust.unexpected_cfgs]\nlevel = \"warn\"\ncheck-cfg = [\n  'cfg(foo)',\n]\n",
            "lints",
        ),
    ] {
        assert!(lint_levels(manifest, table).is_err(), "{manifest:?}");
    }
    let base = lint_levels("[lints.clippy]\ntodo = \"deny\"\n", "lints");
    let more = lint_levels(
        "[lints.clippy]\ntodo = \"deny\"\ndbg_macro = \"deny\"\n",
        "lints",
    );
    let weaker = lint_levels("[lints.clippy]\ntodo = \"warn\"\n", "lints");
    assert_ne!(base, more);
    assert_ne!(more, base);
    assert_ne!(base, weaker);
}

#[test]
fn the_native_client_denies_the_workspace_lints() {
    let read = |path: &str, table: &str| {
        lint_levels(
            &std::fs::read_to_string(workspace_root().join(path)).unwrap(),
            table,
        )
        .unwrap_or_else(|error| panic!("{path}: {error}"))
    };
    let workspace = read("Cargo.toml", "workspace.lints");
    assert!(!workspace.is_empty());
    assert_eq!(
        read("native/src-tauri/Cargo.toml", "lints"),
        workspace,
        "native/src-tauri is its own workspace, so its [lints] tables repeat \
         [workspace.lints]; keep the two equal"
    );
}
