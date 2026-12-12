use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
};

use garcon_base::{
    log::{Logger, ScopedLogger, create_logger},
    subscription::Subscription,
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_types::{ChatMessage, CommandOutputChannel},
    command_output::{CommandCapture, CommandOutcome, CommandOutcomeKind},
    executors::effective_executor_id,
    transcript_notice_details::is_publication_gap_notice_detail,
};
use garcon_interface::producer::{AgentFinalResponse, AgentRunFailureDetail};
use garcon_js::utf16;
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, RunOrigin, RunOutcome,
        is_presentation_only_provider_row,
    },
    service::{
        ProviderRowsCommitEvent, TranscriptCommitEvent, TranscriptCommitWork,
        TranscriptLedgerService, TranscriptRunRef,
    },
};

mod permissions;
pub use permissions::ManagedPermissionWatch;
use tokio::sync::mpsc;

use crate::{chat_execution_coordinator::ChatExecutionCoordinator, turn_identity::TurnIdentity};

use super::{
    DirectDispatchCertainty, ManagedCheckpoint, ManagedCommandOutcome, ManagedSignalIntake,
    ManagedSignalOccurrence, ManagedSignalScript, ManagedTurnEvent, ManagedTurnEvidence,
    ManagedTurnKey, ManagedUnknownReason,
};

pub const MAX_SIGNALS_PER_TURN: usize = 1024;
pub const MAX_SIGNAL_BYTES_PER_TURN: usize = 1024 * 1024;
pub const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_AGENT_RESULT_BYTES: usize = 1024 * 1024;
pub const MAX_PENDING_WATCHES: usize = 1024;
pub const MALFORMED_WORKFLOW_SIGNAL_CODE: &str = "WORKFLOW_SIGNAL_MALFORMED";

#[derive(Debug, thiserror::Error)]
pub enum ManagedWatchError {
    #[error("Chat {chat_id} already has a managed turn watch")]
    AlreadyWatched { chat_id: String },
    #[error("The managed turn observer is closed")]
    ObserverClosed,
    #[error("Too many managed turns are being observed")]
    TooManyWatches,
}

pub type DirectDispatchFailureListener =
    dyn Fn(&str, &TurnIdentity, DirectDispatchCertainty, &AgentRunFailureDetail);

pub trait DirectDispatchFailures {
    fn subscribe_direct_dispatch_failures(
        &self,
        listener: Rc<DirectDispatchFailureListener>,
    ) -> Subscription;
}

impl DirectDispatchFailures for ChatExecutionCoordinator {
    fn subscribe_direct_dispatch_failures(
        &self,
        listener: Rc<DirectDispatchFailureListener>,
    ) -> Subscription {
        self.on_direct_dispatch_failed(move |chat, turn, certainty, failure| {
            listener(chat, turn, certainty, failure);
            Ok(())
        })
    }
}

#[derive(Default)]
struct ChannelOutput {
    content: String,
    next_offset: Option<u64>,
    gapped: bool,
}

#[derive(Default)]
struct CommandEvidence {
    command_id: Option<String>,
    stdout: ChannelOutput,
    stderr: ChannelOutput,
    retained_bytes: usize,
    overflowed: bool,
    result: Option<CommandOutcome>,
    conflicting: bool,
}

#[derive(Default)]
struct WatchState {
    anchor_ordinal: Option<u64>,
    command: CommandEvidence,
    signals: usize,
    signal_bytes: usize,
    signal_limit_exceeded: bool,
    pending_signals: BTreeMap<u64, ManagedTurnEvent>,
    gap: Option<ManagedUnknownReason>,
    signal_rejected: bool,
    uncertain: bool,
    settled: bool,
}

struct Watch {
    key: ManagedTurnKey,
    intake: ManagedSignalIntake,
    state: RefCell<WatchState>,
    events: mpsc::UnboundedSender<ManagedTurnEvent>,
    signal_intake: RefCell<Option<Subscription>>,
    permissions: Option<ManagedPermissionWatch>,
}

impl Watch {
    fn emit(&self, event: ManagedTurnEvent) {
        let _ = self.events.send(event);
    }

    fn settle(&self, evidence: ManagedTurnEvidence) {
        let mut state = self.state.borrow_mut();
        if state.settled {
            return;
        }
        state.settled = true;
        drop(state);
        if let Some(permissions) = &self.permissions {
            permissions.settle(matches!(evidence, ManagedTurnEvidence::Unknown { .. }));
        }
        self.signal_intake.take();
        self.emit(ManagedTurnEvent::Settled { evidence });
    }
}

pub struct ManagedTurnObserver {
    chats: Rc<ChatRegistry>,
    ledger: Rc<TranscriptLedgerService>,
    watches: RefCell<HashMap<String, Rc<Watch>>>,
    binding: RefCell<Option<Subscription>>,
    closed: Cell<bool>,
    logger: ScopedLogger,
}

pub struct ManagedTurnWatch {
    key: ManagedTurnKey,
    events: mpsc::UnboundedReceiver<ManagedTurnEvent>,
    observer: Weak<ManagedTurnObserver>,
    watch: Weak<Watch>,
    finished: bool,
}

impl ManagedTurnWatch {
    pub fn key(&self) -> &ManagedTurnKey {
        &self.key
    }

    pub async fn next(&mut self) -> Option<ManagedTurnEvent> {
        if self.finished {
            return None;
        }
        let event = self
            .events
            .recv()
            .await
            .unwrap_or(ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::ObserverClosed,
                },
            });
        self.finished = matches!(event, ManagedTurnEvent::Settled { .. });
        Some(event)
    }
}

impl Drop for ManagedTurnWatch {
    fn drop(&mut self) {
        if let (Some(observer), Some(watch)) = (self.observer.upgrade(), self.watch.upgrade()) {
            let mut watches = observer.watches.borrow_mut();
            if watches
                .get(self.key.chat_id.as_str())
                .is_some_and(|current| Rc::ptr_eq(current, &watch))
            {
                watches.remove(self.key.chat_id.as_str());
            }
        }
    }
}

impl ManagedTurnObserver {
    pub fn new(
        chats: Rc<ChatRegistry>,
        ledger: Rc<TranscriptLedgerService>,
        dispatch: &dyn DirectDispatchFailures,
    ) -> Rc<Self> {
        let observer = Rc::new(Self {
            chats,
            ledger,
            watches: RefCell::default(),
            binding: RefCell::default(),
            closed: Cell::new(false),
            logger: create_logger("workflow:managed-turns"),
        });
        let binding = observer.bind(dispatch);
        observer.binding.replace(Some(binding));
        observer
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.binding.take();
        let watches: Vec<_> = self
            .watches
            .borrow_mut()
            .drain()
            .map(|(_, watch)| watch)
            .collect();
        for watch in watches {
            watch.settle(ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::ObserverClosed,
            });
        }
    }

    pub fn watch(
        self: &Rc<Self>,
        key: ManagedTurnKey,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        self.watch_with_intake(key, ManagedSignalIntake::Legacy)
    }

    pub fn watch_with_intake(
        self: &Rc<Self>,
        key: ManagedTurnKey,
        intake: ManagedSignalIntake,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        self.watch_turn(key, intake, None)
    }

    pub fn watch_turn(
        self: &Rc<Self>,
        key: ManagedTurnKey,
        intake: ManagedSignalIntake,
        permissions: Option<ManagedPermissionWatch>,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        if self.closed.get() {
            return Err(ManagedWatchError::ObserverClosed);
        }
        let mut watches = self.watches.borrow_mut();
        if watches.contains_key(key.chat_id.as_str()) {
            return Err(ManagedWatchError::AlreadyWatched {
                chat_id: key.chat_id.to_string(),
            });
        }
        if watches.len() >= MAX_PENDING_WATCHES {
            return Err(ManagedWatchError::TooManyWatches);
        }
        let late = self.ledger.active_run_id(key.chat_id.as_str()).as_deref()
            == Some(key.turn_id.as_str());
        let (sender, receiver) = mpsc::unbounded_channel();
        let watch = Rc::new(Watch {
            key: key.clone(),
            intake,
            permissions,
            state: RefCell::new(WatchState {
                gap: late.then_some(ManagedUnknownReason::LateAttach),
                ..WatchState::default()
            }),
            events: sender,
            signal_intake: RefCell::new((!late && intake != ManagedSignalIntake::None).then(
                || {
                    self.ledger
                        .accept_workflow_signals(key.chat_id.as_str(), &key.turn_id)
                },
            )),
        });
        watches.insert(key.chat_id.to_string(), watch.clone());
        Ok(ManagedTurnWatch {
            key,
            events: receiver,
            observer: Rc::downgrade(self),
            watch: Rc::downgrade(&watch),
            finished: false,
        })
    }

    fn bind(self: &Rc<Self>, dispatch: &dyn DirectDispatchFailures) -> Subscription {
        let ledger = &self.ledger;
        let owner = Rc::downgrade(self);
        let off_dispatch = dispatch.subscribe_direct_dispatch_failures(Rc::new({
            let owner = owner.clone();
            move |chat, turn, certainty, failure| {
                if let Some(observer) = owner.upgrade() {
                    observer.direct_dispatch_failed(chat, turn, certainty, failure);
                }
            }
        }));
        let off_rows = ledger.subscribe_provider_rows_committed(Rc::new({
            let owner = owner.clone();
            move |event| {
                if let Some(observer) = owner.upgrade() {
                    observer.provider_rows_committed(event);
                }
                Ok(())
            }
        }));
        let off_abandoned = ledger.subscribe_run_abandoned(Rc::new({
            let owner = owner.clone();
            move |run| {
                if let Some(observer) = owner.upgrade() {
                    observer.run_abandoned(&run);
                }
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        let off_commits = ledger.subscribe(Rc::new(move |event| {
            if let Some(observer) = owner.upgrade() {
                observer.transcript_committed(&event);
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        Subscription::new(move || {
            drop(off_commits);
            drop(off_abandoned);
            drop(off_rows);
            drop(off_dispatch);
        })
    }

    fn pending(&self, chat_id: &str) -> Option<Rc<Watch>> {
        self.watches
            .borrow()
            .get(chat_id)
            .filter(|watch| !watch.state.borrow().settled)
            .cloned()
    }

    fn exact(&self, chat_id: &str, run_id: &str) -> Option<Rc<Watch>> {
        self.pending(chat_id)
            .filter(|watch| watch.key.turn_id == run_id)
    }

    fn provider_rows_committed(&self, event: &ProviderRowsCommitEvent<'_>) {
        let Some(watch) = event
            .run_id
            .and_then(|run_id| self.exact(event.chat_id, run_id))
        else {
            return;
        };
        let mut state = watch.state.borrow_mut();
        let command_overflowed = state.command.overflowed;
        for row in event.rows {
            observe_turn_row(&mut state, row);
        }
        if state.command.overflowed && !command_overflowed {
            self.limit_exceeded(&watch.key, "command output", MAX_COMMAND_OUTPUT_BYTES);
        }
        if !event.emit_only || watch.intake == ManagedSignalIntake::None || state.gap.is_some() {
            return;
        }
        state.signal_rejected |= event.workflow_signal_rejected;
        if state.signal_rejected {
            return;
        }
        let mut signals = event.workflow_signals.iter().peekable();
        let mut scripts = event
            .scripts
            .iter()
            .filter(|script| {
                watch.intake == ManagedSignalIntake::EmitOnly
                    && script.source != Err(garcon_contract::script_frame::ScriptFrameError::Mixed)
            })
            .peekable();
        for row in event.rows {
            let ordinal = row.ordinal;
            let signal = signals.next_if(|signal| signal.request_ordinal == ordinal);
            let script = scripts.next_if(|script| script.request_ordinal == ordinal);
            let bytes = match (signal, script) {
                (Some(signal), None) => {
                    signal.signal.signal.len()
                        + signal.signal.key.len()
                        + signal.signal.payload_json.len()
                }
                (None, Some(script)) => script.source.as_ref().map_or(0, |source| source.len()),
                (None, None) => continue,
                (Some(_), Some(_)) => {
                    state.signal_rejected = true;
                    continue;
                }
            };
            if state.signal_limit_exceeded
                || state.signals >= MAX_SIGNALS_PER_TURN
                || state.signal_bytes + bytes > MAX_SIGNAL_BYTES_PER_TURN
            {
                if !state.signal_limit_exceeded {
                    state.signal_limit_exceeded = true;
                    self.limit_exceeded(&watch.key, "workflow signals", MAX_SIGNAL_BYTES_PER_TURN);
                }
                break;
            }
            let view_id = event.view_id.as_str().to_owned();
            let event = if let Some(signal) = signal {
                ManagedTurnEvent::Signal {
                    occurrence: ManagedSignalOccurrence {
                        turn: watch.key.clone(),
                        transcript_view_id: view_id,
                        request_ordinal: ordinal,
                        signal: signal.signal.signal.clone(),
                        key: signal.signal.key.clone(),
                        payload_json: signal.signal.payload_json.clone(),
                    },
                }
            } else if let Some(script) = script {
                let Some(chat) = self.chats.get_chat(watch.key.chat_id.as_str()) else {
                    state.gap = Some(ManagedUnknownReason::PublicationGap);
                    break;
                };
                ManagedTurnEvent::SignalScript {
                    occurrence: ManagedSignalScript {
                        turn: watch.key.clone(),
                        transcript_view_id: view_id,
                        request_ordinal: ordinal,
                        agent_ownership_epoch: chat.agent_ownership_epoch,
                        executor_id: effective_executor_id(chat.executor_id.as_deref()),
                        source: script.source.map(str::to_owned),
                    },
                }
            } else {
                continue;
            };
            state.signals += 1;
            state.signal_bytes += bytes;
            state.pending_signals.insert(ordinal, event);
        }
    }

    fn limit_exceeded(&self, turn: &ManagedTurnKey, kind: &str, limit: usize) {
        self.logger.warn(&format!(
            "Managed turn {}/{} exceeded the {kind} limit of {limit} bytes",
            turn.chat_id, turn.turn_id
        ));
    }

    fn direct_dispatch_failed(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
        certainty: DirectDispatchCertainty,
        failure: &AgentRunFailureDetail,
    ) {
        let Some(watch) = turn
            .turn_id
            .as_deref()
            .and_then(|turn_id| self.exact(chat_id, turn_id))
        else {
            return;
        };
        match certainty {
            DirectDispatchCertainty::Definite => watch.settle(failed(Some(failure))),
            DirectDispatchCertainty::Unknown => {
                let mut state = watch.state.borrow_mut();
                if !state.uncertain {
                    state.uncertain = true;
                    drop(state);
                    watch.emit(ManagedTurnEvent::Uncertain {
                        reason: ManagedUnknownReason::DispatchUncertain,
                    });
                }
            }
        }
    }

    fn run_abandoned(&self, run: &TranscriptRunRef) {
        if let Some(watch) = self.exact(&run.chat_id, &run.run_id) {
            watch.settle(ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::TranscriptAbandoned,
            });
        }
    }

    fn transcript_committed(&self, event: &TranscriptCommitEvent) {
        match event {
            TranscriptCommitEvent::Rows { chat_id, rows, .. } => {
                if let Some(watch) = self.pending(chat_id) {
                    release_committed_signals(&watch, rows);
                }
            }
            TranscriptCommitEvent::ViewReplaced { chat_id, .. } => {
                if let Some(watch) = self.pending(chat_id) {
                    watch.settle(ManagedTurnEvidence::Unknown {
                        reason: ManagedUnknownReason::ViewReplaced,
                    });
                }
            }
            TranscriptCommitEvent::RunEnded {
                chat_id,
                view_id,
                run_id,
                row,
                final_response,
                ..
            } => {
                if let Some(watch) = self.exact(chat_id, run_id) {
                    if let Some(permissions) = &watch.permissions
                        && matches!(
                            &row.data,
                            LedgerRowData::RunEnded {
                                origin: RunOrigin::Provider,
                                ..
                            }
                        )
                    {
                        permissions.record_provider_terminal_commit();
                    }
                    let epoch = self
                        .chats
                        .get_chat(chat_id)
                        .map(|entry| entry.agent_ownership_epoch);
                    let evidence = settle_evidence(
                        &watch,
                        view_id.as_str(),
                        row,
                        final_response.as_ref(),
                        epoch,
                    );
                    if matches!(
                        evidence,
                        ManagedTurnEvidence::Unknown {
                            reason: ManagedUnknownReason::ResultTooLarge
                        }
                    ) {
                        self.limit_exceeded(&watch.key, "agent result", MAX_AGENT_RESULT_BYTES);
                    }
                    watch.settle(evidence);
                }
            }
            TranscriptCommitEvent::Permission {
                chat_id,
                run_id,
                view_id,
                row,
                ..
            } => {
                let Some(watch) = self.pending(chat_id) else {
                    return;
                };
                let Some(permissions) = &watch.permissions else {
                    return;
                };
                let lifecycle = match &row.data {
                    LedgerRowData::PermissionRequested { lifecycle }
                        if run_id.as_deref() == Some(watch.key.turn_id.as_str()) =>
                    {
                        lifecycle
                    }
                    LedgerRowData::PermissionResolved { lifecycle }
                    | LedgerRowData::PermissionCancelled { lifecycle }
                    | LedgerRowData::PermissionExpired { lifecycle }
                        if run_id.as_deref().is_none_or(|run| run == watch.key.turn_id) =>
                    {
                        lifecycle
                    }
                    _ => return,
                };
                permissions.observe(view_id.as_str(), lifecycle);
            }
            TranscriptCommitEvent::Session { .. } => {}
        }
    }
}

fn release_committed_signals(watch: &Watch, rows: &[LedgerRow]) {
    let mut state = watch.state.borrow_mut();
    for row in rows {
        if state.gap.is_some() {
            state.pending_signals.clear();
            return;
        }
        if is_publication_gap_row(row) {
            state.gap = Some(ManagedUnknownReason::PublicationGap);
            continue;
        }
        if let Some(event) = state.pending_signals.remove(&row.ordinal) {
            watch.emit(event);
        }
    }
}

fn is_publication_gap_row(row: &LedgerRow) -> bool {
    matches!(&row.data, LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. }
        if is_publication_gap_notice_detail(detail.as_value()))
}

fn observe_turn_row(state: &mut WatchState, row: &LedgerRow) {
    let LedgerRowData::ProviderRow { message } = &row.data else {
        return;
    };
    if !is_presentation_only_provider_row(row) {
        state.anchor_ordinal = Some(row.ordinal);
    }
    let command = &mut state.command;
    match message {
        ChatMessage::CommandOutput(output) => {
            if !command.bind(&output.command_id) {
                return;
            }
            if command.overflowed {
                return;
            }
            let retained = command.retained_bytes;
            let channel = match output.channel {
                CommandOutputChannel::Stdout => &mut command.stdout,
                CommandOutputChannel::Stderr => &mut command.stderr,
            };
            if output.offset != channel.next_offset.unwrap_or(0) {
                channel.gapped = true;
            }
            channel.next_offset = Some(output.offset + utf16::len(&output.content) as u64);
            let room = MAX_COMMAND_OUTPUT_BYTES - retained;
            let kept = if output.content.len() > room {
                command.overflowed = true;
                output.content.floor_char_boundary(room)
            } else {
                output.content.len()
            };
            channel.content.push_str(&output.content[..kept]);
            command.retained_bytes += kept;
        }
        ChatMessage::CommandResult(result) => {
            if !command.bind(&result.command_id) || command.result.is_some() {
                command.conflicting = true;
                return;
            }
            command.result = Some(result.result.clone());
        }
        _ => {}
    }
}

impl CommandEvidence {
    fn bind(&mut self, command_id: &str) -> bool {
        match &self.command_id {
            Some(bound) if bound != command_id => {
                self.conflicting = true;
                false
            }
            Some(_) => true,
            None => {
                self.command_id = Some(command_id.to_owned());
                true
            }
        }
    }

    fn outcome(&self) -> Option<ManagedCommandOutcome> {
        let result = self.result.as_ref()?;
        let gapped = self.stdout.gapped || self.stderr.gapped;
        let capture = match result.capture {
            _ if self.overflowed => CommandCapture::Incomplete,
            CommandCapture::Complete if gapped || self.conflicting => CommandCapture::Incomplete,
            capture => capture,
        };
        Some(ManagedCommandOutcome {
            exit_code: result.exit_code,
            signal: result.signal.clone(),
            capture,
            stdout: self.stdout.content.clone(),
            stderr: self.stderr.content.clone(),
        })
    }
}

fn settle_evidence(
    watch: &Watch,
    view_id: &str,
    row: &LedgerRow,
    final_response: Option<&AgentFinalResponse>,
    epoch: Option<String>,
) -> ManagedTurnEvidence {
    let state = watch.state.borrow();
    let LedgerRowData::RunEnded {
        outcome,
        origin: RunOrigin::Provider,
        error,
    } = &row.data
    else {
        return ManagedTurnEvidence::Unknown {
            reason: ManagedUnknownReason::CoreTerminal,
        };
    };
    if let Some(reason) = state.gap {
        return ManagedTurnEvidence::Unknown { reason };
    }
    if !state.pending_signals.is_empty() {
        return ManagedTurnEvidence::Unknown {
            reason: ManagedUnknownReason::PublicationGap,
        };
    }
    if state.signal_limit_exceeded {
        return ManagedTurnEvidence::Unknown {
            reason: ManagedUnknownReason::SignalLimitExceeded,
        };
    }
    if state.signal_rejected {
        return ManagedTurnEvidence::Failed {
            code: MALFORMED_WORKFLOW_SIGNAL_CODE.into(),
            message: Some("The agent emitted a malformed workflow signal".into()),
        };
    }
    if let Some(command) = state.command.result.as_ref() {
        return match (outcome, command.outcome) {
            (RunOutcome::Interrupted, _) | (_, CommandOutcomeKind::Interrupted) => {
                ManagedTurnEvidence::Interrupted
            }
            (_, CommandOutcomeKind::Unknown) => ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::CommandOutcomeUnknown,
            },
            (_, CommandOutcomeKind::Finished | CommandOutcomeKind::Failed) => state
                .command
                .outcome()
                .map_or(ManagedTurnEvidence::MissingResponse, |outcome| {
                    ManagedTurnEvidence::CommandSettled { outcome }
                }),
        };
    }
    match outcome {
        RunOutcome::Interrupted => ManagedTurnEvidence::Interrupted,
        RunOutcome::Failed => failed(error.as_ref()),
        RunOutcome::Finished => {
            let (Some(AgentFinalResponse::Text { text }), Some(anchor), Some(epoch)) =
                (final_response, state.anchor_ordinal, epoch)
            else {
                return ManagedTurnEvidence::MissingResponse;
            };
            if text.len() > MAX_AGENT_RESULT_BYTES {
                return ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::ResultTooLarge,
                };
            }
            ManagedTurnEvidence::AgentSucceeded {
                text: text.clone(),
                checkpoint: ManagedCheckpoint {
                    source: watch.key.clone(),
                    transcript_view_id: view_id.to_owned(),
                    ordinal: row.ordinal,
                    anchor_ordinal: anchor,
                    agent_ownership_epoch: epoch,
                },
            }
        }
    }
}

fn failed(error: Option<&AgentRunFailureDetail>) -> ManagedTurnEvidence {
    ManagedTurnEvidence::Failed {
        code: error.map_or_else(|| "INTERNAL_ERROR".to_owned(), |error| error.code.clone()),
        message: error.and_then(|error| error.message.clone()),
    }
}

#[cfg(test)]
mod tests;
