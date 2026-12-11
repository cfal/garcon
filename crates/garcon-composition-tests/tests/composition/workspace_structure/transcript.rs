use std::path::{Path, PathBuf};

use syn::visit::Visit;

use super::syntax::{Source, is_call_with_first_argument};
use super::{crates_root, provider_source_roots, rust_sources};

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
        .chain([shared, crates_root().join("garcon-agents-acp/src")])
        .flat_map(|root| rust_sources(&root))
    {
        let source = Source::read(&path);
        let whole = source.whole();
        for legacy in ["AgentRunTracker", "subscribe_runtime_events", "run_tracker"] {
            assert!(!whole.mentions(legacy), "{path:?}: {legacy}");
        }
        if source.implements("AgentRuntimeExecution") {
            adapters += 1;
            assert!(whole.mentions("AgentRuntimePublisher"), "{path:?}");
        }
    }
    assert!(adapters > 0);
}

enum Shape {
    Expr(&'static str),
    Binding(&'static str),
    CallWith(&'static str, &'static str),
    Call(&'static str),
}

impl Shape {
    fn is_in(&self, source: &Source) -> bool {
        let production = source.production();
        match self {
            Self::Expr(pattern) => production.contains(pattern),
            Self::Binding(pattern) => production.contains_binding(pattern),
            Self::CallWith(function, argument) => {
                production.calls_with_first_argument(function, argument)
            }
            Self::Call(name) => !production.function_calls(name, false).is_empty(),
        }
    }
}

#[test]
fn tlv5_l07_03_audits_the_captured_publisher_in_each_native_runtime_family() {
    let adapter = Source::at("garcon-agents-common/src/execution/producer_adapter.rs");
    let production = adapter.production();
    assert!(production.contains("owner.publish(&operation, event)"));
    assert!(production.contains_binding("let binding = &operation.binding;"));
    let publish = adapter.function("publish_event");
    let emit = publish.position("self.emit(binding, provider(event))");
    for (receiver, lookup) in [
        (Some("bindings"), "get"),
        (Some("active"), "get"),
        (None, "get_chat"),
        (None, "latest_for_chat"),
    ] {
        let mut calls = publish.method_calls(receiver, lookup);
        if receiver.is_none() {
            calls.extend(publish.function_calls(lookup, false));
        }
        assert!(
            calls.iter().all(|call| emit < *call),
            "the adapter retargets a captured operation through {receiver:?}.{lookup}"
        );
    }

    let captures = [
        (
            "garcon-agents-common/src/cli_turn/execution.rs",
            Shape::Expr("runtime_operation(context.run_id, publish)"),
        ),
        (
            "garcon-agent-claude/src/execution.rs",
            Shape::Expr("runtime_operation(context.run_id, publish)"),
        ),
        (
            "garcon-agent-codex/src/execution.rs",
            Shape::Expr("codex_operation(&context.chat_id, &context.run_id, publish)"),
        ),
        (
            "garcon-agent-opencode/src/execution.rs",
            Shape::Expr("runtime_operation(request.run_id, publish)"),
        ),
        (
            "garcon-agent-pi/src/execution.rs",
            Shape::Expr("runtime_operation(context.run_id, publish)"),
        ),
        (
            "garcon-agents-acp/src/execution.rs",
            Shape::Expr("runtime_operation(context.run_id, publish)"),
        ),
        (
            "garcon-agents-common/src/direct/execution.rs",
            Shape::Expr("runtime_operation(context.run_id, publish)"),
        ),
        (
            "garcon-agent-antigravity/src/lib.rs",
            Shape::CallWith("Rc::new", "AcpExecution"),
        ),
        (
            "garcon-agent-cursor/src/integration.rs",
            Shape::CallWith("Rc::new", "AcpExecution"),
        ),
        (
            "garcon-agent-amp/src/lib.rs",
            Shape::CallWith("Rc::new", "CliTurnExecution::new"),
        ),
        (
            "garcon-agent-factory/src/lib.rs",
            Shape::CallWith("Rc::new", "CliTurnExecution::new"),
        ),
        (
            "garcon-agent-direct-anthropic-compatible/src/lib.rs",
            Shape::Call("create_direct_integration"),
        ),
        (
            "garcon-agent-direct-openai-compatible/src/lib.rs",
            Shape::Call("create_direct_integration"),
        ),
        (
            "garcon-agent-direct-openai-responses-compatible/src/lib.rs",
            Shape::Call("create_direct_integration"),
        ),
        (
            "garcon-agent-shell/src/execution.rs",
            Shape::Binding(
                "let binding = self.0.bindings.get(&request.context.producer_binding)?;",
            ),
        ),
    ];
    for (path, capture) in &captures {
        assert!(
            capture.is_in(&Source::at(path)),
            "{path} does not capture the admitted publisher"
        );
    }

    let emits = [
        (
            "garcon-agents-common/src/cli_turn/runtime.rs",
            Shape::Expr("publish_contained(&turn.operation.publish, event)"),
        ),
        (
            "garcon-agent-claude/src/turn_publisher.rs",
            Shape::Expr("(turn.operation.publish)(event)"),
        ),
        (
            "garcon-agent-codex/src/app_server/runtime/turn_events.rs",
            Shape::Expr("registry.borrow().source_for_client_turn(client, thread_id, turn_id)"),
        ),
        (
            "garcon-agent-codex/src/app_server/operation_routes.rs",
            Shape::Binding("let event = build(&owned.run_id);"),
        ),
        (
            "garcon-agent-codex/src/app_server/operation_routes.rs",
            Shape::Expr("(owned.publish)(event)"),
        ),
        (
            "garcon-agent-opencode/src/runtime.rs",
            Shape::Expr("(operation.publish)(event)"),
        ),
        (
            "garcon-agent-pi/src/pi_rpc_runtime/events.rs",
            Shape::Expr("turn.borrow().operation.publish.clone()"),
        ),
        (
            "garcon-agents-acp/src/agent_runtime/turn.rs",
            Shape::Expr("Rc::clone(&turn.operation.publish)"),
        ),
        (
            "garcon-agents-common/src/direct/direct_chat_runtime_base.rs",
            Shape::CallWith("(operation.publish)", "AgentRuntimeEvent::Rows"),
        ),
        (
            "garcon-agent-shell/src/execution.rs",
            Shape::Expr("state.emit(&invocation.binding, provider(terminal))"),
        ),
    ];
    for (path, emit) in &emits {
        assert!(
            emit.is_in(&Source::at(path)),
            "{path} no longer publishes through an operation"
        );
    }

    audit_covers_every_publishing_crate(&captures, &emits);
}

const SHARED_RUNTIMES: [(&str, &str); 7] = [
    ("garcon-agent-amp", "garcon-agents-common/src/cli_turn/"),
    ("garcon-agent-antigravity", "garcon-agents-acp/src/"),
    ("garcon-agent-cursor", "garcon-agents-acp/src/"),
    (
        "garcon-agent-direct-anthropic-compatible",
        "garcon-agents-common/src/direct/",
    ),
    (
        "garcon-agent-direct-openai-compatible",
        "garcon-agents-common/src/direct/",
    ),
    (
        "garcon-agent-direct-openai-responses-compatible",
        "garcon-agents-common/src/direct/",
    ),
    ("garcon-agent-factory", "garcon-agents-common/src/cli_turn/"),
];

fn audit_covers_every_publishing_crate(captures: &[(&str, Shape)], emits: &[(&str, Shape)]) {
    fn has_row(rows: &[(&str, Shape)], prefix: &str) -> bool {
        rows.iter().any(|(path, _)| path.starts_with(prefix))
    }
    let providers: Vec<String> = provider_source_roots()
        .iter()
        .map(|root| relative(root.parent().unwrap()))
        .collect();
    for provider in &providers {
        assert!(
            has_row(captures, &format!("{provider}/")),
            "{provider} has no captured-publisher row"
        );
        match SHARED_RUNTIMES
            .iter()
            .find(|(name, _)| *name == provider.as_str())
        {
            Some((_, runtime)) => {
                assert!(
                    has_row(captures, runtime) && has_row(emits, runtime),
                    "{provider} publishes through {runtime}, which has no captured-publisher and publication rows"
                );
            }
            None => assert!(
                has_row(emits, &format!("{provider}/")),
                "{provider} has no publication row and names no shared runtime"
            ),
        }
    }
    for (provider, _) in SHARED_RUNTIMES {
        assert!(
            providers.iter().any(|name| name == provider),
            "{provider} is not a provider crate"
        );
    }

    let shared = crates_root().join("garcon-agents-common/src");
    let acp = crates_root().join("garcon-agents-acp/src");
    for path in provider_source_roots()
        .into_iter()
        .chain([shared.clone(), acp.clone()])
        .flat_map(|root| rust_sources(&root))
    {
        if !Source::read(&path).implements("AgentRuntimeExecution") {
            continue;
        }
        let file = relative(&path);
        assert!(
            captures.iter().any(|(row, _)| *row == file),
            "{file} implements AgentRuntimeExecution without a captured-publisher row"
        );
        let runtime = match path.strip_prefix(&shared) {
            Ok(inner) => Some(format!(
                "garcon-agents-common/src/{}/",
                relative_to(inner).split('/').next().unwrap()
            )),
            Err(_) => path
                .starts_with(&acp)
                .then(|| "garcon-agents-acp/src/".to_owned()),
        };
        if let Some(runtime) = runtime {
            assert!(
                has_row(emits, &runtime),
                "{runtime} executes turns without a publication row"
            );
        }
    }
}

fn relative(path: &Path) -> String {
    relative_to(path.strip_prefix(crates_root()).unwrap())
}

fn relative_to(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_str().unwrap())
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn tlv5_l09_03_native_activity_can_only_be_scheduled_by_history_activation() {
    let root = crates_root();
    for (name, expected) in [
        (
            "request_activation_check",
            "garcon-chats/src/native_activity_page_reader.rs",
        ),
        ("last_activity", "garcon-chats/src/native_activity.rs"),
    ] {
        let mut call_sites = Vec::new();
        for owner in [
            "garcon-chats",
            "garcon-controller",
            "garcon-execution",
            "garcon-http",
        ] {
            for path in rust_sources(&root.join(owner).join("src")) {
                let source = Source::read(&path);
                let production = source.production();
                let calls = production.method_calls(None, name).len()
                    + production.function_calls(name, true).len();
                for _ in 0..calls {
                    call_sites.push(path.strip_prefix(root).unwrap().to_owned());
                }
            }
        }
        assert_eq!(call_sites, [PathBuf::from(expected)], "{name}");
    }

    let surface = Source::at("garcon-controller/src/chat_surface.rs");
    let surface = surface.production();
    assert_eq!(surface.calls_to("NativeTranscriptActivity::new").len(), 1);
    assert!(
        surface
            .field_values("native_activity")
            .into_iter()
            .any(|value| is_call_with_first_argument(
                value,
                "Rc::new",
                "NativeTranscriptActivity::new"
            ))
    );
}

#[test]
fn keeps_ledger_conversation_projection_out_of_the_universal_execution_contract() {
    let roots = provider_source_roots().into_iter().chain([
        crates_root().join("garcon-agents-common/src"),
        crates_root().join("garcon-agents-acp/src"),
        crates_root().join("garcon-execution/src"),
        crates_root().join("garcon-runtime/src/agents"),
    ]);
    for path in roots.flat_map(|root| rust_sources(&root)) {
        assert!(
            !Source::read(&path).whole().mentions_part("prior_context"),
            "{path:?}"
        );
    }
    let launch = Source::at("garcon-execution/src/runtime_router/launch.rs");
    let launch = launch.production();
    let [carried] = launch.method_calls(None, "create_carried_context")[..] else {
        panic!("launch creates the carried context exactly once");
    };
    let admission = launch
        .method_calls(None, "start_with_admission")
        .into_iter()
        .min()
        .unwrap();
    assert!(carried < admission);
    let resume =
        Source::at("garcon-interface/src/execution_v5.rs").struct_fields("AgentResumeRequestV5");
    assert!(!resume.iter().any(|field| field.contains("carried_context")));
}
