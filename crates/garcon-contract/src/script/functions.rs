use crate::{
    script_permissions::ScriptPermissionKey,
    ticket_commands::{TICKET_ACTIONS, TicketAction, TicketMutationPayload, TicketReadPayload},
};

use super::ScriptCall;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptFunction {
    ChatId,
    ReplyParent,
    WatchTurns,
    GetTurn,
    RetireChild,
    StartChat,
    ResumeChat,
    StopChat,
    DeleteChat,
    SendMessage,
    ListChildren,
    ListChats,
    SearchTranscripts,
    ReadChat,
    AddRow,
    ChatStatus,
    ListAgents,
    ListModels,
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
    Ticket(TicketAction),
}

impl ScriptFunction {
    pub const TOP_LEVEL: [Self; 35] = [
        Self::ChatId,
        Self::SendMessage,
        Self::ListChildren,
        Self::ReplyParent,
        Self::WatchTurns,
        Self::GetTurn,
        Self::RetireChild,
        Self::StartChat,
        Self::ResumeChat,
        Self::StopChat,
        Self::DeleteChat,
        Self::ListChats,
        Self::SearchTranscripts,
        Self::ReadChat,
        Self::AddRow,
        Self::ChatStatus,
        Self::ListAgents,
        Self::ListModels,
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
    ];

    pub fn all() -> impl Iterator<Item = Self> {
        Self::TOP_LEVEL.into_iter().chain(
            TICKET_ACTIONS
                .iter()
                .filter_map(|verb| TicketAction::from_wire(verb).map(Self::Ticket)),
        )
    }

    pub fn from_qualified_name(name: &str) -> Option<Self> {
        Self::all().find(|function| function.qualified_name() == name)
    }

    pub const fn argument_count(self) -> std::ops::RangeInclusive<usize> {
        use ScriptFunction::*;
        match self {
            ChatId => 0..=0,
            ListChildren
            | ListChats
            | ChatStatus
            | ListAgents
            | ArchiveChat
            | UnarchiveChat
            | PinChat
            | UnpinChat
            | ListSchedules
            | ScheduleHistory
            | ExportChat
            | ExportHandoff
            | Ticket(TicketAction::List) => 0..=1,
            ReplyParent | RetireChild | StartChat | StopChat | DeleteChat | AddRow | ListModels
            | RenameChat | SetChatTags | GetSchedule | CreateSchedule | UpdateSchedule
            | EnableSchedule | DisableSchedule | DeleteSchedule | ForkChat | Ticket(_) => 1..=1,
            WatchTurns | SearchTranscripts | ReadChat => 1..=2,
            GetTurn | ResumeChat | SendMessage => 2..=3,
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
            Self::ReplyParent => "reply_parent",
            Self::WatchTurns => "watch_turns",
            Self::GetTurn => "get_turn",
            Self::RetireChild => "retire_child",
            Self::StartChat => "start_chat",
            Self::ResumeChat => "resume_chat",
            Self::StopChat => "stop_chat",
            Self::DeleteChat => "delete_chat",
            Self::SendMessage => "send_message",
            Self::ListChildren => "list_children",
            Self::ListChats => "list_chats",
            Self::SearchTranscripts => "search_transcripts",
            Self::ReadChat => "read_chat",
            Self::AddRow => "add_row",
            Self::ChatStatus => "chat_status",
            Self::ListAgents => "list_agents",
            Self::ListModels => "list_models",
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

    pub const fn additional_permission(self) -> Option<ScriptPermissionKey> {
        match self {
            Self::ForkChat => Some(ScriptPermissionKey::CopyHistory),
            Self::CreateSchedule | Self::UpdateSchedule | Self::EnableSchedule => {
                Some(ScriptPermissionKey::Schedule)
            }
            _ => None,
        }
    }

    pub const fn permission(self) -> ScriptPermissionKey {
        use ScriptPermissionKey as Key;
        match self {
            Self::ChatId => Key::ChatId,
            Self::ReplyParent => Key::ReplyParent,
            Self::WatchTurns | Self::GetTurn => Key::WatchTurns,
            Self::RetireChild => Key::RetireChild,
            Self::StartChat => Key::StartChat,
            Self::ResumeChat => Key::ResumeChat,
            Self::StopChat => Key::StopChat,
            Self::DeleteChat => Key::DeleteChat,
            Self::SendMessage => Key::SendMessage,
            Self::ListChildren => Key::ListChildren,
            Self::ListChats => Key::ListChats,
            Self::SearchTranscripts => Key::SearchTranscripts,
            Self::ReadChat => Key::ReadChat,
            Self::AddRow => Key::AddRow,
            Self::ChatStatus => Key::ChatStatus,
            Self::ListAgents | Self::ListModels => Key::DiscoverAgents,
            Self::RenameChat
            | Self::ArchiveChat
            | Self::UnarchiveChat
            | Self::PinChat
            | Self::UnpinChat
            | Self::SetChatTags => Key::ManageChats,
            Self::ListSchedules | Self::GetSchedule | Self::ScheduleHistory => Key::ReadSchedules,
            Self::CreateSchedule
            | Self::UpdateSchedule
            | Self::EnableSchedule
            | Self::DisableSchedule
            | Self::DeleteSchedule => Key::ManageSchedules,
            Self::ExportChat | Self::ExportHandoff => Key::ExportChat,
            Self::ForkChat => Key::ForkChat,
            Self::Ticket(TicketAction::List | TicketAction::Read | TicketAction::History) => {
                Key::ReadTickets
            }
            Self::Ticket(_) => Key::WriteTickets,
        }
    }
}

impl ScriptCall {
    pub const fn function(&self) -> ScriptFunction {
        use ScriptFunction as Function;
        use TicketAction as Ticket;

        match self {
            Self::ChatId => Function::ChatId,
            Self::ReplyParent(_) => Function::ReplyParent,
            Self::WatchTurns(_) => Function::WatchTurns,
            Self::GetTurn(_) => Function::GetTurn,
            Self::RetireChild(_) => Function::RetireChild,
            Self::StartChat(_) => Function::StartChat,
            Self::ResumeChat(_) => Function::ResumeChat,
            Self::StopChat(_) => Function::StopChat,
            Self::DeleteChat(_) => Function::DeleteChat,
            Self::SendMessage(_) => Function::SendMessage,
            Self::ListChildren { .. } => Function::ListChildren,
            Self::ListChats(_) => Function::ListChats,
            Self::SearchTranscripts(_) => Function::SearchTranscripts,
            Self::ReadChat(_) => Function::ReadChat,
            Self::AddRow(_) => Function::AddRow,
            Self::ChatStatus(_) => Function::ChatStatus,
            Self::ListAgents(_) => Function::ListAgents,
            Self::ListModels(_) => Function::ListModels,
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
