use super::syntax::Source;
use super::{crates_root, metadata, provider_source_roots, rust_sources, strings};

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
    assert!(!Source::at("garcon-agents-common/src/lib.rs").declares_module("legacy"));
    for root in provider_source_roots() {
        assert!(
            rust_sources(&root)
                .iter()
                .any(|path| Source::read(path).implements("AgentIntegrationDefinition")),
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
        let source = Source::read(&path);
        let whole = source.whole();
        for name in &imports {
            let cited = whole.mentions(name);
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
            .map(|path| Source::read(path))
            .collect::<Vec<_>>();
        let offers_single_query = |source: &Source| {
            source
                .production()
                .field_values("single_query")
                .into_iter()
                .any(|value| matches!(
                    value,
                    syn::Expr::Call(call)
                        if matches!(&*call.func, syn::Expr::Path(path) if path.path.is_ident("Some"))
                ))
        };
        if !sources.iter().any(offers_single_query) {
            continue;
        }
        adapters += 1;
        assert!(
            sources.iter().any(|source| {
                let production = source.production();
                !production
                    .function_calls("single_query_runtime_options", false)
                    .is_empty()
                    || !production
                        .function_calls("single_query_cli_options", false)
                        .is_empty()
                    || root.ends_with("garcon-agent-direct/src")
                        && !production
                            .struct_literals("DirectSingleQueryOptions")
                            .is_empty()
            }),
            "{root:?}"
        );
    }
    assert!(adapters > 0);
    let direct = Source::at("garcon-agent-direct/src/integration.rs");
    let production = direct.production();
    let [controls] = production.struct_literals("DirectSingleQueryOptions")[..] else {
        panic!("the direct integration builds its single query options once");
    };
    for (field, value) in [
        ("model", "request.model"),
        ("thinking_mode", "request.thinking_mode"),
        ("timeout_ms", "request.timeout_ms"),
        ("signal", "request.signal"),
    ] {
        assert!(
            controls.fields.iter().any(|control| {
                matches!(&control.member, syn::Member::Named(name) if name == field)
                    && production.contains_within(&control.expr, value)
            }),
            "{field}: {value}"
        );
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
    let contract_and_primitive_dependencies = [
        "async-trait",
        "futures",
        "garcon-base",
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
            dependency["kind"] == "dev" || contract_and_primitive_dependencies.contains(&name),
            "The provider interface depends on {name}, outside the contract and shared primitives",
        );
    }
}
