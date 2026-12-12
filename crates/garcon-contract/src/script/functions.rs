use crate::{
    script_permissions::ScriptPermissionKey,
    ticket_commands::{TICKET_ACTIONS, TicketAction},
};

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

    pub const fn lua_name(self) -> &'static str {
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
            Self::Ticket(Ticket::Create) => "create",
            Self::Ticket(Ticket::Update) => "update",
            Self::Ticket(Ticket::Claim) => "claim",
            Self::Ticket(Ticket::Release) => "release",
            Self::Ticket(Ticket::Reopen) => "reopen",
            Self::Ticket(Ticket::Close) => "close",
            Self::Ticket(Ticket::Comment) => "comment",
            Self::Ticket(Ticket::CommentEdit) => "comment_edit",
            Self::Ticket(Ticket::CommentDelete) => "comment_delete",
            Self::Ticket(Ticket::Link) => "link",
            Self::Ticket(Ticket::Unlink) => "unlink",
            Self::Ticket(Ticket::List) => "list",
            Self::Ticket(Ticket::Read) => "read",
            Self::Ticket(Ticket::History) => "history",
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
