use crate::{remote_fault_test, support::remote_faults};

use std::{cell::RefCell, collections::BTreeSet, fs, path::Path, rc::Rc};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_cli::client::GarconClient;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    browser::{
        BrowserAutomateHttpRequest, BrowserAutomationAction, BrowserCloseHttpRequest,
        BrowserControlAction, BrowserControlHttpRequest, BrowserDialogHttpRequest,
        BrowserNavigateHttpRequest, BrowserNavigation, BrowserOpenHttpRequest,
    },
    chat_command_contracts::{
        AgentRunCommandRequest, AgentStopCommandRequest, ClientChatStartOrigin,
        CommandRoutingOverrides, ForkChatCommandRequest, ForkRunCommandRequest,
        PermissionDecisionCommandRequest, StartChatCommandRequest, SteerCommandRequest,
    },
    chat_export_contracts::TranscriptExportFormat,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_order_contracts::{SetChatArchivedRequest, SetChatPinnedRequest},
    chat_parent_contracts::SetChatParentRequest,
    chat_row_contracts::AddChatRowRequest,
    chat_tags_contracts::SetChatTagsRequest,
    chat_title_contracts::UpdateChatTitleRequest,
    chat_transient_feed::ChatTransientControlAction,
    chat_view::ChatMessagesRequest,
    cli_presentation::{CliBodyDisclosure, CliPresentation, CliRowFormat},
    cli_runtime_paths::RuntimeSelection,
    executors::{CreateExecutorRequest, ExecutorConnectionTarget, UpdateExecutorRequest},
    ticket_commands::{HttpTicketMutationRequest, TicketMutationPayload},
    tickets::{TicketHistoryQuery, TicketListQuery, TicketReadQuery},
    workspace_reads::{ListChatsRequest, ReadChatRequest, SearchTranscriptsRequest},
};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_link::cli_protocol::{CLI_OPERATIONS, CliHttpRequest};
use garcon_remote_client::remote_client::cli_dispatcher::{
    CliRouteResponse, ControllerCliRoutes, DelegatedCliContext,
};
use remote_faults::cli::{CONTROLLER, bind_discoverable_dispatcher, discover_client};
use serde_json::json;
use syn::{ImplItem, ItemImpl, Type, Visibility, visit::Visit};

const CHAT: &str = "1234567890123456";
const TARGET: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const TICKET: &str = "synthetic";

#[derive(Default)]
struct RecordingRoutes(RefCell<Vec<&'static str>>);

#[async_trait(?Send)]
impl ControllerCliRoutes for RecordingRoutes {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        context: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        context.assert_current().unwrap();
        if let Some(target) = request.executor_id.as_deref() {
            assert_eq!(target, TARGET);
            assert_ne!(context.executor_id(), target);
        }
        let operation = request.operation.as_str();
        self.0.borrow_mut().push(operation);
        let (status, body) = if operation == "GET /api/v1/chats/tags" {
            (200, json!({"success": true, "chatId": CHAT, "tags": []}))
        } else {
            (
                400,
                json!({"error": "Synthetic boundary rejection", "errorCode": "VALIDATION_FAILED", "retryable": false}),
            )
        };
        Some(CliRouteResponse {
            status,
            retry_after: None,
            body: Some(
                stream::iter([Ok(Bytes::from(serde_json::to_vec(&body).unwrap()))]).boxed_local(),
            ),
        })
    }
}

remote_fault_test! {
async fn every_rust_client_operation_is_forwarded_and_nothing_else_is_allowlisted() {
    let routes = Rc::new(RecordingRoutes::default());
    let lanes = Rc::new(RefCell::new(Vec::new()));
    remote_faults::in_both_directions_with_reverse_requests(
        Rc::new({
            let lanes = lanes.clone();
            move |rpc| lanes.borrow_mut().push(rpc)
        }),
        async |fixture| {
            let (bind, described) = bind_discoverable_dispatcher(routes.clone());
            for rpc in lanes.take() {
                bind(rpc);
            }
            fixture.start_cli_gateway().await;
            let client = discover_client(&fixture.project, RuntimeSelection::Executor).await;
            assert!(described.get());
            assert_eq!(
                client.default_executor_id(),
                fixture.client.get_info(None).await.unwrap().executor_id
            );
            let covered = exercise(&client, &routes).await;
            assert_eq!(
                covered,
                public_client_methods(),
                "Rust client methods exercised"
            );
            let seen: BTreeSet<_> = routes.0.take().into_iter().collect();
            assert_eq!(seen, CLI_OPERATIONS.iter().map(|operation| operation.as_str()).collect());
        },
    )
    .await;
}
}

async fn exercise(client: &GarconClient, routes: &RecordingRoutes) -> BTreeSet<String> {
    let chat = ChatId::parse_str(CHAT).unwrap();
    let source = ChatId::parse_str("2345678901234567").unwrap();
    let empty = Opaque::from_value(json!({}));
    let routing = CommandRoutingOverrides {
        api_provider_id: OptionalNullable::ABSENT,
        model_endpoint_id: OptionalNullable::ABSENT,
        model_protocol: OptionalNullable::ABSENT,
    };
    let mut covered = BTreeSet::new();
    macro_rules! exercise {
        ($method:ident($($arg:expr),* $(,)?)) => {{
            let before = routes.0.borrow().len();
            let result = client.$method($($arg,)* None).await;
            let expected = if stringify!($method) == "set_chat_tags" { 2 } else { 1 };
            assert_eq!(routes.0.borrow().len() - before, expected, "{}: {:?}", stringify!($method), result.err());
            assert!(covered.insert(stringify!($method).to_owned()));
        }};
    }
    exercise!(get_chat_snapshot(CHAT, 0));
    exercise!(update_chat_title(&UpdateChatTitleRequest {
        chat_id: CHAT.into(),
        title: "test".into()
    }));
    exercise!(start_chat(&StartChatCommandRequest {
        origin: ClientChatStartOrigin::Cli,
        client_request_id: "start".into(),
        client_message_id: "message".into(),
        chat_id: chat.clone(),
        parent_chat_id: None,
        agent_id: "synthetic".into(),
        project_path: "/synthetic".into(),
        executor_id: OptionalNullable::some(client.default_executor_id().to_owned()),
        model: "synthetic".into(),
        routing: routing.clone(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        agent_settings: AgentSettingsEnvelope {
            owner_id: "synthetic".into(),
            schema_version: 1,
            values: empty.clone(),
        },
        command: "synthetic".into(),
        images: None,
        tags: vec![],
        user_message_presentation: None,
        ordered_preamble_ids: None,
    }));
    exercise!(run_chat(&AgentRunCommandRequest {
        client_request_id: "run".into(),
        client_message_id: "message".into(),
        chat_id: chat.clone(),
        transcript_view_id: "view".into(),
        excluded_resend_ordinals: None,
        command: "synthetic".into(),
        images: None,
        permission_mode: None,
        thinking_mode: None,
        agent_settings: None,
        model: None,
        routing: routing.clone(),
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        tags_to_add: None,
        permission_fallback_policy: None,
        handoff: None,
        user_message_presentation: None,
        question_reply: None,
    }));
    exercise!(steer_chat(&SteerCommandRequest {
        client_request_id: "steer".into(),
        client_message_id: "message".into(),
        chat_id: chat.clone(),
        transcript_view_id: "view".into(),
        content: "synthetic".into(),
        question_reply: None,
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        user_message_presentation: None,
        when_turn_unavailable: None,
    }));
    exercise!(stop_chat(&AgentStopCommandRequest {
        client_request_id: "stop".into(),
        chat_id: chat.clone(),
        agent_id: None,
    }));
    exercise!(decide_permission(&PermissionDecisionCommandRequest {
        client_request_id: "decision".into(),
        chat_id: chat.clone(),
        permission_occurrence_id: "permission".into(),
        allow: false,
        always_allow: false,
        response: None,
        control: ChatTransientControlAction {
            server_instance_id: CONTROLLER.into(),
            chat_id: CHAT.into(),
            run_id: "run".into(),
            permission_occurrence_id: "permission".into(),
        },
    }));
    exercise!(fork_chat(&ForkChatCommandRequest {
        source_chat_id: source.clone(),
        chat_id: chat.clone(),
        up_to_ordinal: None,
        allow_handoff_fork: None,
        transcript_view_id: None,
        client_request_id: None,
    }));
    exercise!(fork_run(&ForkRunCommandRequest {
        client_request_id: "fork-run".into(),
        client_message_id: "message".into(),
        source_chat_id: source,
        chat_id: chat.clone(),
        command: "synthetic".into(),
        allow_handoff_fork: None,
        images: None,
        permission_mode: None,
        thinking_mode: None,
        agent_settings: None,
        model: None,
        routing,
    }));
    exercise!(get_chat_messages(&ChatMessagesRequest {
        chat_id: CHAT.into(),
        limit: None,
        before_ordinal: None,
        transcript_view_id: None,
        purpose: None,
    }));
    exercise!(read_chat(&ReadChatRequest {
        chat_id: ChatId::parse_str(CHAT).unwrap(),
        ordinal: Some(1),
        before: 2,
        after: 1,
        limit: None,
        included_categories: vec![],
        transcript_view_id: Some("synthetic-view".into()),
    }));
    exercise!(get_transcript_export(
        CHAT,
        TranscriptExportFormat::Markdown,
        &[]
    ));
    exercise!(get_chat_handoff_artifact(CHAT, 1000));
    exercise!(list_chats());
    exercise!(chat_catalog(&ListChatsRequest {
        filter: None,
        limit: 3,
        offset: 0,
    }));
    exercise!(get_settings());
    exercise!(get_preambles());
    exercise!(list_executors());
    exercise!(create_executor(&CreateExecutorRequest {
        label: "fixture".into(),
        allow_executor_management: None,
        allow_controller_cli: None,
        no_tls: None,
        allow_unverified_tls: None,
        target: ExecutorConnectionTarget::ExecutorConnects {
            advertised_url: None
        },
    }));
    exercise!(update_executor(
        TARGET,
        &serde_json::from_value::<UpdateExecutorRequest>(json!({ "label": "fixture" })).unwrap()
    ));
    exercise!(delete_executor(TARGET));
    exercise!(get_executor_connection(TARGET));
    exercise!(get_executor_providers());
    exercise!(assign_executor_provider(TARGET, "synthetic"));
    exercise!(unassign_executor_provider(TARGET, "synthetic"));
    exercise!(get_scheduled_prompts());
    exercise!(create_scheduled_prompt(&empty));
    exercise!(update_scheduled_prompt(&empty));
    exercise!(set_scheduled_prompt_enabled(&empty));
    exercise!(delete_scheduled_prompt(&empty));
    exercise!(get_model_catalog(None, None));
    exercise!(get_ticket_bootstrap());
    exercise!(get_ticket_project_default("/synthetic"));
    exercise!(list_tickets(
        &serde_json::from_value::<TicketListQuery>(json!({})).unwrap()
    ));
    exercise!(read_ticket(&TicketReadQuery {
        ticket_id: TICKET.into(),
        include_description: None,
        comment_limit: None,
        before_comment_sequence: None,
        expected_collection_revision: None,
    }));
    exercise!(get_ticket_history(&TicketHistoryQuery {
        ticket_id: TICKET.into(),
        limit: None,
        before_sequence: None
    }));
    exercise!(mutate_ticket(&HttpTicketMutationRequest {
        request_id: "request".into(),
        expected_store_id: "store".into(),
        from_chat_id: None,
        payload: TicketMutationPayload::Comment {
            ticket_id: TICKET.into(),
            body: "synthetic".into()
        },
    }));
    exercise!(get_turn_receipt(CHAT, "turn"));
    exercise!(search_chats(
        &serde_json::from_value(json!({"query":"synthetic"})).unwrap()
    ));
    exercise!(search_transcripts(&SearchTranscriptsRequest {
        query: "synthetic".into(),
        filter: Some("title:synthetic".into()),
        sort: garcon_contract::chat_search::ChatSearchSort::Relevance,
        offset: 0,
        limit: 2,
        snippet_limit: 1,
    }));
    exercise!(get_transcript_search_status());
    exercise!(rebuild_transcript_search());
    exercise!(set_transcript_search_enabled(true));
    exercise!(lookup_native_session(
        &garcon_contract::native_session_lookup::NativeSessionLookupRequest {
            native_session_id: "synthetic".into(),
            executor_id: Some(client.default_executor_id().to_owned()),
            agent: None,
        }
    ));
    exercise!(set_chat_pinned(&SetChatPinnedRequest {
        chat_id: CHAT.into(),
        is_pinned: true
    }));
    exercise!(set_chat_archived(&SetChatArchivedRequest {
        chat_id: CHAT.into(),
        is_archived: true
    }));
    exercise!(set_chat_parent(&SetChatParentRequest {
        chat_id: chat.clone(),
        parent_chat_id: None
    }));
    exercise!(set_chat_tags(&SetChatTagsRequest {
        chat_id: CHAT.into(),
        tags: vec!["fixture".into()]
    }));
    exercise!(list_browser_tabs(client.default_executor_id()));
    exercise!(open_browser_tab(&BrowserOpenHttpRequest {
        executor_id: TARGET.into(),
        url: None,
        viewport: None,
    }));
    exercise!(close_browser_tab(&BrowserCloseHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
    }));
    exercise!(navigate_browser_tab(&BrowserNavigateHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        navigation: BrowserNavigation::Reload,
    }));
    exercise!(control_browser_tab(&BrowserControlHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        action: BrowserControlAction::Release,
    }));
    exercise!(answer_browser_dialog(&BrowserDialogHttpRequest {
        dialog_id: "Exact-ID".into(),
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        accept: false,
        prompt_text: None,
    }));
    exercise!(automate_browser_tab(&BrowserAutomateHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        action: BrowserAutomationAction::Snapshot,
    }));
    exercise!(get_chat_row_target(&chat));
    exercise!(add_chat_row(&AddChatRowRequest {
        client_request_id: "row".into(),
        client_message_id: "message".into(),
        chat_id: chat,
        transcript_view_id: "view".into(),
        presentation: CliPresentation::Info,
        format: CliRowFormat::Plain,
        disclosure: CliBodyDisclosure::Expanded,
        title: None,
        content: "synthetic".into(),
    }));
    covered
}

fn public_client_methods() -> BTreeSet<String> {
    #[derive(Default)]
    struct ClientMethods(BTreeSet<String>);
    impl<'ast> Visit<'ast> for ClientMethods {
        fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
            if item.trait_.is_some()
                || !matches!(&*item.self_ty, Type::Path(path) if path.path.is_ident("GarconClient"))
            {
                return;
            }
            for method in &item.items {
                if let ImplItem::Fn(method) = method {
                    let name = method.sig.ident.to_string();
                    if matches!(method.vis, Visibility::Public(_))
                        && !matches!(
                            name.as_str(),
                            "new" | "server_instance_id" | "default_executor_id" | "workspace_name"
                        )
                    {
                        assert!(self.0.insert(name));
                    }
                }
            }
        }
    }
    fn visit(path: &Path, methods: &mut ClientMethods) {
        if path.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                visit(&entry.unwrap().path(), methods);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            methods.visit_file(&syn::parse_file(&fs::read_to_string(path).unwrap()).unwrap());
        }
    }
    let mut methods = ClientMethods::default();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../garcon-cli/src");
    visit(&source.join("client.rs"), &mut methods);
    visit(&source.join("client"), &mut methods);
    methods.0
}
