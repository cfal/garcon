use std::cell::Cell;

use garcon_base::log::{Logger, create_logger};
use garcon_contract::garcon_commands::GarconEdgeCommand;
use garcon_ledger::garcon_command_publication::GarconCommandDispatch;

#[derive(Clone, Copy)]
enum Family {
    Identity,
    Message,
    Start,
    Resume,
    Stop,
    Schedule,
    Ticket,
}

impl Family {
    const COUNT: usize = 7;

    fn of(input: &GarconCommandDispatch<'_>) -> Option<Self> {
        use GarconEdgeCommand as Command;
        match input {
            GarconCommandDispatch::ChatIdRequest { .. } => Some(Self::Identity),
            GarconCommandDispatch::InterAgentMessage { .. } => Some(Self::Message),
            GarconCommandDispatch::Request { command, .. } => Some(match command {
                Command::GetChatId => Self::Identity,
                Command::SendMessage { .. } => Self::Message,
                Command::StartAgent(_) => Self::Start,
                Command::ResumeAgent(_) => Self::Resume,
                Command::StopAgent(_) => Self::Stop,
                Command::Schedule(_) => Self::Schedule,
                Command::Ticket(_) => Self::Ticket,
            }),
            GarconCommandDispatch::Rejected { .. } => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "chat-id",
            Self::Message => "send-message",
            Self::Start => "start-agent",
            Self::Resume => "resume-agent",
            Self::Stop => "stop-agent",
            Self::Schedule => "schedule",
            Self::Ticket => "ticket",
        }
    }
}

#[derive(Default)]
pub(crate) struct LegacyCommandUsage(Cell<[u64; Family::COUNT]>);

impl LegacyCommandUsage {
    pub(crate) fn observe(&self, input: &GarconCommandDispatch<'_>) {
        let Some(family) = Family::of(input) else {
            return;
        };
        if let Some(count) = self.record(family) {
            create_logger("legacy-agent-commands")
                .info(&format!("usage family={} count={count}", family.as_str()));
        }
    }

    fn record(&self, family: Family) -> Option<u64> {
        let mut counters = self.0.get();
        let count = counters[family as usize].saturating_add(1);
        counters[family as usize] = count;
        self.0.set(counters);
        count.is_power_of_two().then_some(count)
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::chat_id::ChatId;
    use garcon_ledger::{
        contracts::transcript_view_id, garcon_command_publication::AgentCommandSource,
    };

    use super::*;

    #[test]
    fn aggregates_only_fixed_families_and_skips_rejections() {
        let usage = LegacyCommandUsage::default();
        let view = transcript_view_id("00000000-0000-4000-8000-000000000001").unwrap();
        let chat = "1700000000000001";
        let recipient = ChatId::parse_str("1700000000000002").unwrap();
        let request = GarconEdgeCommand::GetChatId;
        for input in [
            GarconCommandDispatch::ChatIdRequest {
                chat_id: chat,
                view_id: &view,
                run_id: None,
                at: "",
                request_ordinal: 1,
            },
            GarconCommandDispatch::InterAgentMessage {
                source_chat_id: chat,
                source_view_id: &view,
                run_id: None,
                request_ordinal: 2,
                request_at: "",
                recipients: &[recipient],
                hide_sender: false,
                body: "Synthetic body",
            },
            GarconCommandDispatch::Request {
                source: AgentCommandSource {
                    chat_id: chat,
                    view_id: &view,
                    run_id: None,
                    at: "",
                    request_ordinal: 3,
                },
                command: &request,
            },
            GarconCommandDispatch::Rejected {
                chat_id: chat,
                view_id: &view,
                notice_ordinal: 4,
                issues: &[],
            },
        ] {
            usage.observe(&input);
        }
        assert_eq!(usage.0.get(), [2, 1, 0, 0, 0, 0, 0]);
        assert_eq!(usage.record(Family::Identity), None);
        assert_eq!(usage.record(Family::Identity), Some(4));
        usage.0.set([u64::MAX; Family::COUNT]);
        assert_eq!(usage.record(Family::Identity), None);
        assert_eq!(usage.0.get(), [u64::MAX; Family::COUNT]);
    }
}
