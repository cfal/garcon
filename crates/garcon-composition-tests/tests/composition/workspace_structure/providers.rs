//! Provider isolation: each integration in its own crate, composed only by the
//! executor behind the `garcon-interface` ports.

use super::{crates_root, metadata, provider_source_roots, rust_sources, source_at, strings};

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
        .filter(|name| name.starts_with("garcon-agent-"))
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
fn moves_every_provider_implementation_into_an_isolated_package() {
    let roots = provider_source_roots();
    assert!(!roots.is_empty());
    for root in roots {
        let package = root.parent().unwrap();
        assert!(package.join("Cargo.toml").is_file());
        assert!(root.join("lib.rs").is_file());
        let id = package.file_name().unwrap().to_string_lossy();
        let provider = id.strip_prefix("garcon-agent-").unwrap();
        for core in [
            "garcon-controller/src",
            "garcon-execution/src",
            "garcon-runtime/src/agents",
        ] {
            assert!(
                !crates_root().join(core).join(provider).exists(),
                "{core}/{provider}"
            );
        }
    }
    assert!(!crates_root().join("garcon-runtime/src/acp").exists());
    assert!(!crates_root().join("garcon-execution/src/direct").exists());
}

#[test]
fn uses_direct_integrations_without_a_legacy_compatibility_layer() {
    assert!(
        !crates_root()
            .join("garcon-agents-common/src/legacy")
            .exists()
    );
    assert!(!source_at("garcon-agents-common/src/lib.rs").contains("mod legacy;"));
    for root in provider_source_roots() {
        assert!(
            rust_sources(&root)
                .iter()
                .any(|path| std::fs::read_to_string(path)
                    .unwrap()
                    .contains("impl AgentIntegrationClass for ")),
            "{root:?}"
        );
    }
}

#[test]
fn imports_provider_packages_only_from_the_default_composition_module() {
    let imports: Vec<_> = provider_source_roots()
        .iter()
        .map(|root| {
            root.parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .replace('-', "_")
        })
        .collect();
    let root = crates_root().join("garcon-executor/src");
    let composition = root.join("default_agent_integrations.rs");
    for path in rust_sources(&root) {
        let source = std::fs::read_to_string(&path).unwrap();
        for name in &imports {
            let cited = source.contains(&format!("{name}::"));
            assert_eq!(cited, path == composition, "provider {name} in {path:?}");
        }
    }
}

#[test]
fn forwards_canonical_controls_through_every_single_query_integration() {
    let mut adapters = 0;
    for root in provider_source_roots() {
        let sources = rust_sources(&root)
            .iter()
            .map(|path| std::fs::read_to_string(path).unwrap())
            .collect::<Vec<_>>();
        if !sources
            .iter()
            .any(|source| source.contains("single_query: Some("))
        {
            continue;
        }
        adapters += 1;
        assert!(
            sources.iter().any(|source| {
                source.contains("single_query_runtime_options(")
                    || source.contains("single_query_cli_options(")
            }),
            "{root:?}"
        );
    }
    assert!(adapters > 0);
    let direct = source_at("garcon-agents-common/src/direct/integration.rs");
    let controls = direct
        .split_once("DirectSingleQueryOptions {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    for field in [
        "model: request.model",
        "thinking_mode: request.thinking_mode",
        "timeout_ms: request.timeout_ms",
        "signal: request.signal",
    ] {
        assert!(controls.contains(field), "{field}");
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
