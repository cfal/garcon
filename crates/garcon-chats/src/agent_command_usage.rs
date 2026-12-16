use std::{cell::Cell, rc::Rc, time::Duration};

use crate::script_invocations::ScriptInvocationKind;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    script::ScriptCall,
    script_result::{ScriptEffectStatus, ScriptResultError},
};

#[derive(Debug, Clone, Copy)]
pub enum ScriptFollowUpSuppression {
    Limit,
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
    RetireChild,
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
    ManageSchedules,
    ExportChat,
    ForkChat,
    ReadTickets,
    WriteTickets,
}

impl From<&ScriptCall> for ScriptOperationFamily {
    fn from(call: &ScriptCall) -> Self {
        match call {
            ScriptCall::ChatId => Self::ChatId,
            ScriptCall::StartChat(_) => Self::Start,
            ScriptCall::ResumeChat(_) => Self::Resume,
            ScriptCall::DeleteChat(_) => Self::Delete,
            ScriptCall::ReplyParent(_) => Self::ReplyParent,
            ScriptCall::WatchTurns(_) | ScriptCall::GetTurn(_) => Self::WatchTurns,
            ScriptCall::RetireChild(_) => Self::RetireChild,
            ScriptCall::StopChat(_) => Self::Stop,
            ScriptCall::SendMessage(_) => Self::Send,
            ScriptCall::ListChildren { .. } => Self::ListChildren,
            ScriptCall::ListChats(_) => Self::List,
            ScriptCall::SearchTranscripts(_) => Self::Search,
            ScriptCall::ReadChat(_) => Self::Read,
            ScriptCall::AddRow(_) => Self::AddRow,
            ScriptCall::ChatStatus(_) => Self::ChatStatus,
            ScriptCall::ListAgents(_) | ScriptCall::ListModels(_) => Self::DiscoverAgents,
            ScriptCall::RenameChat(_)
            | ScriptCall::ArchiveChat(_)
            | ScriptCall::UnarchiveChat(_)
            | ScriptCall::PinChat(_)
            | ScriptCall::UnpinChat(_)
            | ScriptCall::SetChatTags(_) => Self::ManageChats,
            ScriptCall::ListSchedules(_)
            | ScriptCall::GetSchedule(_)
            | ScriptCall::ScheduleHistory(_) => Self::ReadSchedules,
            ScriptCall::CreateSchedule(_)
            | ScriptCall::UpdateSchedule(_)
            | ScriptCall::EnableSchedule(_)
            | ScriptCall::DisableSchedule(_)
            | ScriptCall::DeleteSchedule(_) => Self::ManageSchedules,
            ScriptCall::ExportChat(_) | ScriptCall::ExportHandoff(_) => Self::ExportChat,
            ScriptCall::ForkChat(_) => Self::ForkChat,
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
pub(crate) enum ScriptStateFailure {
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
    state_failures: [Cell<u64>; 4],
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
            state_failures: Default::default(),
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
        kind: ScriptInvocationKind,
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
        kind: ScriptInvocationKind,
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
        matches!(
            error.code.as_str(),
            "PERMISSION_DENIED" | "USER_DENIED" | "APPROVAL_EXPIRED"
        )
    }

    pub(crate) fn state_failure(&self, failure: ScriptStateFailure) {
        let count = increment(&self.state_failures[failure as usize]);
        if count.is_power_of_two() {
            self.log(format_args!("state_failure kind={failure:?} count={count}"));
        }
    }

    pub fn suppressed(&self, kind: ScriptInvocationKind, reason: ScriptFollowUpSuppression) {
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

    use super::*;
    use garcon_base::log::{LogLevel, LogMethod, ScopedLogger, Sink};
    use garcon_contract::chat_id::ChatId;
    use garcon_contract::{script::ScriptSendMessage, script_result::ScriptErrorPhase};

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
                ScriptInvocationKind::Python,
                ScriptQueueOutcome::Started,
                Duration::from_micros(2),
            );
        }
        usage.step(7, None, Duration::from_micros(13), true);
        usage.queue(
            ScriptInvocationKind::ChatId,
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
            usage.queue[ScriptInvocationKind::Python as usize]
                .get()
                .wait_micros,
            10
        );
        assert_eq!(
            usage.queue[ScriptInvocationKind::ChatId as usize]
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
        assert!(lines.iter().any(|line| line.contains("queue mode=ChatId")));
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
            ScriptInvocationKind::Python,
            &call,
            None,
            ScriptUsage::is_denial(&error),
        );
        usage.operation(
            ScriptInvocationKind::Python,
            &call,
            Some(ScriptEffectStatus::Partial),
            false,
        );
        usage.operation(
            ScriptInvocationKind::Python,
            &call,
            Some(ScriptEffectStatus::Unknown),
            false,
        );
        usage.operation(
            ScriptInvocationKind::ChatId,
            &ScriptCall::ChatId,
            None,
            true,
        );
        usage.state_failure(ScriptStateFailure::Load);
        usage.state_failure(ScriptStateFailure::CommitUnknown);
        usage.suppressed(
            ScriptInvocationKind::ChatId,
            ScriptFollowUpSuppression::Limit,
        );
        let lines = output.borrow().join("\n");
        for forbidden in ["1700000000000002", "private-", "USER_DENIED"] {
            assert!(!lines.contains(forbidden));
        }
        assert!(lines.contains("operation mode=ChatId family=ChatId"));
        assert!(
            lines.contains("rejected: 1, preamble_rejected: 0, partial: 1, unknown: 0, denied: 1")
        );
        assert!(lines.contains("operation mode=Python family=Send"));
        assert!(lines.contains("unknown: 1"));
        assert!(lines.contains("state_failure kind=Load"));
        assert!(lines.contains("state_failure kind=CommitUnknown"));
        assert!(lines.contains("follow_up_suppressed mode=ChatId reason=Limit"));
    }
}
