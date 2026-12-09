//! Keeps the controller and the executor separate crate graphs (ADR-022),
//! with Local only ever composed as the managed worker (ADR-037).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use syn::visit::Visit;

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
        "garcon-base" | "garcon-cases" | "garcon-contract" | "garcon-interface" | "garcon-ipc"
        | "garcon-js" | "garcon-link" | "garcon-outbound" | "garcon-tls" => Some(Role::Shared),
        "garcon-executor" | "garcon-runtime" | "garcon-agents-common" => Some(Role::Executor),
        "garcon-controller"
        | "garcon-stores"
        | "garcon-ledger"
        | "garcon-search"
        | "garcon-chats"
        | "garcon-execution"
        | "garcon-http"
        | "garcon-remote-client" => Some(Role::Controller),
        "garcon-cli" => Some(Role::Client),
        "garcon-composition-tests" | "garcon-bench" => Some(Role::Composition),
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
const SHARED_ORDER: [&str; 9] = [
    "garcon-js",
    "garcon-cases",
    "garcon-contract",
    "garcon-interface",
    "garcon-base",
    "garcon-ipc",
    "garcon-tls",
    "garcon-link",
    "garcon-outbound",
];

fn shared_rank(package: &str) -> Option<usize> {
    SHARED_ORDER.iter().position(|name| *name == package)
}

fn crates_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate lives in the crates directory")
}

fn workspace_root() -> &'static Path {
    crates_root()
        .parent()
        .expect("the crates directory lives in the workspace")
}

fn rust_sources(path: &Path) -> Vec<PathBuf> {
    fn collect(path: &Path, files: &mut Vec<PathBuf>) {
        for entry in path.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != "tests" {
                    collect(&path, files);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && path.file_stem().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name != "tests" && !name.ends_with("_tests")
                })
            {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(path, &mut files);
    assert!(
        !files.is_empty(),
        "no Rust sources under {}",
        path.display()
    );
    files
}

fn source_at(path: &str) -> String {
    std::fs::read_to_string(crates_root().join(path)).unwrap()
}

fn provider_source_roots() -> Vec<PathBuf> {
    crates_root()
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("garcon-agent-")
        })
        .map(|path| path.join("src"))
        .collect()
}

#[test]
fn keeps_json_persistence_modules_on_the_shared_atomic_writer() {
    for path in [
        "garcon-stores/src/auth/store.rs",
        "garcon-chats/src/store.rs",
        "garcon-stores/src/settings/store.rs",
        "garcon-stores/src/shares/store.rs",
        "garcon-chats/src/metadata_store.rs",
        "garcon-stores/src/api_providers/store.rs",
        "garcon-stores/src/api_providers/assignments.rs",
    ] {
        let source = std::fs::read_to_string(crates_root().join(path)).unwrap();
        let production = source.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(production.contains("json_file_store::"), "{path}");
        if path == "garcon-stores/src/shares/store.rs" {
            assert!(production.contains(".write_json_file_atomic("), "{path}");
        } else {
            assert!(production.contains("AtomicJsonWriter"), "{path}");
            assert!(production.contains(".write_json("), "{path}");
        }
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
                    | ("garcon-execution", "garcon-link")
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
            if name == "garcon-remote-client"
                && dependency != name
                && dependency != "garcon-stores"
                && role(dependency) != Some(Role::Shared)
            {
                violations.push(format!("{name} depends on controller crate {dependency}"));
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
fn tlv5_l12_01_transcript_core_does_not_select_providers_or_parse_native_formats() {
    struct Neutrality<'a> {
        path: &'a Path,
        ids: &'a [String],
    }

    impl Neutrality<'_> {
        fn check_literal(&self, value: &str) {
            assert!(
                !self.ids.iter().any(|id| id == value)
                    && !value.starts_with("direct-")
                    && ![
                        ".jsonl",
                        ".codex",
                        ".claude",
                        "previous_response_id",
                        "session_meta"
                    ]
                    .iter()
                    .any(|marker| value.contains(marker)),
                "{} embeds a provider identity or native storage field: {value}",
                self.path.display()
            );
        }

        fn check_macro_tokens(&self, mut tokens: syn::buffer::Cursor<'_>) {
            while !tokens.eof() {
                if let Some((inner, _, _, next)) = tokens.any_group() {
                    self.check_macro_tokens(inner);
                    tokens = next;
                } else if let Some((literal, next)) = tokens.literal() {
                    if let Ok(literal) = syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                        self.check_literal(&literal.value());
                    }
                    tokens = next;
                } else {
                    tokens = tokens.token_tree().unwrap().1;
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Neutrality<'_> {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            let test_only = module.attrs.iter().any(|attr| {
                attr.path().is_ident("cfg")
                    && attr
                        .parse_args::<syn::Ident>()
                        .is_ok_and(|ident| ident == "test")
            });
            if !test_only {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_lit_str(&mut self, literal: &'ast syn::LitStr) {
            self.check_literal(&literal.value());
        }

        fn visit_macro(&mut self, item: &'ast syn::Macro) {
            self.check_macro_tokens(syn::buffer::TokenBuffer::new2(item.tokens.clone()).begin());
        }
    }

    let ids: Vec<_> = provider_source_roots()
        .iter()
        .map(|root| {
            root.parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .strip_prefix("garcon-agent-")
                .unwrap()
                .to_owned()
        })
        .collect();
    let mut sources = rust_sources(&crates_root().join("garcon-ledger/src"));
    sources.extend(
        [
            "garcon-chats/src/native_activity.rs",
            "garcon-execution/src/agent_registry/adoption.rs",
            "garcon-execution/src/transcript_mutation.rs",
            "garcon-execution/src/fork_chat.rs",
            "garcon-execution/src/runtime_router/fork.rs",
            "garcon-execution/src/fork_native_history_reader.rs",
        ]
        .map(|path| crates_root().join(path)),
    );
    for path in sources {
        let source = std::fs::read_to_string(&path).unwrap();
        let ast =
            syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        Neutrality {
            path: &path,
            ids: &ids,
        }
        .visit_file(&ast);
    }
}

#[test]
fn routes_transcript_events_through_concrete_operation_publishers() {
    let shared = crates_root().join("garcon-agents-common/src");
    assert!(!shared.join("execution/run_tracker.rs").exists());
    let mut adapters = 0;
    for path in provider_source_roots()
        .into_iter()
        .chain([shared])
        .flat_map(|root| rust_sources(&root))
    {
        let source = std::fs::read_to_string(&path).unwrap();
        for legacy in [
            "AgentRunTracker",
            "subscribe_runtime_events",
            "execution::run_tracker",
        ] {
            assert!(!source.contains(legacy), "{path:?}: {legacy}");
        }
        if source.contains("impl AgentRuntimeExecution for ") {
            adapters += 1;
            assert!(source.contains("AgentRuntimePublisher"), "{path:?}");
        }
    }
    assert!(adapters > 0);
}

#[test]
fn tlv5_l07_03_audits_the_captured_publisher_in_each_native_runtime_family() {
    let adapter = source_at("garcon-agents-common/src/execution/producer_adapter.rs");
    assert!(adapter.contains("owner.publish(&operation, event)"));
    assert!(adapter.contains("let binding = &operation.binding;"));
    assert!(adapter.contains("self.emit(binding, provider(event))"));
    let publish = adapter
        .split_once("fn publish_event(")
        .unwrap()
        .1
        .split_once("self.emit(binding, provider(event))")
        .unwrap()
        .0;
    for mutable_lookup in [
        "self.bindings.get(",
        "self.active.get(",
        "get_chat(",
        "latest_for_chat(",
    ] {
        assert!(
            !publish.contains(mutable_lookup),
            "the adapter retargets a captured operation through {mutable_lookup}"
        );
    }

    for (path, capture) in [
        (
            "garcon-agent-amp/src/execution.rs",
            "runtime_operation(context.run_id, publish)",
        ),
        (
            "garcon-agent-claude/src/execution.rs",
            "runtime_operation(context.run_id, publish)",
        ),
        (
            "garcon-agent-codex/src/execution.rs",
            "codex_operation(&context.chat_id, &context.run_id, publish)",
        ),
        (
            "garcon-agent-factory/src/execution.rs",
            "runtime_operation(context.run_id, publish)",
        ),
        (
            "garcon-agent-opencode/src/agents/opencode/execution.rs",
            "runtime_operation(request.run_id, publish)",
        ),
        (
            "garcon-agent-pi/src/execution.rs",
            "runtime_operation(context.run_id, publish)",
        ),
        (
            "garcon-agents-common/src/acp/execution.rs",
            "runtime_operation(context.run_id, publish)",
        ),
        (
            "garcon-agents-common/src/direct/execution.rs",
            "runtime_operation(context.run_id, publish)",
        ),
        (
            "garcon-agent-antigravity/src/lib.rs",
            "Rc::new(AcpExecution",
        ),
        (
            "garcon-agent-cursor/src/integration.rs",
            "Rc::new(AcpExecution",
        ),
        (
            "garcon-agent-direct-anthropic-compatible/src/lib.rs",
            "create_direct_integration(",
        ),
        (
            "garcon-agent-direct-openai-compatible/src/lib.rs",
            "create_direct_integration(",
        ),
        (
            "garcon-agent-direct-openai-responses-compatible/src/lib.rs",
            "create_direct_integration(",
        ),
    ] {
        assert!(
            source_at(path).contains(capture),
            "{path} does not capture the admitted publisher"
        );
    }

    for (path, emit) in [
        (
            "garcon-agent-amp/src/amp_cli.rs",
            "publish_contained(&turn.operation.publish, event)",
        ),
        (
            "garcon-agent-claude/src/turn_publisher.rs",
            "(turn.operation.publish)(event)",
        ),
        (
            "garcon-agent-codex/src/app_server/runtime/turn_events.rs",
            "source_for_client_turn(client, thread_id, turn_id)",
        ),
        (
            "garcon-agent-codex/src/app_server/operation_routes.rs",
            "let event = build(&owned.run_id);",
        ),
        (
            "garcon-agent-codex/src/app_server/operation_routes.rs",
            "(owned.publish)(event);",
        ),
        (
            "garcon-agent-factory/src/factory_cli.rs",
            "publish_contained(&turn.operation.publish, event)",
        ),
        (
            "garcon-agent-opencode/src/agents/opencode/opencode.rs",
            "(operation.publish)(event)",
        ),
        (
            "garcon-agent-pi/src/pi_rpc_runtime.rs",
            "turn.borrow().operation.publish.clone()",
        ),
        (
            "garcon-agents-common/src/acp/agent_runtime/turn.rs",
            "Rc::clone(&turn.operation.publish)",
        ),
        (
            "garcon-agents-common/src/direct/direct_chat_runtime_base.rs",
            "(operation.publish)(AgentRuntimeEvent::Rows",
        ),
        (
            "garcon-agent-shell/src/execution.rs",
            "state.emit(&invocation.binding, provider(terminal))",
        ),
    ] {
        assert!(
            source_at(path).contains(emit),
            "{path} no longer publishes through an operation"
        );
    }
}

#[test]
fn tlv5_l09_03_native_activity_can_only_be_scheduled_by_history_activation() {
    let root = crates_root();
    for (needle, expected) in [
        (
            "request_activation_check(",
            "garcon-chats/src/native_activity_page_reader.rs",
        ),
        ("last_activity(", "garcon-chats/src/native_activity.rs"),
    ] {
        let method = format!(".{needle}");
        let qualified = format!("::{needle}");
        let mut call_sites = Vec::new();
        for owner in [
            "garcon-chats",
            "garcon-controller",
            "garcon-execution",
            "garcon-http",
        ] {
            for path in rust_sources(&root.join(owner).join("src")) {
                let source = std::fs::read_to_string(&path).unwrap();
                let production = source.split("\n#[cfg(test)]\nmod tests").next().unwrap();
                for _ in production
                    .matches(&method)
                    .chain(production.matches(&qualified))
                {
                    call_sites.push(path.strip_prefix(root).unwrap().to_owned());
                }
            }
        }
        assert_eq!(call_sites, [PathBuf::from(expected)], "{needle}");
    }

    let surface = source_at("garcon-controller/src/chat_surface.rs");
    assert_eq!(surface.matches("NativeTranscriptActivity::new(").count(), 1);
    assert!(surface.contains("native_activity: Rc::new(NativeTranscriptActivity::new("));
}

#[test]
fn fences_agent_actions_synchronously_and_stops_handoff_recovery_before_shutdown_drains_dependencies()
 {
    let server = source_at("garcon-controller/src/server.rs");
    let shutdown = server.split_once("pub async fn shutdown(self)").unwrap().1;
    assert!(
        shutdown.find("self.shutting_down.set(true)").unwrap() < shutdown.find(".await").unwrap()
    );

    let cleanup = source_at("garcon-controller/src/server/cleanup.rs");
    let prefix = cleanup.split_once("let quiesced = {").unwrap().1;
    let before_abort = prefix.split_once("abort_for_shutdown(").unwrap().0;
    assert!(before_abort.contains("StartedChatSurface::quiesce_execution"));
    assert!(!before_abort.contains(".await"));
    // The abort phase is the first suspension and precedes every drain.
    assert!(
        prefix.find("abort_for_shutdown(").unwrap()
            < prefix.find("drain!(\"browser socket drain\"").unwrap()
    );

    let surface = source_at("garcon-controller/src/chat_surface/startup.rs");
    let quiesce = surface
        .split_once("pub(crate) fn quiesce_execution(")
        .unwrap()
        .1
        .split_once("pub(crate) fn registry(")
        .unwrap()
        .0;
    let actions = quiesce.find("self.agent_commands.shutdown()").unwrap();
    let queue = quiesce.find("coordinator.begin_shutdown()").unwrap();
    let handoffs = quiesce.find("handoffs.shutdown()").unwrap();
    assert!(actions < queue && queue < handoffs);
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
fn keeps_ledger_conversation_projection_out_of_the_universal_execution_contract() {
    let roots = provider_source_roots().into_iter().chain([
        crates_root().join("garcon-agents-common/src"),
        crates_root().join("garcon-execution/src"),
        crates_root().join("garcon-runtime/src/agents"),
    ]);
    for path in roots.flat_map(|root| rust_sources(&root)) {
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("prior_context"),
            "{path:?}"
        );
    }
    let launch = source_at("garcon-execution/src/runtime_router/launch.rs");
    let calls = launch
        .match_indices(".create_carried_context(")
        .map(|(offset, _)| offset)
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 1);
    assert!(calls[0] < launch.find(".start_with_admission(").unwrap());
    let contract = source_at("garcon-interface/src/execution_v5.rs");
    let resume = contract
        .split_once("pub struct AgentResumeRequestV5 {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    assert!(!resume.contains("carried_context"));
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

/// Whether a `cfg` attribute compiles its item only for tests: `test`,
/// `feature = "test-support"`, an `all` with one of them, or an `any` of them.
fn compiled_only_for_tests(attr: &syn::Attribute) -> bool {
    fn test_only(meta: &syn::Meta) -> bool {
        let nested = |list: &syn::MetaList| {
            list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .map(|metas| metas.into_iter().collect::<Vec<_>>())
            .unwrap_or_default()
        };
        match meta {
            syn::Meta::Path(path) => path.is_ident("test"),
            syn::Meta::NameValue(pair) => {
                pair.path.is_ident("feature")
                    && matches!(
                        &pair.value,
                        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(name), .. })
                            if name.value() == "test-support"
                    )
            }
            syn::Meta::List(list) if list.path.is_ident("all") => {
                nested(list).iter().any(test_only)
            }
            syn::Meta::List(list) if list.path.is_ident("any") => {
                let metas = nested(list);
                !metas.is_empty() && metas.iter().all(test_only)
            }
            syn::Meta::List(_) => false,
        }
    }
    attr.path().is_ident("cfg")
        && attr
            .parse_args::<syn::Meta>()
            .is_ok_and(|meta| test_only(&meta))
}

/// The Rust sources of every crate, by crate directory.
fn crate_sources() -> Vec<(String, PathBuf)> {
    let mut sources = Vec::new();
    for entry in crates_root().read_dir().unwrap() {
        let crate_root = entry.unwrap().path();
        let source_root = crate_root.join("src");
        if !source_root.is_dir() {
            continue;
        }
        let krate = crate_root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        sources.extend(
            rust_sources(&source_root)
                .into_iter()
                .map(|path| (krate.clone(), path)),
        );
    }
    assert!(
        sources.iter().any(|(krate, _)| krate == "garcon-base"),
        "found no crate sources at the workspace root"
    );
    sources
}

/// Lease and guard types released by something other than their own `Drop`,
/// by crate directory and type name.
const RELEASED_WITHOUT_DROP: [(&str, &str); 5] = [
    // Its MutexGuard and TaskTrackerToken fields release on drop.
    ("garcon-base", "WriteGuard"),
    // Its WriteGuard field releases on drop.
    ("garcon-stores", "CatalogRevisionLease"),
    // Its CatalogRevisionLease field releases on drop.
    ("garcon-controller", "BoardLease"),
    // Its WorkspaceLease fields release on drop.
    ("garcon-controller", "ControllerLease"),
    // Core closes it explicitly; its documentation says why it has no Drop.
    ("garcon-ledger", "ProducerLease"),
];

/// A lease or guard that releases nothing when a panic unwinds past it leaks
/// what it holds, so each type with such a name implements `Drop`. Types are
/// read from the workspace's `src` trees, outside `#[cfg(test)]` modules, and
/// keyed by crate as well as name, since a `Drop` impl lives in its type's crate.
#[test]
fn lease_and_guard_types_release_on_drop() {
    type Key = (String, String);

    #[derive(Default)]
    struct Types {
        krate: String,
        file: PathBuf,
        declared: Vec<(Key, PathBuf)>,
        dropped: BTreeSet<Key>,
    }

    impl Types {
        fn declare(&mut self, ident: &syn::Ident) {
            let name = ident.to_string();
            if name.ends_with("Lease") || name.ends_with("Guard") {
                self.declared
                    .push(((self.krate.clone(), name), self.file.clone()));
            }
        }
    }

    impl<'ast> Visit<'ast> for Types {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.declare(&item.ident);
            }
        }

        fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.declare(&item.ident);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if item.attrs.iter().any(compiled_only_for_tests) {
                return;
            }
            if let Some((_, trait_path, _)) = &item.trait_
                && trait_path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Drop")
                && let syn::Type::Path(self_type) = &*item.self_ty
                && let Some(segment) = self_type.path.segments.last()
            {
                self.dropped
                    .insert((self.krate.clone(), segment.ident.to_string()));
            }
            syn::visit::visit_item_impl(self, item);
        }
    }

    fn key((krate, name): &Key) -> (&str, &str) {
        (krate, name)
    }

    let mut types = Types::default();
    for (krate, path) in crate_sources() {
        let source = std::fs::read_to_string(&path).unwrap();
        let ast =
            syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        types.krate = krate;
        types.file = path;
        types.visit_file(&ast);
    }

    let dropped: BTreeSet<_> = types.dropped.iter().map(key).collect();
    let allowed: BTreeSet<_> = RELEASED_WITHOUT_DROP.into_iter().collect();
    let leaking: Vec<_> = types
        .declared
        .iter()
        .filter(|(declared, _)| {
            !dropped.contains(&key(declared)) && !allowed.contains(&key(declared))
        })
        .map(|((krate, name), path)| format!("{krate} {name} in {}", path.display()))
        .collect();
    assert!(
        leaking.is_empty(),
        "these types release nothing on drop: {leaking:?}"
    );
    for (krate, name) in allowed {
        assert!(
            types
                .declared
                .iter()
                .any(|(declared, _)| key(declared) == (krate, name)),
            "{krate} {name} is listed but no longer declared; remove it"
        );
        assert!(
            !dropped.contains(&(krate, name)),
            "{krate} {name} now implements Drop; remove it from the list"
        );
    }
}

/// A guard that asks `std::thread::panicking()` does not run when a contained
/// future is dropped, which happens after `catch_unwind` has returned, nor when
/// its task is simply dropped.
#[test]
fn production_code_does_not_ask_whether_the_thread_is_panicking() {
    #[derive(Default)]
    struct Panicking {
        asks: usize,
    }

    impl Panicking {
        fn check_macro_tokens(&mut self, mut tokens: syn::buffer::Cursor<'_>) {
            let mut after_thread = false;
            while !tokens.eof() {
                if let Some((inner, _, _, next)) = tokens.any_group() {
                    self.check_macro_tokens(inner);
                    after_thread = false;
                    tokens = next;
                } else if let Some((ident, next)) = tokens.ident() {
                    self.asks += usize::from(after_thread && ident == "panicking");
                    after_thread = ident == "thread";
                    tokens = next;
                } else {
                    tokens = tokens.token_tree().unwrap().1;
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Panicking {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            let test_only = item
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("test") || compiled_only_for_tests(attr));
            if !test_only {
                syn::visit::visit_item_fn(self, item);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_impl(self, item);
            }
        }

        fn visit_path(&mut self, path: &'ast syn::Path) {
            let mut names = path.segments.iter().rev().map(|segment| &segment.ident);
            let asks = names.next().is_some_and(|name| name == "panicking")
                && names.next().is_some_and(|name| name == "thread");
            self.asks += usize::from(asks);
            syn::visit::visit_path(self, path);
        }

        fn visit_use_name(&mut self, name: &'ast syn::UseName) {
            self.asks += usize::from(name.ident == "panicking");
        }

        fn visit_use_rename(&mut self, rename: &'ast syn::UseRename) {
            self.asks += usize::from(rename.ident == "panicking");
        }

        fn visit_macro(&mut self, item: &'ast syn::Macro) {
            self.check_macro_tokens(syn::buffer::TokenBuffer::new2(item.tokens.clone()).begin());
        }
    }

    let asking: Vec<_> = crate_sources()
        .into_iter()
        .filter(|(_, path)| {
            let source = std::fs::read_to_string(path).unwrap();
            let ast = syn::parse_file(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let mut panicking = Panicking::default();
            panicking.visit_file(&ast);
            panicking.asks > 0
        })
        .map(|(_, path)| path.display().to_string())
        .collect();
    assert!(
        asking.is_empty(),
        "these files ask std::thread::panicking(), which is false when a contained \
         future is dropped and for a plain drop; disarm the guard when its work \
         completes instead: {asking:?}"
    );
}

/// The single-role binaries of ADR-023.
const THIN_MAINS: [&str; 3] = [
    "garcon-cli/src/main.rs",
    "garcon-executor/src/main.rs",
    "garcon-controller/src/main.rs",
];

const MUSL_ALLOCATOR: &str = concat!(
    "#[cfg(target_env = \"musl\")]\n",
    "#[global_allocator]\n",
    "static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;\n",
);

fn assert_thin_main(path: &str, main: &str) {
    // The allocator is a whole-program link choice, not startup logic.
    let (before, after) = main
        .split_once(MUSL_ALLOCATOR)
        .filter(|(before, _)| before.is_empty() || before.ends_with('\n'))
        .unwrap_or((main, ""));
    let code_lines = before
        .lines()
        .chain(after.lines())
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with("//"))
        .count();
    assert!(
        code_lines <= 5,
        "{path} has {code_lines} lines of code; startup belongs in the library"
    );
}

#[test]
fn single_role_binaries_stay_thin_mains() {
    for path in THIN_MAINS {
        let main = std::fs::read_to_string(crates_root().join(path))
            .unwrap_or_else(|error| panic!("{path} must exist: {error}"));
        assert_thin_main(path, &main);
    }
}

#[test]
#[should_panic(expected = "planted main has 6 lines of code; startup belongs in the library")]
fn musl_allocator_does_not_exempt_extra_startup_logic() {
    let main = format!(
        "{MUSL_ALLOCATOR}\nfn main() {{\n    let args = args();\n    let state = init(args);\n    audit(&state);\n    run(state);\n}}\n"
    );
    assert_thin_main("planted main", &main);
}

/// The ways to compose an executor; only `garcon-executor` may use them, so
/// Local is never composed in another process's address space (ADR-037).
const EXECUTOR_COMPOSITION: [&str; 4] =
    ["start", "build_unstarted", "serve", "serve_managed_local"];

/// Each `Executor::<composition>` path, and each renaming import of
/// `Executor`, in a source file's tokens, macro bodies included.
fn executor_compositions(source: &str) -> Vec<String> {
    fn scan(tokens: proc_macro2::TokenStream, found: &mut Vec<String>) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        for (index, token) in tokens.iter().enumerate() {
            match token {
                proc_macro2::TokenTree::Group(group) => scan(group.stream(), found),
                proc_macro2::TokenTree::Ident(ident) if ident == "Executor" => {
                    let next = |offset: usize| tokens.get(index + offset);
                    let path_separator = matches!(
                        (next(1), next(2)),
                        (Some(proc_macro2::TokenTree::Punct(first)), Some(proc_macro2::TokenTree::Punct(second)))
                            if first.as_char() == ':' && second.as_char() == ':'
                    );
                    match (path_separator, next(3), next(1)) {
                        (true, Some(proc_macro2::TokenTree::Ident(method)), _)
                            if EXECUTOR_COMPOSITION.iter().any(|name| method == name) =>
                        {
                            found.push(format!("Executor::{method}"));
                        }
                        (false, _, Some(proc_macro2::TokenTree::Ident(keyword)))
                            if keyword == "as" =>
                        {
                            found.push("Executor as".into());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    scan(
        source
            .parse()
            .unwrap_or_else(|error| panic!("unreadable tokens: {error}")),
        &mut found,
    );
    found
}

#[test]
fn only_the_executor_crate_composes_an_executor() {
    let executor = crates_root().join("garcon-executor");
    let mut violations = Vec::new();
    for file in all_rust_files(crates_root()) {
        if file.starts_with(&executor) {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for found in executor_compositions(&source) {
            violations.push(format!("{}: {found}", file.display()));
        }
    }
    assert!(
        violations.is_empty(),
        "Local runs as the controller's managed garcon-executor worker (ADR-037), \
         and tests reach it through the composition fixture or a link; compose \
         executors only inside garcon-executor:\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_executor_composition_scan_reads_paths_and_macro_bodies_but_not_strings() {
    for (source, expected) in [
        (
            "fn f() { let _ = garcon_executor::Executor::start(options); }",
            &["Executor::start"][..],
        ),
        (
            "remote_fault_test! { async fn f() { Executor::build_unstarted(o).serve(link) } }",
            &["Executor::build_unstarted"],
        ),
        (
            "fn f(e: Executor) { Executor::serve(e) }",
            &["Executor::serve"],
        ),
        ("use garcon_executor::Executor as Worker;", &["Executor as"]),
        (
            "fn f() { let s = \"Executor::start(\"; RemoteExecutor::start(); Controller::start(c); }",
            &[],
        ),
        ("use garcon_executor::testing::WorkerFixture;", &[]),
    ] {
        assert_eq!(executor_compositions(source), expected, "{source}");
    }
}

/// Whether a type names `ExecutionRuntimeApi`, as `Rc<dyn ExecutionRuntimeApi>` does.
fn names_execution_runtime(ty: &syn::Type) -> bool {
    #[derive(Default)]
    struct Names(bool);
    impl<'ast> Visit<'ast> for Names {
        fn visit_path_segment(&mut self, segment: &'ast syn::PathSegment) {
            self.0 |= segment.ident == "ExecutionRuntimeApi";
            syn::visit::visit_path_segment(self, segment);
        }
    }
    let mut names = Names::default();
    names.visit_type(ty);
    names.0
}

/// Production inputs that accept an `ExecutionRuntimeApi` object: parameters
/// of visible functions and fields of structs and enum variants, outside
/// items compiled only for tests.
fn runtime_injections(source: &str) -> Vec<String> {
    #[derive(Default)]
    struct Injections(Vec<String>);

    impl Injections {
        fn signature(&mut self, vis: &syn::Visibility, signature: &syn::Signature) {
            if matches!(vis, syn::Visibility::Inherited) {
                return;
            }
            for input in &signature.inputs {
                if let syn::FnArg::Typed(input) = input
                    && names_execution_runtime(&input.ty)
                {
                    self.0.push(format!("fn {}", signature.ident));
                }
            }
        }

        fn fields(&mut self, owner: String, fields: &syn::Fields) {
            for field in fields {
                if !field.attrs.iter().any(compiled_only_for_tests)
                    && names_execution_runtime(&field.ty)
                {
                    self.0.push(owner.clone());
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Injections {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_impl(self, item);
            }
        }

        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.signature(&item.vis, &item.sig);
            }
        }

        fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.signature(&item.vis, &item.sig);
            }
        }

        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.fields(format!("struct {}", item.ident), &item.fields);
            }
        }

        fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
            if item.attrs.iter().any(compiled_only_for_tests) {
                return;
            }
            for variant in &item.variants {
                if !variant.attrs.iter().any(compiled_only_for_tests) {
                    self.fields(
                        format!("enum {}::{}", item.ident, variant.ident),
                        &variant.fields,
                    );
                }
            }
        }
    }

    let mut injections = Injections::default();
    injections.visit_file(&syn::parse_file(source).unwrap());
    injections.0
}

#[test]
fn production_controller_code_accepts_no_local_runtime_object() {
    let mut violations = Vec::new();
    for krate in ["garcon-controller", "garcon-remote-client"] {
        let roots: Vec<_> = ["src/lib.rs", "src/main.rs"]
            .iter()
            .map(|root| crates_root().join(krate).join(root))
            .filter(|root| root.is_file())
            .collect();
        // The panic-site scan follows only the modules compiled outside tests.
        let (files, _) = crate_panic_sites(&roots);
        for file in files.keys() {
            let source = std::fs::read_to_string(file).unwrap();
            for found in runtime_injections(&source) {
                violations.push(format!("{}: {found}", file.display()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Local is the managed worker's link (ADR-037); only items compiled for \
         tests or the test-support feature may accept a runtime object:\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_runtime_injection_scan_skips_test_items_private_functions_and_returns() {
    let source = r#"
        pub enum LocalExecutor {
            Managed(Rc<WebSocketLink>),
            InProcess(Rc<dyn ExecutionRuntimeApi>),
            #[cfg(any(test, feature = "test-support"))]
            TestDouble(Rc<dyn ExecutionRuntimeApi>),
        }
        pub struct Options { pub local: Option<Rc<dyn ExecutionRuntimeApi>>, config: Rc<Config> }
        impl Controller {
            pub async fn start_with_local(config: Config, local: Rc<dyn ExecutionRuntimeApi>) {}
            #[cfg(any(test, feature = "test-support"))]
            pub async fn start_with_test_local(config: Config, local: Rc<dyn ExecutionRuntimeApi>) {}
            pub fn require(&self) -> Rc<dyn ExecutionRuntimeApi> { todo!() }
        }
        async fn describe(executor: &dyn ExecutionRuntimeApi) {}
        #[cfg(test)]
        mod tests { pub fn double(local: Rc<dyn ExecutionRuntimeApi>) {} }
    "#;
    assert_eq!(
        runtime_injections(source),
        [
            "enum LocalExecutor::InProcess",
            "struct Options",
            "fn start_with_local",
        ]
    );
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

const NESTED_PATH_REJECTION: &str = "declares a #[path] module inside or as an inline module, \
     which the boundary check does not resolve; declare it at file level";
const COMPUTED_PATH_REJECTION: &str = "gives #[path] a value other than a string literal, which \
     the boundary check cannot read; write the path as a literal";
const MACRO_PATH_REJECTION: &str = "declares a module or a #[path] attribute inside a macro, \
     which the boundary check does not read; declare the module outside the macro";
const INCLUDE_PATH_REJECTION: &str = "uses include!, which pulls in a file the boundary check \
     does not follow; declare a module for the file instead";

/// The values of an item's `#[path]` attributes, written directly or through
/// `cfg_attr` at any depth; `None` for a value that is not a string literal.
fn declared_paths(attrs: &[syn::Attribute]) -> Vec<Option<String>> {
    fn collect(meta: &syn::Meta, paths: &mut Vec<Option<String>>) {
        match meta {
            syn::Meta::NameValue(pair) if pair.path.is_ident("path") => {
                paths.push(match &pair.value {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(path),
                        ..
                    }) => Some(path.value()),
                    _ => None,
                });
            }
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                match list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                ) {
                    Ok(metas) => {
                        for meta in metas.iter().skip(1) {
                            collect(meta, paths);
                        }
                    }
                    Err(_) => paths.push(None),
                }
            }
            _ => {}
        }
    }
    let mut paths = Vec::new();
    for attr in attrs {
        collect(&attr.meta, &mut paths);
    }
    paths
}

/// Whether an attribute's tokens set `path`, directly or inside `cfg_attr`.
fn sets_a_path(attribute: proc_macro2::TokenStream) -> bool {
    use proc_macro2::TokenTree;
    let tokens: Vec<TokenTree> = attribute.into_iter().collect();
    tokens.iter().enumerate().any(|(index, token)| match token {
        TokenTree::Ident(ident) => {
            ident == "path"
                && matches!(tokens.get(index + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '=')
        }
        TokenTree::Group(group) => sets_a_path(group.stream()),
        TokenTree::Punct(_) | TokenTree::Literal(_) => false,
    })
}

/// The file-level `#[path]` modules of one source file, test code included,
/// and the constructs that would load a module the scan cannot see.
#[derive(Default)]
struct PathModules {
    paths: Vec<String>,
    within: usize,
    rejected: Vec<&'static str>,
}

impl PathModules {
    fn scan_macro_tokens(&mut self, tokens: proc_macro2::TokenStream) {
        use proc_macro2::{Delimiter, TokenTree};
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let punct = |index: usize, char: char| matches!(tokens.get(index), Some(TokenTree::Punct(punct)) if punct.as_char() == char);
        for (index, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Group(group) => {
                    if group.delimiter() == Delimiter::Bracket
                        && index > 0
                        && (punct(index - 1, '#') || punct(index - 1, '!'))
                        && sets_a_path(group.stream())
                    {
                        self.rejected.push(MACRO_PATH_REJECTION);
                    }
                    self.scan_macro_tokens(group.stream());
                }
                TokenTree::Ident(ident) => {
                    if ident == "include" && punct(index + 1, '!') {
                        self.rejected.push(INCLUDE_PATH_REJECTION);
                    }
                    if ident == "mod"
                        && matches!(tokens.get(index + 1), Some(TokenTree::Ident(_)))
                        && punct(index + 2, ';')
                    {
                        self.rejected.push(MACRO_PATH_REJECTION);
                    }
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for PathModules {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        for path in declared_paths(&module.attrs) {
            match path {
                None => self.rejected.push(COMPUTED_PATH_REJECTION),
                Some(_) if self.within > 0 || module.content.is_some() => {
                    self.rejected.push(NESTED_PATH_REJECTION);
                }
                Some(path) => self.paths.push(path),
            }
        }
        if module.content.is_some() {
            self.within += 1;
            syn::visit::visit_item_mod(self, module);
            self.within -= 1;
        }
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        if item
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "include")
        {
            self.rejected.push(INCLUDE_PATH_REJECTION);
        }
        self.scan_macro_tokens(item.tokens.clone());
    }
}

fn scan_path_modules(source: &str) -> syn::Result<PathModules> {
    let mut modules = PathModules::default();
    modules.visit_file(&syn::parse_file(source)?);
    Ok(modules)
}

/// The Rust files under a crate, skipping a build directory left inside it.
fn all_rust_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in directory.read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_none_or(|name| name != "target") {
                files.extend(all_rust_files(&path));
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}

#[test]
fn path_modules_stay_on_their_side_of_the_crate() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let root = crates_root().canonicalize().unwrap();
    let relative = |path: &Path| {
        path.strip_prefix(&root)
            .unwrap_or(path)
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    };
    let mut violations = Vec::new();
    for package in metadata["packages"].as_array().unwrap() {
        if !members.contains(&package["id"].as_str().unwrap()) {
            continue;
        }
        let crate_root = Path::new(package["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap();
        // The top-level entry of the crate a path lies under: src, tests,
        // benches, examples or a root file such as build.rs.
        let side = |path: &Path| {
            path.strip_prefix(&crate_root)
                .ok()
                .and_then(|path| path.components().next())
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
        };
        for file in all_rust_files(&crate_root) {
            let source = std::fs::read_to_string(&file)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            let modules = scan_path_modules(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            for reason in modules.rejected {
                violations.push(format!("{}: {reason}", relative(&file)));
            }
            for path in modules.paths {
                let Ok(module) = file.parent().unwrap().join(&path).canonicalize() else {
                    violations.push(format!(
                        "{}: #[path = {path:?}] names no file",
                        relative(&file)
                    ));
                    continue;
                };
                let (from, to) = (side(&file), side(&module));
                if from == to {
                    continue;
                }
                let (file, module) = (relative(&file), relative(&module));
                match (from.as_deref(), to.as_deref()) {
                    (_, None) | (None, _) => {
                        violations.push(format!("{file} loads {module} from outside its crate"));
                    }
                    (Some("src"), Some("tests")) => {
                        violations.push(format!(
                            "{file} loads {module} from the crate's tests; a unit-test module lives beside \
                             the source it tests"
                        ));
                    }
                    (Some(from), Some(to)) => violations.push(format!(
                        "{file} loads {module} from the crate's {to} into its {from}"
                    )),
                }
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn the_path_module_scan_reads_file_level_paths_and_rejects_what_it_cannot_follow() {
    let scan = |source: &str| scan_path_modules(source).unwrap();
    let modules = scan(
        "#[path = \"a.rs\"] mod a;\n\
         #[cfg(test)] #[path = \"b.rs\"] mod b;\n\
         #[cfg_attr(unix, path = \"c.rs\")] mod c;\n\
         #[cfg_attr(windows, allow(dead_code))] mod d;\n\
         #[cfg_attr(unix, cfg_attr(test, path = \"e.rs\"))] mod e;\n\
         #[cfg_attr(unix, allow(dead_code), path = \"f.rs\")] mod f;\n\
         #[doc = include_str!(\"g.md\")] mod g { fn h() {} }",
    );
    assert_eq!(modules.paths, ["a.rs", "b.rs", "c.rs", "e.rs", "f.rs"]);
    assert_eq!(modules.rejected, Vec::<&str>::new());
    for (source, reason) in [
        ("mod a { #[path = \"b.rs\"] mod b; }", NESTED_PATH_REJECTION),
        ("#[path = \"a\"] mod a { mod b; }", NESTED_PATH_REJECTION),
        (
            "fn f() { mod a { #[cfg_attr(unix, path = \"b.rs\")] mod b; } }",
            NESTED_PATH_REJECTION,
        ),
        (
            "#[path = concat!(\"../src/\", \"lib.rs\")] mod a;",
            COMPUTED_PATH_REJECTION,
        ),
        (
            "#[cfg_attr(unix, path = concat!(\"a\", \".rs\"))] mod a;",
            COMPUTED_PATH_REJECTION,
        ),
        ("macro_rules! m { () => { mod a; } }", MACRO_PATH_REJECTION),
        (
            "m! { #[path = \"../src/lib.rs\"] mod a {} }",
            MACRO_PATH_REJECTION,
        ),
        (
            "m!(#[cfg_attr(unix, path = \"a.rs\")] struct A;);",
            MACRO_PATH_REJECTION,
        ),
        ("include!(\"../src/lib.rs\");", INCLUDE_PATH_REJECTION),
        (
            "fn f() -> u8 { std::include!(\"value.rs\") }",
            INCLUDE_PATH_REJECTION,
        ),
        (
            "fn f() { let _ = vec![include!(\"a.rs\")]; }",
            INCLUDE_PATH_REJECTION,
        ),
    ] {
        assert_eq!(scan(source).rejected, [reason], "{source}");
    }
}

/// Crates whose source never ships, so the panic-site table leaves them out.
const NOT_SHIPPING: [(&str, &str); 3] = [
    (
        "garcon-bench",
        "a load generator run by hand against a server; never shipped",
    ),
    (
        "garcon-cases",
        "the recorded-case replay harness; only tests depend on it",
    ),
    (
        "garcon-composition-tests",
        "tests and the test-only binaries they spawn; never shipped",
    ),
];

/// The kinds of panic site the table counts, in its column order.
const PANIC_SITE_KINDS: [&str; 6] = [
    "unwrap",
    "unwrap_err",
    "expect",
    "expect_err",
    "panic!",
    "unreachable!",
];

/// Panic sites in each shipping crate's source outside test code, in the
/// order of `PANIC_SITE_KINDS`, counted over every platform's code, macro
/// arguments and constants included. Every site is a reviewed internal
/// invariant; the table changes only on purpose, in the commit that adds or
/// removes one.
const PANIC_SITES: [(&str, [usize; 6]); 32] = [
    ("garcon-agent-amp", [0, 0, 0, 0, 0, 0]),
    ("garcon-agent-antigravity", [0, 0, 2, 0, 0, 0]),
    ("garcon-agent-claude", [0, 0, 5, 0, 0, 0]),
    ("garcon-agent-codex", [0, 0, 22, 0, 0, 0]),
    ("garcon-agent-cursor", [0, 0, 5, 0, 0, 0]),
    (
        "garcon-agent-direct-anthropic-compatible",
        [0, 0, 0, 0, 0, 0],
    ),
    ("garcon-agent-direct-openai-compatible", [0, 0, 0, 0, 0, 0]),
    (
        "garcon-agent-direct-openai-responses-compatible",
        [0, 0, 0, 0, 0, 0],
    ),
    ("garcon-agent-factory", [0, 0, 5, 0, 0, 0]),
    ("garcon-agent-opencode", [0, 0, 13, 0, 0, 0]),
    ("garcon-agent-pi", [0, 0, 2, 0, 0, 0]),
    ("garcon-agent-shell", [0, 0, 1, 0, 0, 0]),
    ("garcon-agents-common", [0, 1, 20, 0, 0, 1]),
    ("garcon-base", [0, 0, 7, 0, 0, 2]),
    ("garcon-chats", [0, 0, 6, 0, 0, 1]),
    ("garcon-cli", [0, 0, 2, 0, 0, 0]),
    ("garcon-contract", [0, 0, 38, 0, 1, 1]),
    ("garcon-controller", [0, 0, 3, 0, 0, 0]),
    ("garcon-execution", [0, 0, 18, 0, 0, 0]),
    ("garcon-executor", [0, 0, 0, 0, 0, 0]),
    ("garcon-http", [0, 0, 20, 0, 0, 2]),
    ("garcon-interface", [0, 0, 0, 0, 0, 0]),
    ("garcon-ipc", [0, 0, 0, 0, 0, 0]),
    ("garcon-js", [0, 0, 9, 0, 0, 1]),
    ("garcon-ledger", [0, 0, 4, 0, 0, 1]),
    ("garcon-link", [0, 0, 23, 0, 0, 1]),
    ("garcon-outbound", [0, 0, 0, 0, 0, 0]),
    ("garcon-remote-client", [0, 0, 1, 0, 0, 1]),
    ("garcon-runtime", [0, 0, 13, 0, 0, 1]),
    ("garcon-search", [0, 0, 3, 0, 0, 0]),
    ("garcon-stores", [0, 0, 6, 0, 0, 2]),
    ("garcon-tls", [0, 0, 0, 0, 0, 0]),
];

/// Counts of each kind in `PANIC_SITE_KINDS`.
type PanicSiteCounts = [usize; 6];

const INCLUDE_REJECTION: &str = "include! pulls in code the panic-site scan does not read";
const MACRO_MODULE_REJECTION: &str =
    "an out-of-line module declared inside a macro is not followed by the panic-site scan";

fn method_site_kind(name: &str) -> Option<usize> {
    PANIC_SITE_KINDS[..4].iter().position(|kind| *kind == name)
}

fn macro_site_kind(name: &str) -> Option<usize> {
    match name {
        "panic" => Some(4),
        "unreachable" => Some(5),
        _ => None,
    }
}

/// An out-of-line module a source file declares outside test code.
struct DeclaredModule {
    /// The inline modules enclosing the declaration, outermost first.
    within: Vec<String>,
    name: String,
    path: Option<String>,
}

/// The panic sites in one source file and the modules it declares, both
/// outside items compiled only for tests.
#[derive(Default)]
struct PanicSiteScan {
    counts: PanicSiteCounts,
    modules: Vec<DeclaredModule>,
    within: Vec<String>,
    /// Constructs the scan cannot follow, which shipping source may not use.
    rejected: Vec<&'static str>,
}

impl PanicSiteScan {
    fn record(&mut self, kind: usize) {
        self.counts[kind] += 1;
    }

    /// Macro bodies are not parsed, so their tokens are matched instead:
    /// `.kind(...)`, any path ending in `::kind`, and `panic!` or
    /// `unreachable!`, at any depth.
    fn scan_macro_tokens(&mut self, tokens: proc_macro2::TokenStream) {
        use proc_macro2::{Delimiter, TokenTree};
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let punct = |index: usize, char: char| matches!(tokens.get(index), Some(TokenTree::Punct(punct)) if punct.as_char() == char);
        for (index, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Group(group) => self.scan_macro_tokens(group.stream()),
                TokenTree::Ident(ident) => {
                    let name = ident.to_string();
                    if let Some(kind) = method_site_kind(&name) {
                        let called = index > 0
                            && punct(index - 1, '.')
                            && matches!(
                                tokens.get(index + 1),
                                Some(TokenTree::Group(group))
                                    if group.delimiter() == Delimiter::Parenthesis
                            );
                        let named = index > 1 && punct(index - 1, ':') && punct(index - 2, ':');
                        if called || named {
                            self.record(kind);
                        }
                    }
                    if let Some(kind) = macro_site_kind(&name)
                        && punct(index + 1, '!')
                    {
                        self.record(kind);
                    }
                    if name == "include" && punct(index + 1, '!') {
                        self.rejected.push(INCLUDE_REJECTION);
                    }
                    if name == "mod"
                        && matches!(tokens.get(index + 1), Some(TokenTree::Ident(_)))
                        && punct(index + 2, ';')
                    {
                        self.rejected.push(MACRO_MODULE_REJECTION);
                    }
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::ForeignMod(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::TraitAlias(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

fn expr_attrs(expr: &syn::Expr) -> &[syn::Attribute] {
    match expr {
        syn::Expr::Array(expr) => &expr.attrs,
        syn::Expr::Assign(expr) => &expr.attrs,
        syn::Expr::Async(expr) => &expr.attrs,
        syn::Expr::Await(expr) => &expr.attrs,
        syn::Expr::Binary(expr) => &expr.attrs,
        syn::Expr::Block(expr) => &expr.attrs,
        syn::Expr::Break(expr) => &expr.attrs,
        syn::Expr::Call(expr) => &expr.attrs,
        syn::Expr::Cast(expr) => &expr.attrs,
        syn::Expr::Closure(expr) => &expr.attrs,
        syn::Expr::Const(expr) => &expr.attrs,
        syn::Expr::Continue(expr) => &expr.attrs,
        syn::Expr::Field(expr) => &expr.attrs,
        syn::Expr::ForLoop(expr) => &expr.attrs,
        syn::Expr::Group(expr) => &expr.attrs,
        syn::Expr::If(expr) => &expr.attrs,
        syn::Expr::Index(expr) => &expr.attrs,
        syn::Expr::Let(expr) => &expr.attrs,
        syn::Expr::Lit(expr) => &expr.attrs,
        syn::Expr::Loop(expr) => &expr.attrs,
        syn::Expr::Macro(expr) => &expr.attrs,
        syn::Expr::Match(expr) => &expr.attrs,
        syn::Expr::MethodCall(expr) => &expr.attrs,
        syn::Expr::Paren(expr) => &expr.attrs,
        syn::Expr::Path(expr) => &expr.attrs,
        syn::Expr::Range(expr) => &expr.attrs,
        syn::Expr::Reference(expr) => &expr.attrs,
        syn::Expr::Repeat(expr) => &expr.attrs,
        syn::Expr::Return(expr) => &expr.attrs,
        syn::Expr::Struct(expr) => &expr.attrs,
        syn::Expr::Try(expr) => &expr.attrs,
        syn::Expr::TryBlock(expr) => &expr.attrs,
        syn::Expr::Tuple(expr) => &expr.attrs,
        syn::Expr::Unary(expr) => &expr.attrs,
        syn::Expr::Unsafe(expr) => &expr.attrs,
        syn::Expr::While(expr) => &expr.attrs,
        syn::Expr::Yield(expr) => &expr.attrs,
        _ => &[],
    }
}

/// Whether attributes compile their item only for tests, or mark a test,
/// directly or through `cfg_attr`.
fn test_code(attrs: &[syn::Attribute]) -> bool {
    let marks_test = |path: &syn::Path| {
        path.segments
            .last()
            .is_some_and(|segment| segment.ident == "test")
    };
    attrs.iter().any(|attr| {
        compiled_only_for_tests(attr)
            || marks_test(attr.path())
            || (attr.path().is_ident("cfg_attr")
                && attr
                    .parse_args_with(
                        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                    )
                    .is_ok_and(|metas| metas.iter().skip(1).any(|meta| marks_test(meta.path()))))
    })
}

impl<'ast> Visit<'ast> for PanicSiteScan {
    fn visit_file(&mut self, file: &'ast syn::File) {
        if !test_code(&file.attrs) {
            syn::visit::visit_file(self, file);
        }
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_code(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        let name = syn::ext::IdentExt::unraw(&module.ident).to_string();
        if module.content.is_some() {
            self.within.push(name);
            syn::visit::visit_item_mod(self, module);
            self.within.pop();
            return;
        }
        let path = module.attrs.iter().find_map(|attr| match &attr.meta {
            syn::Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(path),
                    ..
                }) => Some(path.value()),
                _ => None,
            },
            _ => None,
        });
        self.modules.push(DeclaredModule {
            within: self.within.clone(),
            name,
            path,
        });
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs[..],
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !test_code(attrs) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs[..],
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Macro(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !test_code(attrs) {
            syn::visit::visit_trait_item(self, item);
        }
    }

    // Test hooks inside production functions: `#[cfg(test)]` on a statement,
    // an expression, a match arm or a field initializer.
    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !test_code(&local.attrs) {
            syn::visit::visit_local(self, local);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !test_code(expr_attrs(expr)) {
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if !test_code(&arm.attrs) {
            syn::visit::visit_arm(self, arm);
        }
    }

    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        if !test_code(&field.attrs) {
            syn::visit::visit_field_value(self, field);
        }
    }

    fn visit_stmt_macro(&mut self, item: &'ast syn::StmtMacro) {
        if !test_code(&item.attrs) {
            syn::visit::visit_stmt_macro(self, item);
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if let Some(kind) = method_site_kind(&call.method.to_string()) {
            self.record(kind);
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    // Any qualified path to a panicking method counts, whatever its owner:
    // `Option::unwrap`, `<Result<T, E>>::expect`, or an alias's.
    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        let qualified = path.qself.is_some() || path.path.segments.len() > 1;
        if qualified
            && let Some(name) = path.path.segments.last()
            && let Some(kind) = method_site_kind(&name.ident.to_string())
        {
            self.record(kind);
        }
        syn::visit::visit_expr_path(self, path);
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        if let Some(name) = item.path.segments.last() {
            let name = name.ident.to_string();
            if let Some(kind) = macro_site_kind(&name) {
                self.record(kind);
            }
            if name == "include" {
                self.rejected.push(INCLUDE_REJECTION);
            }
        }
        self.scan_macro_tokens(item.tokens.clone());
    }
}

fn scan_panic_sites(source: &str) -> syn::Result<PanicSiteScan> {
    let mut scan = PanicSiteScan::default();
    scan.visit_file(&syn::parse_file(source)?);
    Ok(scan)
}

/// The panic sites in each file of a crate reached from its target roots
/// through modules compiled outside tests, and the constructs the scan
/// rejected, by file.
fn crate_panic_sites(
    roots: &[PathBuf],
) -> (
    BTreeMap<PathBuf, PanicSiteCounts>,
    Vec<(PathBuf, &'static str)>,
) {
    let mut files = BTreeMap::new();
    let mut rejected = Vec::new();
    // Each file with the directory its out-of-line modules live in.
    let mut pending: Vec<(PathBuf, PathBuf)> = roots
        .iter()
        .map(|root| (root.clone(), root.parent().unwrap().to_path_buf()))
        .collect();
    while let Some((file, directory)) = pending.pop() {
        if files.contains_key(&file) {
            continue;
        }
        let source = std::fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        let scan =
            scan_panic_sites(&source).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        for module in &scan.modules {
            let base = module
                .within
                .iter()
                .fold(directory.clone(), |base, name| base.join(name));
            pending.push(match &module.path {
                Some(path) => {
                    let child = if module.within.is_empty() {
                        file.parent().unwrap().join(path)
                    } else {
                        base.join(path)
                    };
                    let children = child.parent().unwrap().to_path_buf();
                    (child, children)
                }
                None => {
                    let flat = base.join(format!("{}.rs", module.name));
                    let nested = base.join(&module.name).join("mod.rs");
                    assert!(
                        flat.is_file() || nested.is_file(),
                        "{} declares module {} but neither {} nor {} exists",
                        file.display(),
                        module.name,
                        flat.display(),
                        nested.display()
                    );
                    let child = if flat.is_file() { flat } else { nested };
                    (child, base.join(&module.name))
                }
            });
        }
        rejected.extend(scan.rejected.iter().map(|reason| (file.clone(), *reason)));
        files.insert(file, scan.counts);
    }
    (files, rejected)
}

fn panic_sites_table(actual: &BTreeMap<String, PanicSiteCounts>) -> String {
    let mut table = format!(
        "const PANIC_SITES: [(&str, [usize; 6]); {}] = [\n",
        actual.len()
    );
    for (krate, counts) in actual {
        let counts: Vec<_> = counts.iter().map(ToString::to_string).collect();
        table.push_str(&format!("    (\"{krate}\", [{}]),\n", counts.join(", ")));
    }
    table.push_str("];");
    table
}

#[test]
fn shipping_crates_record_every_panic_site_in_the_table() {
    let metadata = metadata();
    let members: BTreeSet<&str> = strings(&metadata["workspace_members"])
        .into_iter()
        .collect();
    let mut actual = BTreeMap::new();
    let mut files_by_crate = BTreeMap::new();
    let mut rejections = Vec::new();
    for package in metadata["packages"].as_array().unwrap() {
        if !members.contains(package["id"].as_str().unwrap()) {
            continue;
        }
        let name = package["name"].as_str().unwrap();
        if NOT_SHIPPING.iter().any(|(excluded, _)| *excluded == name) {
            continue;
        }
        let roots: Vec<PathBuf> = package["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|target| {
                strings(&target["kind"])
                    .iter()
                    .any(|kind| matches!(*kind, "lib" | "rlib" | "proc-macro" | "bin"))
            })
            .map(|target| PathBuf::from(target["src_path"].as_str().unwrap()))
            .collect();
        let (files, rejected) = crate_panic_sites(&roots);
        rejections.extend(rejected);
        let mut counts = PanicSiteCounts::default();
        for file_counts in files.values() {
            for (total, count) in counts.iter_mut().zip(file_counts) {
                *total += count;
            }
        }
        actual.insert(name.to_owned(), counts);
        files_by_crate.insert(name.to_owned(), files);
    }
    let recorded: BTreeMap<String, PanicSiteCounts> = PANIC_SITES
        .iter()
        .map(|(krate, counts)| ((*krate).to_owned(), *counts))
        .collect();

    let mut differences: Vec<String> = rejections
        .iter()
        .map(|(file, reason)| {
            let file = file.strip_prefix(crates_root()).unwrap_or(file);
            format!(
                "{}: {reason}; shipping source may not use it",
                file.display()
            )
        })
        .collect();
    for krate in actual
        .keys()
        .chain(recorded.keys())
        .collect::<BTreeSet<_>>()
    {
        match (recorded.get(krate), actual.get(krate)) {
            (None, Some(_)) => differences.push(format!(
                "{krate} is neither in PANIC_SITES nor in NOT_SHIPPING"
            )),
            (Some(_), None) => differences.push(format!(
                "{krate} is in PANIC_SITES but is not a shipping workspace crate"
            )),
            (Some(expected), Some(found)) => {
                for (kind, name) in PANIC_SITE_KINDS.iter().enumerate() {
                    if expected[kind] == found[kind] {
                        continue;
                    }
                    let root = crates_root();
                    let files: Vec<_> = files_by_crate[krate.as_str()]
                        .iter()
                        .filter(|(_, counts)| counts[kind] > 0)
                        .map(|(file, counts)| {
                            let file = file.strip_prefix(root).unwrap_or(file);
                            format!("{} ({})", file.display(), counts[kind])
                        })
                        .collect();
                    differences.push(format!(
                        "{krate} {name}: recorded {}, found {}; current sites by file: {}",
                        expected[kind],
                        found[kind],
                        files.join(", ")
                    ));
                }
            }
            (None, None) => {}
        }
    }
    assert!(
        differences.is_empty(),
        "The panic-site table does not match the shipping source.\n\n{}\n\n\
         A panic reachable from external input or routine environment failure is \
         never acceptable: return an error instead. A new unwrap, expect, panic! or \
         unreachable! that guards a reviewed internal invariant, or a removed one, \
         is recorded by updating PANIC_SITES in the same commit, where the reviewer \
         sees it. Test code (items compiled only for tests or the test-support \
         feature) is not counted.\n\nThe table for the current source:\n\n{}",
        differences.join("\n"),
        panic_sites_table(&actual)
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

#[test]
fn the_panic_site_scanner_counts_only_code_compiled_outside_tests() {
    let counts = |source: &str| scan_panic_sites(source).unwrap().counts;
    assert_eq!(
        counts("fn f(o: Option<u8>) -> u8 { o.unwrap() }"),
        [1, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f(r: Result<u8, u8>) -> u8 {
                 let _ = r.unwrap_err();
                 let _ = r.expect_err(\"ok\");
                 if r.is_err() { panic!(\"no\") }
                 match r { Ok(_) => unreachable!(), Err(e) => e }
             }"
        ),
        [0, 1, 0, 1, 1, 1]
    );
    for gate in [
        "#[cfg(test)]",
        "#[cfg(all(test, unix))]",
        "#[cfg(any(test, feature = \"test-support\"))]",
        "#[cfg(feature = \"test-support\")]",
    ] {
        assert_eq!(
            counts(&format!(
                "{gate} mod tests {{ fn f(o: Option<u8>) -> u8 {{ o.unwrap() }} }}
                 {gate} fn g(o: Option<u8>) -> u8 {{ o.expect(\"x\") }}"
            )),
            [0; 6],
            "{gate}"
        );
    }
    assert_eq!(
        counts("#[cfg(not(test))] fn f(o: Option<u8>) -> u8 { o.unwrap() }"),
        [1, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        counts("#[tokio::test] async fn case() { Some(1).unwrap(); }"),
        [0; 6]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>) -> u8 {
                 o.unwrap_or(0) + o.unwrap_or_default() + o.unwrap_or_else(|| 0)
             }"
        ),
        [0; 6]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>, r: Result<u8, u8>) -> String {
                 let _ = serde_json::json!({ \"value\": r.expect(\"ok\") });
                 let _ = vec![o.map(Option::Some).map(Option::unwrap)];
                 format!(\"{}\", o.expect(\"present\"))
             }"
        ),
        [1, 0, 2, 0, 0, 0]
    );
    assert_eq!(
        counts("fn f() { tokio::select! { _ = a => unreachable!(\"never\"), } }"),
        [0, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        counts("impl S { #[cfg(test)] fn f(&self) { self.0.unwrap(); } }"),
        [0; 6]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>) -> u8 {
                 #[cfg(test)]
                 let hook = o.unwrap();
                 #[cfg(test)]
                 if hook > 0 { o.expect(\"hooked\"); }
                 #[cfg(test)]
                 panic!(\"hooked\");
                 let s = S { #[cfg(test)] hook: o.unwrap(), value: 0 };
                 match o { #[cfg(test)] Some(0) => unreachable!(), _ => s.value }
             }"
        ),
        [0; 6]
    );
    let modules: Vec<_> = scan_panic_sites(
        "mod flat; #[cfg(unix)] mod platform; #[cfg(test)] mod tests; mod r#static;
         mod outer { #[path = \"x.rs\"] mod inner; }",
    )
    .unwrap()
    .modules
    .into_iter()
    .map(|module| (module.within.join("::"), module.name, module.path))
    .collect();
    assert_eq!(
        modules,
        [
            (String::new(), "flat".to_owned(), None),
            (String::new(), "platform".to_owned(), None),
            (String::new(), "static".to_owned(), None),
            (
                "outer".to_owned(),
                "inner".to_owned(),
                Some("x.rs".to_owned())
            ),
        ]
    );
}

#[test]
fn the_panic_site_scanner_follows_paths_macros_and_modules_and_rejects_what_it_cannot_read() {
    let scan = |source: &str| scan_panic_sites(source).unwrap();
    let counts = |source: &str| scan(source).counts;
    // A path outside any macro, so only the path visitor can see it.
    assert_eq!(
        counts(
            "fn f(v: Vec<Option<u8>>) -> Vec<u8> { v.into_iter().map(Option::unwrap).collect() }"
        ),
        [1, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>, r: Result<u8, ()>, l: std::sync::LockResult<u8>) -> u8 {
                 <Option<u8>>::unwrap(o) + <Result<u8, ()>>::expect(r, \"x\")
                     + std::sync::LockResult::unwrap(l)
             }"
        ),
        [2, 0, 1, 0, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>, r: Result<u8, ()>) -> String {
                 let _ = vec![Option::<u8>::unwrap(o)];
                 format!(\"{}\", <Result<u8, ()>>::expect_err(r, \"x\"))
             }"
        ),
        [1, 0, 0, 1, 0, 0]
    );
    for gate in ["#[cfg(any(test, unix))]", "#[cfg(feature = \"other\")]"] {
        assert_eq!(
            counts(&format!(
                "{gate} fn f(o: Option<u8>) -> u8 {{ o.unwrap() }}"
            )),
            [1, 0, 0, 0, 0, 0],
            "{gate}"
        );
    }
    assert_eq!(
        counts("macro_rules! fail { () => { panic!(\"never\") } }"),
        [0, 0, 0, 0, 1, 0]
    );
    assert_eq!(
        counts("fn f() { mod inner { pub fn g(o: Option<u8>) -> u8 { o.unwrap() } } }"),
        [1, 0, 0, 0, 0, 0]
    );
    for inner in ["#![cfg(test)]", "#![cfg(feature = \"test-support\")]"] {
        assert_eq!(
            counts(&format!(
                "{inner}\nfn f(o: Option<u8>) -> u8 {{ o.unwrap() }}"
            )),
            [0; 6],
            "{inner}"
        );
    }
    for marker in [
        "#[cfg_attr(unix, test)]",
        "#[cfg_attr(not(miri), tokio::test)]",
    ] {
        assert_eq!(
            counts(&format!("{marker} fn case() {{ Some(1).unwrap(); }}")),
            [0; 6],
            "{marker}"
        );
    }
    let declared = scan("#[path = \"platform/linux.rs\"] mod platform;").modules;
    assert_eq!(declared.len(), 1);
    assert_eq!(declared[0].path.as_deref(), Some("platform/linux.rs"));
    assert_eq!(
        scan("include!(\"generated.rs\");").rejected,
        [INCLUDE_REJECTION]
    );
    assert_eq!(
        scan("fn f() -> u8 { include!(\"value.rs\") }").rejected,
        [INCLUDE_REJECTION]
    );
    assert!(
        scan(
            "const A: &str = include_str!(\"a.txt\"); const B: &[u8] = include_bytes!(\"b.bin\");"
        )
        .rejected
        .is_empty()
    );
    assert_eq!(
        scan("cfg_if::cfg_if! { if #[cfg(unix)] { mod platform; } else { mod other; } }").rejected,
        [MACRO_MODULE_REJECTION, MACRO_MODULE_REJECTION]
    );
}
