//! Transcript rules: provider-neutral core, captured operation publishers, and
//! native activity scheduling.

use std::path::{Path, PathBuf};

use syn::visit::Visit;

use super::{crates_root, provider_source_roots, rust_sources, source_at};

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
