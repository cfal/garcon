use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    garcon_commands::GarconEdgeCommand,
    script::ScriptCall,
    script_result::{ScriptEffectStatus, ScriptResultError},
};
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

#[derive(Debug, Clone, Copy)]
pub enum ScriptUsageKind {
    Python,
    Legacy,
}

impl ScriptUsageKind {
    pub fn from_legacy(legacy: bool) -> Self {
        if legacy { Self::Legacy } else { Self::Python }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ScriptFollowUpSuppression {
    Stale,
    Unavailable,
}

#[derive(Clone, Copy, Debug)]
enum ScriptOperationFamily {
    ChatId,
    Start,
    Resume,
    ReplyParent,
    WatchTurns,
    ArchiveChildChat,
    PreambleData,
    Stop,
    Delete,
    Send,
    ListChildren,
    List,
    Search,
    Read,
    AddRow,
    ChatStatus,
    DiscoverAgents,
    ManageChats,
    ReadSchedules,
    ManageWorkflows,
    Snippets,
    ManageSchedules,
    ExportChat,
    ForkChat,
    AnswerRequests,
    ReadTickets,
    WriteTickets,
}

impl From<&ScriptCall> for ScriptOperationFamily {
    fn from(call: &ScriptCall) -> Self {
        match call {
            ScriptCall::ChatId => Self::ChatId,
            ScriptCall::StartChat(_) | ScriptCall::StartChildChat(_) => Self::Start,
            ScriptCall::ResumeChat(_) | ScriptCall::ResumeChildChat(_) => Self::Resume,
            ScriptCall::DeleteChildChat(_) => Self::Delete,
            ScriptCall::ReplyParent(_) => Self::ReplyParent,
            ScriptCall::WatchTurns(_)
            | ScriptCall::GetTurn(_)
            | ScriptCall::WatchChildTurns(_)
            | ScriptCall::GetChildTurn(_) => Self::WatchTurns,
            ScriptCall::SetPreambleData { .. } | ScriptCall::DeletePreambleData { .. } => {
                Self::PreambleData
            }
            ScriptCall::ArchiveChildChat(_) => Self::ArchiveChildChat,
            ScriptCall::StopChat(_) | ScriptCall::StopChildChat(_) => Self::Stop,
            ScriptCall::SendMessage(_) => Self::Send,
            ScriptCall::StartChildWorkflow(_) | ScriptCall::RetryChildWorkflow { .. } => {
                Self::Start
            }
            ScriptCall::StopChildWorkflow { .. } => Self::Stop,
            ScriptCall::GetChildWorkflow { .. }
            | ScriptCall::ListChildWorkflows { .. }
            | ScriptCall::GetSavedWorkflow(_)
            | ScriptCall::ListSavedWorkflows { .. }
            | ScriptCall::ListChildChats { .. } => Self::ListChildren,
            ScriptCall::ListChats(_) => Self::List,
            ScriptCall::SearchTranscripts(_) => Self::Search,
            ScriptCall::ReadChat(_) => Self::Read,
            ScriptCall::AddRow(_) | ScriptCall::AddChatRow(_) => Self::AddRow,
            ScriptCall::ChatStatus(_) => Self::ChatStatus,
            ScriptCall::ListAgents(_)
            | ScriptCall::ListModels(_)
            | ScriptCall::ListPreambles(_) => Self::DiscoverAgents,
            ScriptCall::RenameChat(_)
            | ScriptCall::ArchiveChat(_)
            | ScriptCall::UnarchiveChat(_)
            | ScriptCall::PinChat(_)
            | ScriptCall::UnpinChat(_)
            | ScriptCall::SetChatTags(_) => Self::ManageChats,
            ScriptCall::ListSchedules(_)
            | ScriptCall::GetSchedule(_)
            | ScriptCall::ScheduleHistory(_) => Self::ReadSchedules,
            ScriptCall::GetSnippet { .. }
            | ScriptCall::CheckScript { .. }
            | ScriptCall::CreateTextSnippet { .. }
            | ScriptCall::CreateScriptSnippet { .. }
            | ScriptCall::UpdateSnippet { .. } => Self::Snippets,
            ScriptCall::CreateSavedWorkflow(_)
            | ScriptCall::UpdateSavedWorkflow(_)
            | ScriptCall::DeleteSavedWorkflow(_) => Self::ManageWorkflows,
            ScriptCall::CreateSchedule(_)
            | ScriptCall::UpdateSchedule(_)
            | ScriptCall::EnableSchedule(_)
            | ScriptCall::DisableSchedule(_)
            | ScriptCall::DeleteSchedule(_) => Self::ManageSchedules,
            ScriptCall::ExportChat(_) | ScriptCall::ExportHandoff(_) => Self::ExportChat,
            ScriptCall::ForkChat(_) => Self::ForkChat,
            ScriptCall::AnswerPermission(_)
            | ScriptCall::AnswerQuestion(_)
            | ScriptCall::AnswerChildWorkflow { .. } => Self::AnswerRequests,
            ScriptCall::TicketRead { .. } => Self::ReadTickets,
            ScriptCall::TicketWrite { .. } => Self::WriteTickets,
        }
    }
}

impl ScriptOperationFamily {
    const COUNT: usize = Self::WriteTickets as usize + 1;
}

#[derive(Debug, Clone, Copy, Default)]
struct EvaluationTotals {
    steps: u64,
    request_bytes: u64,
    reply_bytes: u64,
    elapsed_micros: u64,
    failed_steps: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct QueueTotals {
    started: u64,
    cancelled: u64,
    refused: u64,
    wait_micros: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct OperationTotals {
    count: u64,
    accepted: u64,
    rejected: u64,
    preamble_rejected: u64,
    partial: u64,
    unknown: u64,
    denied: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ScriptQueueOutcome {
    Started,
    Cancelled,
    Refused,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ScriptChatDataFailure {
    Load,
    CommitRefused,
    CommitConflict,
    CommitUnknown,
}

pub struct ScriptUsage {
    logger: Rc<dyn Logger>,
    evaluation: Cell<EvaluationTotals>,
    queue: [Cell<QueueTotals>; 2],
    operations: [[Cell<OperationTotals>; ScriptOperationFamily::COUNT]; 2],
    chat_data_failures: [Cell<u64>; 4],
    suppressions: [[Cell<u64>; 3]; 2],
}

impl Default for ScriptUsage {
    fn default() -> Self {
        Self::with_logger(Rc::new(create_logger("agent-command-usage")))
    }
}

impl ScriptUsage {
    pub(crate) fn with_logger(logger: Rc<dyn Logger>) -> Self {
        Self {
            logger,
            evaluation: Default::default(),
            queue: Default::default(),
            operations: Default::default(),
            chat_data_failures: Default::default(),
            suppressions: Default::default(),
        }
    }

    pub(crate) fn step(
        &self,
        request_bytes: usize,
        reply_bytes: Option<usize>,
        elapsed: Duration,
        failed: bool,
    ) {
        let mut total = self.evaluation.get();
        total.steps = total.steps.saturating_add(1);
        total.request_bytes = total.request_bytes.saturating_add(request_bytes as u64);
        total.reply_bytes = total
            .reply_bytes
            .saturating_add(reply_bytes.unwrap_or(0) as u64);
        total.elapsed_micros = total.elapsed_micros.saturating_add(micros(elapsed));
        if failed {
            total.failed_steps = total.failed_steps.saturating_add(1);
        }
        self.evaluation.set(total);
        if total.steps.is_power_of_two() {
            self.log(format_args!("evaluation {total:?}"));
        }
    }

    pub(crate) fn queue(
        &self,
        kind: ScriptUsageKind,
        outcome: ScriptQueueOutcome,
        waited: Duration,
    ) {
        let cell = &self.queue[kind as usize];
        let mut total = cell.get();
        let bucket = match outcome {
            ScriptQueueOutcome::Started => &mut total.started,
            ScriptQueueOutcome::Cancelled => &mut total.cancelled,
            ScriptQueueOutcome::Refused => &mut total.refused,
        };
        *bucket = bucket.saturating_add(1);
        let report = bucket.is_power_of_two();
        total.wait_micros = total.wait_micros.saturating_add(micros(waited));
        cell.set(total);
        if report {
            self.log(format_args!("queue mode={kind:?} {total:?}"));
        }
    }

    pub fn operation(
        &self,
        kind: ScriptUsageKind,
        call: &ScriptCall,
        status: Option<ScriptEffectStatus>,
        denied: bool,
    ) {
        let family = ScriptOperationFamily::from(call);
        let cell = &self.operations[kind as usize][family as usize];
        let mut total = cell.get();
        total.count = total.count.saturating_add(1);
        total.denied = total.denied.saturating_add(u64::from(denied));
        let bucket = match status.unwrap_or(ScriptEffectStatus::Rejected) {
            ScriptEffectStatus::Accepted => &mut total.accepted,
            ScriptEffectStatus::Rejected => &mut total.rejected,
            ScriptEffectStatus::PreambleRejected => &mut total.preamble_rejected,
            ScriptEffectStatus::Partial => &mut total.partial,
            ScriptEffectStatus::Unknown => &mut total.unknown,
        };
        *bucket = bucket.saturating_add(1);
        let report = bucket.is_power_of_two() || denied && total.denied.is_power_of_two();
        cell.set(total);
        if report {
            self.log(format_args!(
                "operation mode={kind:?} family={family:?} {total:?}"
            ));
        }
    }

    pub fn is_denial(error: &ScriptResultError) -> bool {
        matches!(error.code.as_str(), "PERMISSION_DENIED" | "USER_DENIED")
    }

    pub(crate) fn chat_data_failure(&self, failure: ScriptChatDataFailure) {
        let count = increment(&self.chat_data_failures[failure as usize]);
        if count.is_power_of_two() {
            self.log(format_args!(
                "chat_data_failure kind={failure:?} count={count}"
            ));
        }
    }

    pub fn suppressed(&self, kind: ScriptUsageKind, reason: ScriptFollowUpSuppression) {
        let count = increment(&self.suppressions[kind as usize][reason as usize]);
        if count.is_power_of_two() {
            self.log(format_args!(
                "follow_up_suppressed mode={kind:?} reason={reason:?} count={count}"
            ));
        }
    }

    fn log(&self, record: std::fmt::Arguments<'_>) {
        self.logger.info(&record.to_string());
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn increment(counter: &Cell<u64>) -> u64 {
    let next = counter.get().saturating_add(1);
    counter.set(next);
    next
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use garcon_base::log::{LogLevel, LogMethod, ScopedLogger, Sink};
    use garcon_contract::chat_id::ChatId;
    use garcon_contract::{script::ScriptSendMessage, script_result::ScriptErrorPhase};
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

    #[derive(Default)]
    struct Lines(Rc<RefCell<Vec<String>>>);

    impl Sink for Lines {
        fn write(&self, _: LogMethod, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    #[test]
    fn aggregates_step_and_queue_sizes_without_logging_payloads() {
        let lines = Lines::default();
        let output = lines.0.clone();
        let usage = ScriptUsage::with_logger(Rc::new(ScopedLogger::with_sink(
            "fixture",
            LogLevel::Info,
            lines,
        )));
        for _ in 0..5 {
            usage.step(15, Some(12), Duration::from_micros(3), false);
            usage.queue(
                ScriptUsageKind::Python,
                ScriptQueueOutcome::Started,
                Duration::from_micros(2),
            );
        }
        usage.step(7, None, Duration::from_micros(13), true);
        usage.queue(
            ScriptUsageKind::Legacy,
            ScriptQueueOutcome::Cancelled,
            Duration::from_micros(6),
        );
        let evaluation = usage.evaluation.get();
        assert_eq!(
            (
                evaluation.steps,
                evaluation.request_bytes,
                evaluation.reply_bytes
            ),
            (6, 82, 60)
        );
        assert_eq!(
            (evaluation.elapsed_micros, evaluation.failed_steps),
            (28, 1)
        );
        assert_eq!(
            usage.queue[ScriptUsageKind::Python as usize]
                .get()
                .wait_micros,
            10
        );
        assert_eq!(
            usage.queue[ScriptUsageKind::Legacy as usize]
                .get()
                .cancelled,
            1
        );
        let lines = output.borrow();
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("evaluation"))
                .count(),
            3
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("queue mode=Python"))
                .count(),
            3
        );
        assert!(lines.iter().any(|line| line.contains("queue mode=Legacy")));
    }

    #[test]
    fn records_certainty_and_denials_without_user_controlled_labels() {
        let lines = Lines::default();
        let output = lines.0.clone();
        let usage = ScriptUsage::with_logger(Rc::new(ScopedLogger::with_sink(
            "fixture",
            LogLevel::Info,
            lines,
        )));
        let call = ScriptCall::SendMessage(ScriptSendMessage {
            recipients: vec![ChatId::parse_str("1700000000000002").unwrap()],
            hide_sender: false,
            body: "private-body-fixture".into(),
        });
        let error = ScriptResultError {
            phase: ScriptErrorPhase::Host,
            code: "USER_DENIED".into(),
            message: "private-diagnostic-fixture".into(),
            line: None,
            call_index: Some(0),
            function: Some("private-metric-label-fixture".into()),
        };
        usage.operation(
            ScriptUsageKind::Legacy,
            &call,
            None,
            ScriptUsage::is_denial(&error),
        );
        usage.operation(
            ScriptUsageKind::Legacy,
            &call,
            Some(ScriptEffectStatus::Partial),
            false,
        );
        usage.operation(
            ScriptUsageKind::Python,
            &call,
            Some(ScriptEffectStatus::Unknown),
            false,
        );
        usage.chat_data_failure(ScriptChatDataFailure::Load);
        usage.chat_data_failure(ScriptChatDataFailure::CommitUnknown);
        usage.suppressed(ScriptUsageKind::Legacy, ScriptFollowUpSuppression::Stale);
        let lines = output.borrow().join("\n");
        for forbidden in ["1700000000000002", "private-", "USER_DENIED"] {
            assert!(!lines.contains(forbidden));
        }
        assert!(lines.contains("operation mode=Legacy family=Send"));
        assert!(
            lines.contains("rejected: 1, preamble_rejected: 0, partial: 1, unknown: 0, denied: 1")
        );
        assert!(lines.contains("operation mode=Python family=Send"));
        assert!(lines.contains("unknown: 1"));
        assert!(lines.contains("chat_data_failure kind=Load"));
        assert!(lines.contains("chat_data_failure kind=CommitUnknown"));
        assert!(lines.contains("follow_up_suppressed mode=Legacy reason=Stale"));
    }
}
