use crate::{
    script_permissions::ScriptPermissionKey,
    ticket_commands::{TICKET_ACTIONS, TicketAction, TicketMutationPayload, TicketReadPayload},
};

use super::ScriptCall;

const START_OPTIONS: &[&str] = &[
    "title",
    "project_path",
    "tags",
    "copy_history",
    "agent_id",
    "executor_id",
    "provider_id",
    "endpoint_id",
    "model",
    "reasoning_effort",
    "permission_mode",
    "script_permissions",
    "preambles",
    "message_title",
    "type",
    "color",
    "collapsible",
    "ref",
];
const ROW_OPTIONS: &[&str] = &[
    "title",
    "markdown",
    "collapsible",
    "type",
    "idempotency_key",
    "color",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptFunction {
    ChatId,
    GetPreambleData,
    SetPreambleData,
    DeletePreambleData,
    ReplyParent,
    WatchChildTurns,
    GetChildTurn,
    WatchTurns,
    GetTurn,
    ArchiveChildChat,
    StartChat,
    StartChildChat,
    ResumeChat,
    ResumeChildChat,
    StopChat,
    StopChildChat,
    DeleteChildChat,
    SendMessage,
    GetSavedWorkflow,
    CreateSavedWorkflow,
    UpdateSavedWorkflow,
    DeleteSavedWorkflow,
    ListSavedWorkflows,
    StartChildWorkflow,
    ListChildWorkflows,
    GetChildWorkflow,
    AnswerChildWorkflow,
    RetryChildWorkflow,
    StopChildWorkflow,
    ListChildChats,
    ListChats,
    SearchTranscripts,
    ReadChat,
    AddRow,
    AddChatRow,
    ChatStatus,
    ListAgents,
    ListModels,
    GetSnippet,
    CheckScript,
    CreateTextSnippet,
    CreateScriptSnippet,
    UpdateSnippet,
    ListPreambles,
    RenameChat,
    ArchiveChat,
    UnarchiveChat,
    PinChat,
    UnpinChat,
    SetChatTags,
    ListSchedules,
    GetSchedule,
    ScheduleHistory,
    CreateSchedule,
    UpdateSchedule,
    EnableSchedule,
    DisableSchedule,
    DeleteSchedule,
    ExportChat,
    ExportHandoff,
    ForkChat,
    AnswerPermission,
    AnswerQuestion,
    Ticket(TicketAction),
}

impl ScriptFunction {
    pub const TOP_LEVEL: [Self; 60] = [
        Self::ChatId,
        Self::SendMessage,
        Self::GetSavedWorkflow,
        Self::CreateSavedWorkflow,
        Self::UpdateSavedWorkflow,
        Self::DeleteSavedWorkflow,
        Self::ListSavedWorkflows,
        Self::StartChildWorkflow,
        Self::ListChildWorkflows,
        Self::GetChildWorkflow,
        Self::AnswerChildWorkflow,
        Self::RetryChildWorkflow,
        Self::StopChildWorkflow,
        Self::ListChildChats,
        Self::ReplyParent,
        Self::WatchChildTurns,
        Self::GetChildTurn,
        Self::WatchTurns,
        Self::GetTurn,
        Self::ArchiveChildChat,
        Self::StartChat,
        Self::StartChildChat,
        Self::ResumeChat,
        Self::ResumeChildChat,
        Self::StopChat,
        Self::StopChildChat,
        Self::DeleteChildChat,
        Self::ListChats,
        Self::SearchTranscripts,
        Self::ReadChat,
        Self::AddRow,
        Self::AddChatRow,
        Self::ChatStatus,
        Self::ListAgents,
        Self::ListModels,
        Self::GetSnippet,
        Self::CheckScript,
        Self::CreateTextSnippet,
        Self::CreateScriptSnippet,
        Self::UpdateSnippet,
        Self::ListPreambles,
        Self::RenameChat,
        Self::ArchiveChat,
        Self::UnarchiveChat,
        Self::PinChat,
        Self::UnpinChat,
        Self::SetChatTags,
        Self::ListSchedules,
        Self::GetSchedule,
        Self::ScheduleHistory,
        Self::CreateSchedule,
        Self::UpdateSchedule,
        Self::EnableSchedule,
        Self::DisableSchedule,
        Self::DeleteSchedule,
        Self::ExportChat,
        Self::ExportHandoff,
        Self::ForkChat,
        Self::AnswerPermission,
        Self::AnswerQuestion,
    ];

    pub fn changes_state(self, to_file: bool) -> bool {
        use ScriptFunction::*;
        match self {
            ExportChat | ExportHandoff => to_file,
            ChatId
            | GetPreambleData
            | GetChildTurn
            | GetTurn
            | ListSavedWorkflows
            | GetSavedWorkflow
            | ListChildWorkflows
            | GetChildWorkflow
            | ListChildChats
            | ListChats
            | SearchTranscripts
            | ReadChat
            | ChatStatus
            | ListAgents
            | ListModels
            | GetSnippet
            | CheckScript
            | ListPreambles
            | ListSchedules
            | GetSchedule
            | ScheduleHistory
            | Ticket(TicketAction::List | TicketAction::Read | TicketAction::History) => false,
            _ => true,
        }
    }

    pub fn preamble_only(self) -> bool {
        matches!(
            self,
            Self::GetPreambleData | Self::SetPreambleData | Self::DeletePreambleData
        )
    }

    pub fn all() -> impl Iterator<Item = Self> {
        Self::TOP_LEVEL
            .into_iter()
            .chain([
                Self::GetPreambleData,
                Self::SetPreambleData,
                Self::DeletePreambleData,
            ])
            .chain(
                TICKET_ACTIONS
                    .iter()
                    .filter_map(|verb| TicketAction::from_wire(verb).map(Self::Ticket)),
            )
    }

    pub fn from_qualified_name(name: &str) -> Option<Self> {
        Self::all().find(|function| function.qualified_name() == name)
    }

    const fn signature(self) -> (&'static [&'static str], &'static [&'static str]) {
        use TicketAction as Ticket;
        match self {
            Self::ChatId => (&[], &[]),
            Self::GetPreambleData => (&[], &["key", "default"]),
            Self::SetPreambleData => (&["key", "value"], &[]),
            Self::DeletePreambleData => (&["key"], &[]),
            Self::ReplyParent => (
                &["body"],
                &[
                    "title",
                    "collapsible",
                    "type",
                    "color",
                    "hide_chat_id",
                    "hide_name",
                ],
            ),
            Self::ArchiveChildChat
            | Self::StopChat
            | Self::StopChildChat
            | Self::DeleteChildChat => (&["chat_id"], &[]),
            Self::GetSnippet => (&["ref"], &[]),
            Self::CheckScript => (&["source"], &[]),
            Self::CreateTextSnippet => (&["title", "text"], &["alias", "default_arguments"]),
            Self::CreateScriptSnippet => (&["source"], &["title", "alias"]),
            Self::UpdateSnippet => (&["ref", "content", "expected_revision"], &[]),
            Self::GetSavedWorkflow => (&["workflow_id"], &[]),
            Self::CreateSavedWorkflow => (&["source"], &[]),
            Self::UpdateSavedWorkflow => (&["workflow_id", "source"], &["expected_revision"]),
            Self::DeleteSavedWorkflow => (&["workflow_id"], &["expected_revision"]),
            Self::GetSchedule => (&["schedule_id"], &[]),
            Self::EnableSchedule | Self::DisableSchedule | Self::DeleteSchedule => {
                (&["schedule_id"], &["expected_revision"])
            }
            Self::WatchTurns | Self::WatchChildTurns => (
                &["turns"],
                &["ref", "title", "collapsible", "type", "color"],
            ),
            Self::GetTurn | Self::GetChildTurn => (&["turn"], &["offset", "limit_bytes"]),
            Self::StartChat => (
                &["prompt"],
                START_OPTIONS.split_at(START_OPTIONS.len() - 1).0,
            ),
            Self::StartChildChat => (&["prompt"], START_OPTIONS),
            Self::StartChildWorkflow => (
                &[],
                &[
                    "workflow",
                    "source",
                    "inputs",
                    "title",
                    "ref",
                    "max_launches",
                    "executor_id",
                    "project_path",
                    "agent_id",
                    "provider_id",
                    "endpoint_id",
                    "model",
                    "reasoning_effort",
                    "permission_mode",
                    "script_permissions",
                ],
            ),
            Self::GetChildWorkflow => (&["run_id"], &["offset", "limit_bytes"]),
            Self::AnswerChildWorkflow => (&["run_id", "question_id"], &["choice", "fields"]),
            Self::RetryChildWorkflow => (&["run_id", "step_id", "attempt"], &[]),
            Self::StopChildWorkflow => (&["run_id"], &[]),
            Self::ResumeChat | Self::ResumeChildChat => (
                &["chat_id", "prompt"],
                &[
                    "allow_steer",
                    "agent_id",
                    "provider_id",
                    "endpoint_id",
                    "model",
                    "reasoning_effort",
                    "permission_mode",
                    "message_title",
                    "type",
                    "color",
                    "collapsible",
                ],
            ),
            Self::SendMessage => (&["recipients", "body"], &["hide_sender"]),
            Self::ListSavedWorkflows
            | Self::ListChildWorkflows
            | Self::ListChildChats
            | Self::ListPreambles
            | Self::ListSchedules => (&[], &["limit", "offset"]),
            Self::ListAgents => (&[], &["limit", "offset", "executor_id"]),
            Self::ListChats => (&[], &["limit", "offset", "filter"]),
            Self::SearchTranscripts => (
                &["query"],
                &["limit", "offset", "filter", "sort", "snippet_limit", "role"],
            ),
            Self::ReadChat => (
                &["chat_id"],
                &[
                    "include",
                    "text_limit",
                    "transcript_view_id",
                    "limit",
                    "ordinal",
                    "before",
                    "after",
                ],
            ),
            Self::AddRow => (&["body"], ROW_OPTIONS),
            Self::AddChatRow => (&["chat_id", "body"], ROW_OPTIONS),
            Self::ChatStatus
            | Self::ArchiveChat
            | Self::UnarchiveChat
            | Self::PinChat
            | Self::UnpinChat => (&[], &["chat_id"]),
            Self::RenameChat => (&["title"], &["chat_id"]),
            Self::SetChatTags => (&["tags"], &["chat_id"]),
            Self::ListModels => (
                &["agent_id"],
                &[
                    "limit",
                    "offset",
                    "provider_id",
                    "endpoint_id",
                    "executor_id",
                ],
            ),
            Self::ScheduleHistory => (&[], &["schedule_id", "limit"]),
            Self::CreateSchedule => (
                &[],
                &[
                    "after",
                    "expected_revision",
                    "busy",
                    "body",
                    "at",
                    "every",
                    "end_at",
                ],
            ),
            Self::UpdateSchedule => (
                &["schedule_id"],
                &[
                    "expected_revision",
                    "after",
                    "busy",
                    "body",
                    "at",
                    "every",
                    "end_at",
                ],
            ),
            Self::ExportChat => (
                &[],
                &[
                    "chat_id",
                    "cursor",
                    "limit_bytes",
                    "format",
                    "exclude",
                    "to_file",
                ],
            ),
            Self::ExportHandoff => (
                &[],
                &[
                    "chat_id",
                    "cursor",
                    "limit_bytes",
                    "context_window_size",
                    "to_file",
                ],
            ),
            Self::AnswerPermission => (&["chat_id", "request_id", "decision"], &[]),
            Self::AnswerQuestion => (&["chat_id", "request_id", "answers"], &[]),
            Self::ForkChat => (&["chat_id"], &["allow_handoff_fork"]),
            Self::Ticket(Ticket::Create) => (
                &["title"],
                &[
                    "description",
                    "project",
                    "priority",
                    "labels",
                    "assignee",
                    "parent_id",
                    "idempotency_key",
                ],
            ),
            Self::Ticket(Ticket::Update) => (
                &["ticket_id", "expected_revision", "patch"],
                &["idempotency_key"],
            ),
            Self::Ticket(Ticket::Claim | Ticket::Release | Ticket::Reopen) => {
                (&["ticket_id", "expected_revision"], &["idempotency_key"])
            }
            Self::Ticket(Ticket::Close) => (
                &["ticket_id", "expected_revision", "resolution"],
                &["comment", "idempotency_key"],
            ),
            Self::Ticket(Ticket::Comment) => (&["ticket_id", "body"], &["idempotency_key"]),
            Self::Ticket(Ticket::CommentEdit) => (
                &["ticket_id", "expected_revision", "comment_id", "body"],
                &["idempotency_key"],
            ),
            Self::Ticket(Ticket::CommentDelete) => (
                &["ticket_id", "expected_revision", "comment_id"],
                &["idempotency_key"],
            ),
            Self::Ticket(Ticket::Link | Ticket::Unlink) => (
                &[
                    "ticket_id",
                    "expected_revision",
                    "target_id",
                    "target_revision",
                    "kind",
                ],
                &["idempotency_key"],
            ),
            Self::Ticket(Ticket::List) => (
                &[],
                &[
                    "project",
                    "status",
                    "include_closed",
                    "priority",
                    "label",
                    "assignee",
                    "ready",
                    "query",
                    "limit",
                    "expected_collection_revision",
                    "before_number",
                ],
            ),
            Self::Ticket(Ticket::Read) => (
                &["ticket_id"],
                &[
                    "include_description",
                    "comment_limit",
                    "expected_collection_revision",
                    "before_comment_sequence",
                ],
            ),
            Self::Ticket(Ticket::History) => (&["ticket_id"], &["limit", "before_sequence"]),
        }
    }

    pub const fn required_parameters(self) -> &'static [&'static str] {
        self.signature().0
    }

    pub const fn positional_parameters(self) -> &'static [&'static str] {
        match self {
            Self::GetPreambleData => &["key"],
            Self::UpdateSnippet => &["ref", "content"],
            Self::ChatStatus
            | Self::ArchiveChat
            | Self::UnarchiveChat
            | Self::PinChat
            | Self::UnpinChat
            | Self::ExportChat
            | Self::ExportHandoff => &["chat_id"],
            _ => self.required_parameters(),
        }
    }

    pub const fn optional_parameters(self) -> &'static [&'static str] {
        self.signature().1
    }

    pub fn accepts_fields(self, fields: &serde_json::Map<String, serde_json::Value>) -> bool {
        self.accepts_binding(fields.keys().map(String::as_str), false)
    }

    pub(crate) fn positional_accepts_dict(self, name: &str) -> bool {
        matches!(
            (self, name),
            (Self::SetPreambleData, "value")
                | (Self::Ticket(TicketAction::Update), "patch")
                | (Self::GetTurn | Self::GetChildTurn, "turn")
        )
    }

    pub(crate) fn accepts_binding<'a>(
        self,
        keywords: impl Iterator<Item = &'a str> + Clone,
        dynamic: bool,
    ) -> bool {
        let (required, optional) = self.signature();
        let has = |key: &str| keywords.clone().any(|name| name == key);
        let can_supply = |key: &str| dynamic || has(key);
        if !keywords
            .clone()
            .all(|key| required.contains(&key) || optional.contains(&key))
            || !required.iter().all(|key| can_supply(key))
        {
            return false;
        }
        match self {
            Self::StartChildWorkflow => {
                !(has("workflow") && has("source"))
                    && (dynamic || has("workflow") || has("source"))
                    && (can_supply("model") || !(has("agent_id") || has("provider_id")))
            }
            Self::StartChat | Self::StartChildChat => {
                can_supply("model") || !(has("agent_id") || has("provider_id"))
            }
            Self::ReadChat => {
                if has("limit") {
                    !(has("ordinal") || has("before") || has("after"))
                } else {
                    can_supply("ordinal") || !(has("before") || has("after"))
                }
            }
            Self::CreateSchedule | Self::UpdateSchedule => {
                !(has("at") && has("after"))
                    && (can_supply("every") || (!has("end_at") && (has("at") || has("after"))))
            }
            Self::Ticket(TicketAction::List) => {
                !has("before_number") || can_supply("expected_collection_revision")
            }
            Self::Ticket(TicketAction::Read) => {
                !has("before_comment_sequence") || can_supply("expected_collection_revision")
            }
            _ => true,
        }
    }

    pub fn name(self) -> &'static str {
        let name = self.qualified_name();
        name.strip_prefix("tickets.").unwrap_or(name)
    }

    pub const fn qualified_name(self) -> &'static str {
        use TicketAction as Ticket;
        match self {
            Self::ChatId => "chat_id",
            Self::GetPreambleData => "get_preamble_data",
            Self::SetPreambleData => "set_preamble_data",
            Self::DeletePreambleData => "delete_preamble_data",
            Self::ReplyParent => "reply_parent",
            Self::WatchChildTurns => "watch_child_turns",
            Self::GetChildTurn => "get_child_turn",
            Self::WatchTurns => "watch_turns",
            Self::GetTurn => "get_turn",
            Self::ArchiveChildChat => "archive_child_chat",
            Self::StartChat => "start_chat",
            Self::StartChildChat => "start_child_chat",
            Self::ResumeChat => "resume_chat",
            Self::ResumeChildChat => "resume_child_chat",
            Self::StopChat => "stop_chat",
            Self::StopChildChat => "stop_child_chat",
            Self::DeleteChildChat => "delete_child_chat",
            Self::SendMessage => "send_message",
            Self::GetSavedWorkflow => "get_saved_workflow",
            Self::CreateSavedWorkflow => "create_saved_workflow",
            Self::UpdateSavedWorkflow => "update_saved_workflow",
            Self::DeleteSavedWorkflow => "delete_saved_workflow",
            Self::ListSavedWorkflows => "list_saved_workflows",
            Self::StartChildWorkflow => "start_child_workflow",
            Self::ListChildWorkflows => "list_child_workflows",
            Self::GetChildWorkflow => "get_child_workflow",
            Self::AnswerChildWorkflow => "answer_child_workflow",
            Self::RetryChildWorkflow => "retry_child_workflow",
            Self::StopChildWorkflow => "stop_child_workflow",
            Self::ListChildChats => "list_child_chats",
            Self::ListChats => "list_chats",
            Self::SearchTranscripts => "search_transcripts",
            Self::ReadChat => "read_chat",
            Self::AddRow => "add_row",
            Self::AddChatRow => "add_chat_row",
            Self::ChatStatus => "chat_status",
            Self::ListAgents => "list_agents",
            Self::ListModels => "list_models",
            Self::GetSnippet => "get_snippet",
            Self::CheckScript => "check_script",
            Self::CreateTextSnippet => "create_text_snippet",
            Self::CreateScriptSnippet => "create_script_snippet",
            Self::UpdateSnippet => "update_snippet",
            Self::ListPreambles => "list_preambles",
            Self::RenameChat => "rename_chat",
            Self::ArchiveChat => "archive_chat",
            Self::UnarchiveChat => "unarchive_chat",
            Self::PinChat => "pin_chat",
            Self::UnpinChat => "unpin_chat",
            Self::SetChatTags => "set_chat_tags",
            Self::ListSchedules => "list_schedules",
            Self::GetSchedule => "get_schedule",
            Self::ScheduleHistory => "schedule_history",
            Self::CreateSchedule => "create_schedule",
            Self::UpdateSchedule => "update_schedule",
            Self::EnableSchedule => "enable_schedule",
            Self::DisableSchedule => "disable_schedule",
            Self::DeleteSchedule => "delete_schedule",
            Self::ExportChat => "export_chat",
            Self::ExportHandoff => "export_handoff",
            Self::AnswerPermission => "answer_permission",
            Self::AnswerQuestion => "answer_question",
            Self::ForkChat => "fork_chat",
            Self::Ticket(Ticket::Create) => "tickets.create",
            Self::Ticket(Ticket::Update) => "tickets.update",
            Self::Ticket(Ticket::Claim) => "tickets.claim",
            Self::Ticket(Ticket::Release) => "tickets.release",
            Self::Ticket(Ticket::Reopen) => "tickets.reopen",
            Self::Ticket(Ticket::Close) => "tickets.close",
            Self::Ticket(Ticket::Comment) => "tickets.comment",
            Self::Ticket(Ticket::CommentEdit) => "tickets.edit_comment",
            Self::Ticket(Ticket::CommentDelete) => "tickets.delete_comment",
            Self::Ticket(Ticket::Link) => "tickets.link",
            Self::Ticket(Ticket::Unlink) => "tickets.unlink",
            Self::Ticket(Ticket::List) => "tickets.list",
            Self::Ticket(Ticket::Read) => "tickets.read",
            Self::Ticket(Ticket::History) => "tickets.history",
        }
    }

    pub const fn permission(self) -> Option<ScriptPermissionKey> {
        use ScriptPermissionKey as Key;
        match self {
            Self::StartChat | Self::ResumeChat | Self::StopChat => Some(Key::RunChats),
            Self::WatchTurns | Self::GetTurn => Some(Key::ReadChats),
            Self::StartChildWorkflow
            | Self::RetryChildWorkflow
            | Self::StopChildWorkflow
            | Self::StartChildChat
            | Self::ResumeChildChat
            | Self::StopChildChat => Some(Key::RunChildChats),
            Self::GetPreambleData => None,
            Self::SetPreambleData | Self::DeletePreambleData => Some(Key::PreambleData),
            Self::ArchiveChildChat => Some(Key::ArchiveChildChat),
            Self::DeleteChildChat => Some(Key::DeleteChildChat),
            Self::ListChats
            | Self::SearchTranscripts
            | Self::ReadChat
            | Self::ChatStatus
            | Self::ExportChat
            | Self::ExportHandoff => Some(Key::ReadChats),
            Self::SendMessage => Some(Key::SendMessage),
            Self::AddChatRow
            | Self::RenameChat
            | Self::PinChat
            | Self::UnpinChat
            | Self::SetChatTags => Some(Key::ManageChats),
            Self::ArchiveChat | Self::UnarchiveChat => Some(Key::ArchiveChat),
            Self::AnswerPermission | Self::AnswerQuestion | Self::AnswerChildWorkflow => {
                Some(Key::AnswerRequests)
            }
            Self::ForkChat => Some(Key::ForkChat),
            Self::ReplyParent => Some(Key::ReplyParent),
            Self::CreateSchedule
            | Self::UpdateSchedule
            | Self::EnableSchedule
            | Self::DisableSchedule
            | Self::DeleteSchedule => Some(Key::Schedules),
            Self::Ticket(TicketAction::List | TicketAction::Read | TicketAction::History) => {
                Some(Key::ReadTickets)
            }
            Self::CreateSavedWorkflow | Self::UpdateSavedWorkflow | Self::DeleteSavedWorkflow => {
                Some(Key::Workflows)
            }
            Self::GetSnippet
            | Self::CreateTextSnippet
            | Self::CreateScriptSnippet
            | Self::UpdateSnippet => Some(Key::Snippets),
            Self::CheckScript => None,
            Self::Ticket(_) => Some(Key::WriteTickets),
            Self::ChatId
            | Self::GetSavedWorkflow
            | Self::ListSavedWorkflows
            | Self::ListChildWorkflows
            | Self::GetChildWorkflow
            | Self::ListChildChats
            | Self::WatchChildTurns
            | Self::GetChildTurn
            | Self::AddRow
            | Self::ListAgents
            | Self::ListModels
            | Self::ListPreambles
            | Self::ListSchedules
            | Self::GetSchedule
            | Self::ScheduleHistory => None,
        }
    }
}

impl ScriptCall {
    pub fn changes_state(&self) -> bool {
        self.function().changes_state(match self {
            Self::ExportChat(options) => options.to_file,
            Self::ExportHandoff(options) => options.to_file,
            _ => false,
        })
    }

    pub const fn function(&self) -> ScriptFunction {
        use ScriptFunction as Function;
        use TicketAction as Ticket;

        match self {
            Self::SetPreambleData { .. } => Function::SetPreambleData,
            Self::DeletePreambleData { .. } => Function::DeletePreambleData,
            Self::ChatId => Function::ChatId,
            Self::ReplyParent(_) => Function::ReplyParent,
            Self::WatchChildTurns(_) => Function::WatchChildTurns,
            Self::GetChildTurn(_) => Function::GetChildTurn,
            Self::WatchTurns(_) => Function::WatchTurns,
            Self::GetTurn(_) => Function::GetTurn,
            Self::ArchiveChildChat(_) => Function::ArchiveChildChat,
            Self::StartChat(_) => Function::StartChat,
            Self::StartChildChat(_) => Function::StartChildChat,
            Self::ResumeChat(_) => Function::ResumeChat,
            Self::ResumeChildChat(_) => Function::ResumeChildChat,
            Self::StopChat(_) => Function::StopChat,
            Self::StopChildChat(_) => Function::StopChildChat,
            Self::DeleteChildChat(_) => Function::DeleteChildChat,
            Self::SendMessage(_) => Function::SendMessage,
            Self::GetSavedWorkflow(_) => Function::GetSavedWorkflow,
            Self::CreateSavedWorkflow(_) => Function::CreateSavedWorkflow,
            Self::UpdateSavedWorkflow(_) => Function::UpdateSavedWorkflow,
            Self::DeleteSavedWorkflow(_) => Function::DeleteSavedWorkflow,
            Self::ListSavedWorkflows { .. } => Function::ListSavedWorkflows,
            Self::StartChildWorkflow(_) => Function::StartChildWorkflow,
            Self::ListChildWorkflows { .. } => Function::ListChildWorkflows,
            Self::GetChildWorkflow { .. } => Function::GetChildWorkflow,
            Self::AnswerChildWorkflow { .. } => Function::AnswerChildWorkflow,
            Self::RetryChildWorkflow { .. } => Function::RetryChildWorkflow,
            Self::StopChildWorkflow { .. } => Function::StopChildWorkflow,
            Self::ListChildChats { .. } => Function::ListChildChats,
            Self::ListChats(_) => Function::ListChats,
            Self::SearchTranscripts(_) => Function::SearchTranscripts,
            Self::ReadChat(_) => Function::ReadChat,
            Self::AddRow(_) => Function::AddRow,
            Self::AddChatRow(_) => Function::AddChatRow,
            Self::ChatStatus(_) => Function::ChatStatus,
            Self::ListAgents(_) => Function::ListAgents,
            Self::ListModels(_) => Function::ListModels,
            Self::GetSnippet { .. } => Function::GetSnippet,
            Self::CheckScript { .. } => Function::CheckScript,
            Self::CreateTextSnippet { .. } => Function::CreateTextSnippet,
            Self::CreateScriptSnippet { .. } => Function::CreateScriptSnippet,
            Self::UpdateSnippet { .. } => Function::UpdateSnippet,
            Self::ListPreambles(_) => Function::ListPreambles,
            Self::RenameChat(_) => Function::RenameChat,
            Self::ArchiveChat(_) => Function::ArchiveChat,
            Self::UnarchiveChat(_) => Function::UnarchiveChat,
            Self::PinChat(_) => Function::PinChat,
            Self::UnpinChat(_) => Function::UnpinChat,
            Self::SetChatTags(_) => Function::SetChatTags,
            Self::ListSchedules(_) => Function::ListSchedules,
            Self::GetSchedule(_) => Function::GetSchedule,
            Self::ScheduleHistory(_) => Function::ScheduleHistory,
            Self::CreateSchedule(_) => Function::CreateSchedule,
            Self::UpdateSchedule(_) => Function::UpdateSchedule,
            Self::EnableSchedule(_) => Function::EnableSchedule,
            Self::DisableSchedule(_) => Function::DisableSchedule,
            Self::DeleteSchedule(_) => Function::DeleteSchedule,
            Self::ExportChat(_) => Function::ExportChat,
            Self::ExportHandoff(_) => Function::ExportHandoff,
            Self::AnswerPermission(_) => Function::AnswerPermission,
            Self::AnswerQuestion(_) => Function::AnswerQuestion,
            Self::ForkChat(_) => Function::ForkChat,
            Self::TicketRead { payload, .. } => Function::Ticket(match payload {
                TicketReadPayload::List { .. } => Ticket::List,
                TicketReadPayload::Read { .. } => Ticket::Read,
                TicketReadPayload::History { .. } => Ticket::History,
            }),
            Self::TicketWrite { payload, .. } => Function::Ticket(match payload {
                TicketMutationPayload::Create { .. } => Ticket::Create,
                TicketMutationPayload::Update(_) => Ticket::Update,
                TicketMutationPayload::Claim(_) => Ticket::Claim,
                TicketMutationPayload::Release(_) => Ticket::Release,
                TicketMutationPayload::Reopen(_) => Ticket::Reopen,
                TicketMutationPayload::Close { .. } => Ticket::Close,
                TicketMutationPayload::Comment { .. } => Ticket::Comment,
                TicketMutationPayload::CommentEdit { .. } => Ticket::CommentEdit,
                TicketMutationPayload::CommentDelete { .. } => Ticket::CommentDelete,
                TicketMutationPayload::Link(_) => Ticket::Link,
                TicketMutationPayload::Unlink(_) => Ticket::Unlink,
            }),
        }
    }
}
