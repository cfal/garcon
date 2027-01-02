use garcon_cli::client::{GarconClient, GarconClientError};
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
    cli_presentation::{CliBodyDisclosure, CliPresentation, CliRowFormat},
    executors::{CreateExecutorRequest, ExecutorConnectionTarget, UpdateExecutorRequest},
    ticket_commands::{HttpTicketMutationRequest, TicketMutationPayload},
    tickets::{TicketHistoryQuery, TicketListQuery, TicketReadQuery},
    workspace_reads::{ListChatsRequest, ReadChatRequest, SearchTranscriptsRequest},
};
use garcon_js::{OptionalNullable, json::Opaque};
use serde_json::json;

const CHAT: &str = "1234567890123456";
pub(crate) const TAGGED_CHAT: &str = "1234567890123457";
pub(crate) const TARGET: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const TICKET: &str = "synthetic";

pub(crate) struct ClientCall {
    pub(crate) method: &'static str,
    pub(crate) operations: &'static [&'static str],
    pub(crate) result: Result<(), GarconClientError>,
}

pub(crate) async fn call_every_client_method(
    client: &GarconClient,
    mut observe: impl FnMut(ClientCall),
) {
    let chat = ChatId::parse_str(CHAT).unwrap();
    let source = ChatId::parse_str("2345678901234567").unwrap();
    let empty = Opaque::from_value(json!({}));
    let routing = CommandRoutingOverrides {
        api_provider_id: OptionalNullable::ABSENT,
        model_endpoint_id: OptionalNullable::ABSENT,
        model_protocol: OptionalNullable::ABSENT,
    };
    macro_rules! call {
        ($method:ident($($arg:expr),* $(,)?) => [$($operation:literal),+ $(,)?]) => {
            observe(ClientCall {
                method: stringify!($method),
                operations: &[$($operation),+],
                result: client.$method($($arg,)* None).await.map(|_| ()),
            })
        };
    }
    call!(get_chat_snapshot(CHAT, 0) => ["GET /api/v1/chats/snapshot"]);
    call!(update_chat_title(&UpdateChatTitleRequest {
        chat_id: CHAT.into(),
        title: "test".into()
    }) => ["PUT /api/v1/app/session-name"]);
    call!(start_chat(&StartChatCommandRequest {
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
    }) => ["POST /api/v1/chats/start"]);
    call!(run_chat(&AgentRunCommandRequest {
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
        add_preamble_ids: None,
    }) => ["POST /api/v1/chats/run"]);
    call!(steer_chat(&SteerCommandRequest {
        client_request_id: "steer".into(),
        client_message_id: "message".into(),
        chat_id: chat.clone(),
        transcript_view_id: "view".into(),
        content: "synthetic".into(),
        question_reply: None,
        add_preamble_ids: None,
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        user_message_presentation: None,
        when_turn_unavailable: None,
    }) => ["POST /api/v1/chats/steer"]);
    call!(stop_chat(&AgentStopCommandRequest {
        client_request_id: "stop".into(),
        chat_id: chat.clone(),
        agent_id: None,
    }) => ["POST /api/v1/chats/stop"]);
    call!(decide_permission(&PermissionDecisionCommandRequest {
        client_request_id: "decision".into(),
        chat_id: chat.clone(),
        permission_occurrence_id: "permission".into(),
        allow: false,
        always_allow: false,
        response: None,
        control: ChatTransientControlAction {
            server_instance_id: client.server_instance_id().into(),
            chat_id: CHAT.into(),
            run_id: "run".into(),
            permission_occurrence_id: "permission".into(),
        },
    }) => ["POST /api/v1/chats/permissions/decision"]);
    call!(fork_chat(&ForkChatCommandRequest {
        source_chat_id: source.clone(),
        chat_id: chat.clone(),
        up_to_ordinal: None,
        allow_handoff_fork: None,
        transcript_view_id: None,
        client_request_id: None,
    }) => ["POST /api/v1/chats/fork"]);
    call!(fork_run(&ForkRunCommandRequest {
        expected_source: None,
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
    }) => ["POST /api/v1/chats/fork-run"]);
    call!(read_chat(&ReadChatRequest {
        text_limit: None,
        chat_id: chat.clone(),
        ordinal: Some(1),
        before: 2,
        after: 1,
        limit: None,
        include_errors: false,
        included_categories: vec![],
        transcript_view_id: Some("synthetic-view".into()),
    }) => ["POST /api/v1/chats/read-window"]);
    call!(get_transcript_export(
        CHAT,
        TranscriptExportFormat::Markdown,
        &[]
    ) => ["GET /api/v1/chats/export"]);
    call!(get_chat_handoff_artifact(CHAT, 1000) => ["GET /api/v1/chats/handoff-artifact"]);
    call!(chat_catalog(&ListChatsRequest {
        filter: None,
        limit: 3,
        offset: 0,
    }) => ["POST /api/v1/chats/catalog"]);
    call!(get_settings() => ["GET /api/v1/app/settings"]);
    call!(get_preambles(garcon_cli::client::LibraryQuery::List("prompts")) => ["GET /api/v1/preambles"]);
    call!(chat_selection(TAGGED_CHAT) => ["GET /api/v1/chats/preambles"]);
    call!(expand_prompt(&garcon_contract::preambles::ExpandPreambleRequest {
        id: "review".into(),
        arguments: garcon_contract::snippets::SnippetArgumentsInput::Default,
        context: garcon_contract::preambles::PreambleExpansionContext::Cli {
            chat_id: None, project_path: None,
        },
    }) => ["POST /api/v1/preambles/expand"]);
    call!(list_executors() => ["GET /api/v1/executors"]);
    call!(create_executor(&CreateExecutorRequest {
        label: "fixture".into(),
        allow_executor_management: None,
        allow_controller_cli: None,
        no_tls: None,
        allow_unverified_tls: None,
        target: ExecutorConnectionTarget::ExecutorConnects {
            advertised_url: None
        },
    }) => ["POST /api/v1/executors"]);
    call!(update_executor(
        TARGET,
        &serde_json::from_value::<UpdateExecutorRequest>(json!({ "label": "fixture" })).unwrap()
    ) => ["PATCH /api/v1/executors/:executorId"]);
    call!(delete_executor(TARGET) => ["DELETE /api/v1/executors/:executorId"]);
    call!(get_executor_connection(TARGET) => ["GET /api/v1/executors/:executorId/connection"]);
    call!(get_executor_providers() => ["GET /api/v1/api-provider-assignments"]);
    call!(assign_executor_provider(TARGET, "synthetic") => ["PUT /api/v1/api-provider-assignments"]);
    call!(unassign_executor_provider(TARGET, "synthetic") => ["DELETE /api/v1/api-provider-assignments"]);
    call!(get_scheduled_prompts() => ["GET /api/v1/scheduled-prompts"]);
    call!(create_scheduled_prompt(&empty) => ["POST /api/v1/scheduled-prompts"]);
    call!(update_scheduled_prompt(&empty) => ["PUT /api/v1/scheduled-prompts"]);
    call!(set_scheduled_prompt_enabled(&empty) => ["PUT /api/v1/scheduled-prompts/enabled"]);
    call!(delete_scheduled_prompt(&empty) => ["DELETE /api/v1/scheduled-prompts"]);
    call!(get_model_catalog(None, None) => ["GET /api/v1/models"]);
    call!(get_ticket_bootstrap() => ["GET /api/v1/tickets/bootstrap"]);
    call!(get_ticket_project_default("/synthetic") => ["POST /api/v1/tickets/project-default"]);
    call!(list_tickets(
        &serde_json::from_value::<TicketListQuery>(json!({})).unwrap()
    ) => ["GET /api/v1/tickets"]);
    call!(read_ticket(&TicketReadQuery {
        ticket_id: TICKET.into(),
        include_description: None,
        comment_limit: None,
        before_comment_sequence: None,
        expected_collection_revision: None,
    }) => ["GET /api/v1/tickets/detail"]);
    call!(get_ticket_history(&TicketHistoryQuery {
        ticket_id: TICKET.into(),
        limit: None,
        before_sequence: None
    }) => ["GET /api/v1/tickets/history"]);
    call!(mutate_ticket(&HttpTicketMutationRequest {
        request_id: "request".into(),
        expected_store_id: "store".into(),
        from_chat_id: None,
        payload: TicketMutationPayload::Comment {
            ticket_id: TICKET.into(),
            body: "synthetic".into()
        },
    }) => ["POST /api/v1/tickets/mutate"]);
    call!(get_turn_receipt(CHAT, "turn") => ["GET /api/v1/chats/turn-receipt"]);
    call!(search_chats(
        &serde_json::from_value(json!({"query":"synthetic"})).unwrap()
    ) => ["POST /api/v1/chats/search"]);
    call!(search_transcripts(&SearchTranscriptsRequest {
        role: None,
        query: "synthetic".into(),
        filter: Some("title:synthetic".into()),
        sort: garcon_contract::chat_search::ChatSearchSort::Relevance,
        offset: 0,
        limit: 2,
        snippet_limit: 1,
    }) => ["POST /api/v1/chats/search-page"]);
    call!(get_transcript_search_status() => ["GET /api/v1/chats/search/status"]);
    call!(rebuild_transcript_search() => ["POST /api/v1/chats/search/rebuild"]);
    call!(set_transcript_search_enabled(true) => ["PUT /api/v1/app/settings"]);
    call!(lookup_native_session(
        &garcon_contract::native_session_lookup::NativeSessionLookupRequest {
            native_session_id: "synthetic".into(),
            executor_id: Some(client.default_executor_id().to_owned()),
            agent: None,
        }
    ) => ["POST /api/v1/chats/lookup-native-session"]);
    call!(set_chat_pinned(&SetChatPinnedRequest {
        chat_id: CHAT.into(),
        is_pinned: true
    }) => ["PUT /api/v1/chats/pin"]);
    call!(set_chat_archived(&SetChatArchivedRequest {
        chat_id: CHAT.into(),
        is_archived: true
    }) => ["PUT /api/v1/chats/archive"]);
    call!(set_chat_parent(&SetChatParentRequest {
        chat_id: chat.clone(),
        parent_chat_id: None
    }) => ["PUT /api/v1/chats/parent"]);
    call!(set_chat_tags(&SetChatTagsRequest {
        chat_id: TAGGED_CHAT.into(),
        tags: vec!["fixture".into()]
    }) => ["GET /api/v1/chats/tags", "PUT /api/v1/chats/tags"]);
    call!(list_browser_tabs(client.default_executor_id()) => ["GET /api/v1/browser/tabs"]);
    call!(open_browser_tab(&BrowserOpenHttpRequest {
        executor_id: TARGET.into(),
        url: None,
        viewport: None,
    }) => ["POST /api/v1/browser/tabs"]);
    call!(close_browser_tab(&BrowserCloseHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
    }) => ["DELETE /api/v1/browser/tabs"]);
    call!(navigate_browser_tab(&BrowserNavigateHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        navigation: BrowserNavigation::Reload,
    }) => ["POST /api/v1/browser/tabs/navigate"]);
    call!(control_browser_tab(&BrowserControlHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        action: BrowserControlAction::Release,
    }) => ["POST /api/v1/browser/tabs/control"]);
    call!(answer_browser_dialog(&BrowserDialogHttpRequest {
        dialog_id: "Exact-ID".into(),
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        accept: false,
        prompt_text: None,
    }) => ["POST /api/v1/browser/tabs/dialog"]);
    call!(automate_browser_tab(&BrowserAutomateHttpRequest {
        executor_id: TARGET.into(),
        runtime_id: None,
        tab_id: "tab".into(),
        action: BrowserAutomationAction::Snapshot,
    }) => ["POST /api/v1/browser/tabs/automate"]);
    call!(get_chat_row_target(&chat) => ["GET /api/v1/chats/rows"]);
    call!(add_chat_row(&AddChatRowRequest {
        client_request_id: "row".into(),
        client_message_id: "message".into(),
        chat_id: chat,
        transcript_view_id: "view".into(),
        presentation: CliPresentation::Info,
        format: CliRowFormat::Plain,
        disclosure: CliBodyDisclosure::Expanded,
        title: None,
        content: "synthetic".into(),
    }) => ["POST /api/v1/chats/rows"]);
}
