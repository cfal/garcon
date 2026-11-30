//! Keeps the controller and the executor separate crate graphs (ADR-022).

use std::path::Path;
use std::process::Command;

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// Contracts and primitives either side may use.
    Shared,
    Executor,
    Controller,
    /// The CLI: an HTTP client of the controller.
    Client,
    /// Binaries and tools that compose both sides.
    Composition,
}

fn role(package: &str) -> Option<Role> {
    match package {
        "garcon-base" | "garcon-cases" | "garcon-contract" | "garcon-interface" | "garcon-js"
        | "garcon-link" | "garcon-outbound" | "garcon-tls" => Some(Role::Shared),
        "garcon-executor" | "garcon-runtime" | "garcon-agents-common" => Some(Role::Executor),
        "garcon-controller" | "garcon-stores" | "garcon-ledger" | "garcon-search"
        | "garcon-chats" | "garcon-execution" | "garcon-http" => Some(Role::Controller),
        "garcon-cli" => Some(Role::Client),
        "garcon-server" | "garcon-bench" => Some(Role::Composition),
        name if name.starts_with("garcon-agent-") => Some(Role::Executor),
        _ => None,
    }
}

fn may_depend_on(from: Role, to: Role) -> bool {
    match from {
        Role::Composition => true,
        Role::Shared | Role::Client => to == Role::Shared,
        Role::Executor => matches!(to, Role::Shared | Role::Executor),
        Role::Controller => matches!(to, Role::Shared | Role::Controller),
    }
}

/// An integration is a unit of its own (ADR-027): besides the shared crates it
/// may use only the code every integration shares, never another integration,
/// the runtime services, or the executor that hosts it.
fn integration_may_depend_on(dependency: &str) -> bool {
    role(dependency) == Some(Role::Shared) || dependency == "garcon-agents-common"
}

/// The shared crates depend on each other in one direction only (ADR-024):
/// a crate may use the ones before it in this list.
const SHARED_ORDER: [&str; 8] = [
    "garcon-js",
    "garcon-cases",
    "garcon-contract",
    "garcon-interface",
    "garcon-base",
    "garcon-tls",
    "garcon-link",
    "garcon-outbound",
];

fn shared_rank(package: &str) -> Option<usize> {
    SHARED_ORDER.iter().position(|name| *name == package)
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate lives in the workspace")
}

#[test]
fn keeps_json_persistence_modules_on_the_shared_atomic_writer() {
    for path in [
        "garcon-stores/src/auth/store.rs",
        "garcon-chats/src/store.rs",
        "garcon-stores/src/settings/store.rs",
        "garcon-stores/src/shares/store.rs",
        "garcon-chats/src/metadata_store.rs",
        "garcon-stores/src/api_providers/mod.rs",
    ] {
        let source = std::fs::read_to_string(workspace_root().join(path)).unwrap();
        let production = source.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(production.contains("json_file_store::"), "{path}");
        assert!(production.contains(".write_json_file_atomic("), "{path}");
        assert!(!production.contains("fs::write("), "{path}");
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "cargo metadata is not outside JSON, and the binary crate has no JSON dependency of its own"
)]
fn metadata() -> Value {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--manifest-path",
        ])
        .arg(workspace_root().join("Cargo.toml"))
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata prints JSON")
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

#[test]
fn every_workspace_crate_has_a_role_and_respects_it() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let name_of = |id: &str| -> Option<&str> {
        metadata["packages"]
            .as_array()?
            .iter()
            .find(|package| package["id"] == id)?["name"]
            .as_str()
    };
    let mut violations = Vec::new();
    for node in metadata["resolve"]["nodes"]
        .as_array()
        .expect("resolved dependency graph")
    {
        let id = node["id"].as_str().expect("node id");
        if !members.contains(&id) {
            continue;
        }
        let name = name_of(id).expect("workspace member is a package");
        if role(name) == Some(Role::Shared) && shared_rank(name).is_none() {
            violations.push(format!(
                "{name} is a shared crate without a place in SHARED_ORDER"
            ));
        }
        let Some(from) = role(name) else {
            violations.push(format!(
                "{name} has no role; classify it in workspace_structure.rs"
            ));
            continue;
        };
        for dependency_id in strings(&node["dependencies"]) {
            let dependency = name_of(dependency_id).expect("dependency is a package");
            if matches!(
                (name, dependency),
                ("garcon-runtime", "garcon-agents-common")
                    | ("garcon-agents-common", "reqwest")
                    | ("garcon-contract", "async-trait" | "tokio-util")
                    | ("garcon-stores", "garcon-link")
                    | (
                        "garcon-base",
                        "rustls" | "rustls-pki-types" | "webpki-roots"
                    )
            ) {
                violations.push(format!("{name} depends directly on {dependency}"));
            }
            if !members.contains(&dependency_id) {
                continue;
            }
            if let Some(to) = role(dependency)
                && !may_depend_on(from, to)
            {
                violations.push(format!(
                    "{name} ({from:?}) depends on {dependency} ({to:?})"
                ));
            }
            if let (Some(own), Some(other)) = (shared_rank(name), shared_rank(dependency))
                && other >= own
            {
                violations.push(format!(
                    "{name} depends on {dependency}, which comes after it in the shared order"
                ));
            }
            if name.starts_with("garcon-agent-") && !integration_may_depend_on(dependency) {
                violations.push(format!(
                    "{name} is an integration and depends on {dependency}"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "ADR-022 violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn provider_crates_are_composed_only_by_the_executor_in_production() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let core: Vec<_> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|package| members.contains(&package["id"].as_str().unwrap()))
        .collect();
    let providers: Vec<_> = core
        .iter()
        .filter_map(|package| package["name"].as_str())
        .filter(|name| name.starts_with("garcon-agent-") && *name != "garcon-agent-factory")
        .collect();
    assert!(!providers.is_empty());
    for package in core {
        let name = package["name"].as_str().unwrap();
        let dependencies: Vec<_> = package["dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|dependency| dependency["kind"] != "dev")
            .filter_map(|dependency| dependency["name"].as_str())
            .filter(|dependency| providers.contains(dependency))
            .collect();
        if name == "garcon-executor" {
            for provider in &providers {
                assert!(
                    dependencies.contains(provider),
                    "Executor does not compose {provider}"
                );
            }
        } else {
            assert!(
                dependencies.is_empty(),
                "{name} composes {dependencies:?} outside the executor"
            );
        }
    }
}

#[test]
fn the_public_integration_contract_does_not_load_runtime_or_storage_services() {
    let metadata = metadata();
    let interface = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "garcon-interface")
        .expect("garcon-interface belongs to the workspace");
    let contract_dependencies = [
        "async-trait",
        "futures",
        "garcon-contract",
        "garcon-js",
        "indexmap",
        "serde",
        "serde_json",
        "tokio-util",
    ];
    for dependency in interface["dependencies"].as_array().unwrap() {
        let name = dependency["name"].as_str().unwrap();
        assert!(
            dependency["kind"] == "dev" || contract_dependencies.contains(&name),
            "The provider interface depends on non-contract service {name}",
        );
    }
}

/// The single-role binaries of ADR-023.
const THIN_MAINS: [&str; 2] = [
    "garcon-executor/src/main.rs",
    "garcon-controller/src/main.rs",
];

#[test]
fn single_role_binaries_stay_thin_mains() {
    for path in THIN_MAINS {
        let main = std::fs::read_to_string(workspace_root().join(path))
            .unwrap_or_else(|error| panic!("{path} must exist: {error}"));
        let code_lines = main
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with("//"))
            .count();
        assert!(
            code_lines <= 5,
            "{path} has {code_lines} lines of code; startup belongs in the library"
        );
    }
}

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
