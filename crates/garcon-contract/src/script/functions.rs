use crate::{
    script_permissions::ScriptPermissionKey,
    ticket_commands::{TICKET_ACTIONS, TicketAction, TicketMutationPayload, TicketReadPayload},
};

use super::ScriptCall;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptFunction {
    ChatId,
    StartAgent,
    ResumeAgent,
    StopAgent,
    SendMessage,
    Schedule,
    Children,
    ListChats,
    SearchTranscripts,
    ReadChat,
    Ticket(TicketAction),
}

impl ScriptFunction {
    pub const TOP_LEVEL: [Self; 10] = [
        Self::ChatId,
        Self::SendMessage,
        Self::Children,
        Self::StartAgent,
        Self::ResumeAgent,
        Self::StopAgent,
        Self::Schedule,
        Self::ListChats,
        Self::SearchTranscripts,
        Self::ReadChat,
    ];

    pub fn all() -> impl Iterator<Item = Self> {
        Self::TOP_LEVEL.into_iter().chain(
            TICKET_ACTIONS
                .iter()
                .filter_map(|verb| TicketAction::from_wire(verb).map(Self::Ticket)),
        )
    }

    pub fn lua_name(self) -> &'static str {
        let name = self.qualified_lua_name();
        name.strip_prefix("tickets.").unwrap_or(name)
    }

    pub const fn qualified_lua_name(self) -> &'static str {
        use TicketAction as Ticket;
        match self {
            Self::ChatId => "chat_id",
            Self::StartAgent => "start_agent",
            Self::ResumeAgent => "resume_agent",
            Self::StopAgent => "stop_agent",
            Self::SendMessage => "send_message",
            Self::Schedule => "schedule",
            Self::Children => "children",
            Self::ListChats => "list_chats",
            Self::SearchTranscripts => "search_transcripts",
            Self::ReadChat => "read_chat",
            Self::Ticket(Ticket::Create) => "tickets.create",
            Self::Ticket(Ticket::Update) => "tickets.update",
            Self::Ticket(Ticket::Claim) => "tickets.claim",
            Self::Ticket(Ticket::Release) => "tickets.release",
            Self::Ticket(Ticket::Reopen) => "tickets.reopen",
            Self::Ticket(Ticket::Close) => "tickets.close",
            Self::Ticket(Ticket::Comment) => "tickets.comment",
            Self::Ticket(Ticket::CommentEdit) => "tickets.comment_edit",
            Self::Ticket(Ticket::CommentDelete) => "tickets.comment_delete",
            Self::Ticket(Ticket::Link) => "tickets.link",
            Self::Ticket(Ticket::Unlink) => "tickets.unlink",
            Self::Ticket(Ticket::List) => "tickets.list",
            Self::Ticket(Ticket::Read) => "tickets.read",
            Self::Ticket(Ticket::History) => "tickets.history",
        }
    }

    pub const fn permission(self) -> ScriptPermissionKey {
        use ScriptPermissionKey as Key;
        match self {
            Self::ChatId => Key::ChatId,
            Self::StartAgent => Key::StartAgent,
            Self::ResumeAgent => Key::ResumeAgent,
            Self::StopAgent => Key::StopAgent,
            Self::SendMessage => Key::SendMessage,
            Self::Schedule => Key::Schedule,
            Self::Children => Key::Children,
            Self::ListChats => Key::ListChats,
            Self::SearchTranscripts => Key::SearchTranscripts,
            Self::ReadChat => Key::ReadChat,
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
            Self::StartAgent(_) => Function::StartAgent,
            Self::ResumeAgent(_) => Function::ResumeAgent,
            Self::StopAgent(_) => Function::StopAgent,
            Self::SendMessage(_) => Function::SendMessage,
            Self::Schedule(_) => Function::Schedule,
            Self::Children { .. } => Function::Children,
            Self::ListChats(_) => Function::ListChats,
            Self::SearchTranscripts(_) => Function::SearchTranscripts,
            Self::ReadChat(_) => Function::ReadChat,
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
