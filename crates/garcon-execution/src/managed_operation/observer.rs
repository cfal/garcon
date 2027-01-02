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
    chat_id::ChatId,
    chat_types::{ChatMessage, CommandOutputChannel},
    command_output::{CommandCapture, CommandOutcome, CommandOutcomeKind},
    executors::effective_executor_id,
    script_result::{ScriptOutcomeStored, ScriptResultStatus, ScriptReturnKind},
    transcript_notice_details::is_publication_gap_notice_detail,
};
use garcon_interface::producer::{AgentFinalResponse, AgentRunFailureDetail};
use garcon_js::utf16;
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, RunOrigin, RunOutcome,
        is_presentation_only_provider_row, transcript_view_id,
    },
    garcon_command_publication::CommittedScript,
    service::{
        ProviderRowsCommitEvent, TranscriptCommitEvent, TranscriptCommitWork,
        TranscriptLedgerService, TranscriptRunRef,
    },
    store::LedgerPin,
};

mod scripts;
pub use scripts::ManagedScript;
use tokio::sync::mpsc;

use crate::{chat_execution_coordinator::ChatExecutionCoordinator, turn_identity::TurnIdentity};

use super::{
    DirectDispatchCertainty, ManagedCheckpoint, ManagedCommandOutcome, ManagedSignalIntake,
    ManagedSignalScript, ManagedTurnEvent, ManagedTurnEvidence, ManagedTurnKey,
    ManagedUnknownReason,
};

pub const MAX_SIGNALS_PER_TURN: usize = 1024;
pub const MAX_SIGNAL_BYTES_PER_TURN: usize = 1024 * 1024;
pub const MAX_COMMAND_OUTPUT_BYTES: usize =
    garcon_contract::workflows::WORKFLOW_SHELL_OUTPUT_MAX_BYTES;
pub const MAX_AGENT_RESULT_BYTES: usize = 1024 * 1024;
pub const MAX_PENDING_WATCHES: usize = 1024;
pub const MALFORMED_WORKFLOW_SIGNAL_CODE: &str = "WORKFLOW_SIGNAL_MALFORMED";

#[derive(Debug, thiserror::Error)]
pub enum ManagedWatchError {
    #[error("The requested turn is no longer active")]
    Inactive,
    #[error("A pending Script reply cannot be tracked from this turn")]
    UntrackedScript,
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
    fn bind_managed_observer(&self, observer: Weak<ManagedTurnObserver>);
    fn subscribe_direct_dispatch_failures(
        &self,
        listener: Rc<DirectDispatchFailureListener>,
    ) -> Subscription;
}

impl DirectDispatchFailures for ChatExecutionCoordinator {
    fn bind_managed_observer(&self, observer: Weak<ManagedTurnObserver>) {
        self.managed_observer.replace(observer);
    }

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
    starts_late: bool,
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

struct PendingSignal {
    occurrence: ManagedSignalScript,
    _writer: Rc<LedgerPin>,
}

#[derive(Default)]
struct WatchState {
    run: String,
    scripts: HashMap<u64, Weak<ManagedScript>>,
    terminal: Option<ManagedTurnEvidence>,
    scripts_cancelled: bool,
    anchor_ordinal: Option<u64>,
    command: CommandEvidence,
    signals: usize,
    signal_bytes: usize,
    signal_limit: Option<ManagedUnknownReason>,
    pending_signals: BTreeMap<u64, PendingSignal>,
    gap: Option<ManagedUnknownReason>,
    signal_rejected: bool,
    uncertain: bool,
    stop_run: Option<String>,
    settled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Observation {
    Managed(ManagedSignalIntake),
    Reserved,
    Steering,
}

pub(crate) struct Watch {
    observer: Weak<ManagedTurnObserver>,
    queued_handoff: RefCell<Option<Subscription>>,
    key: ManagedTurnKey,
    intake: ManagedSignalIntake,
    state: RefCell<WatchState>,
    observation: Observation,
    events: RefCell<Vec<mpsc::UnboundedSender<Rc<ManagedTurnEvent>>>>,
    signal_intake: RefCell<Option<Subscription>>,
}

impl Watch {
    fn workflow_attached(&self) -> bool {
        self.events
            .borrow()
            .first()
            .is_some_and(|owner| !owner.is_closed())
    }

    fn blocks_handoff(&self) -> bool {
        !self.state.borrow().settled
            && match self.observation {
                Observation::Managed(_) => true,
                Observation::Reserved => self.workflow_attached(),
                Observation::Steering => false,
            }
    }

    pub(crate) fn resume_handoff_on_settlement(&self, wake: impl FnOnce() + 'static) {
        self.queued_handoff
            .borrow_mut()
            .get_or_insert_with(|| Subscription::new(wake));
    }

    fn emit(&self, event: ManagedTurnEvent) {
        let event = Rc::new(event);
        for (index, sender) in self.events.borrow().iter().enumerate() {
            if index > 0 && matches!(*event, ManagedTurnEvent::SignalScript { .. }) {
                break;
            }
            let _ = sender.send(event.clone());
        }
    }

    fn settle(&self, evidence: ManagedTurnEvidence) {
        let mut state = self.state.borrow_mut();
        if state.settled {
            return;
        }
        state.settled = true;
        let pending = std::mem::take(&mut state.pending_signals);
        drop(state);
        if matches!(self.observation, Observation::Managed(_)) {
            self.cancel_scripts();
        }
        if let Some(observer) = self.observer.upgrade() {
            observer.remove_watch(self);
            for signal in pending.into_values() {
                observer.record_signal_terminal(
                    &signal.occurrence,
                    ScriptResultStatus::Unknown,
                    None,
                );
            }
        }
        self.signal_intake.take();
        self.emit(ManagedTurnEvent::Settled { evidence });
        self.queued_handoff.take();
    }
}

pub struct ManagedTurnObserver {
    chats: Rc<ChatRegistry>,
    ledger: Rc<TranscriptLedgerService>,
    watches: RefCell<HashMap<ChatId, Vec<Rc<Watch>>>>,
    untracked_scripts: RefCell<HashMap<ManagedTurnKey, usize>>,
    binding: RefCell<Option<Subscription>>,
    closed: Cell<bool>,
    logger: ScopedLogger,
}

pub struct ManagedTurnWatch {
    key: ManagedTurnKey,
    events: mpsc::UnboundedReceiver<Rc<ManagedTurnEvent>>,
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
        let mut event = self.events.recv().await.map(Rc::unwrap_or_clone).unwrap_or(
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::ObserverClosed,
                },
            },
        );
        if let ManagedTurnEvent::Settled {
            evidence: ManagedTurnEvidence::AgentSucceeded { checkpoint, .. },
        } = &mut event
        {
            checkpoint.source.clone_from(&self.key);
        }
        self.finished = matches!(event, ManagedTurnEvent::Settled { .. });
        Some(event)
    }
}

impl Drop for ManagedTurnWatch {
    fn drop(&mut self) {
        if let (Some(observer), Some(watch)) = (self.observer.upgrade(), self.watch.upgrade()) {
            self.events.close();
            if watch.observation == Observation::Reserved && !watch.workflow_attached() {
                watch.queued_handoff.take();
            }
            if watch
                .events
                .borrow()
                .iter()
                .any(|sender| !sender.is_closed())
            {
                return;
            }
            observer.remove_watch(&watch);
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
            untracked_scripts: RefCell::default(),
            binding: RefCell::default(),
            closed: Cell::new(false),
            logger: create_logger("workflow:managed-turns"),
        });
        dispatch.bind_managed_observer(Rc::downgrade(&observer));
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
            .flat_map(|(_, watches)| watches)
            .collect();
        for watch in watches {
            watch.settle(ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::ObserverClosed,
            });
        }
    }

    pub fn watch_workflow_turn(
        self: &Rc<Self>,
        key: ManagedTurnKey,
        intake: ManagedSignalIntake,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        match intake {
            ManagedSignalIntake::None => self.watch_passive(key),
            ManagedSignalIntake::EmitOnly => self.watch_turn(key, intake),
        }
    }

    pub fn watch_turn(
        self: &Rc<Self>,
        key: ManagedTurnKey,
        intake: ManagedSignalIntake,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        self.register(key, Observation::Managed(intake))
    }

    pub fn watch_passive(
        self: &Rc<Self>,
        key: ManagedTurnKey,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        self.register(key, Observation::Reserved)
    }

    pub(crate) fn observe_active(
        self: &Rc<Self>,
        key: ManagedTurnKey,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        if self.ledger.active_run_id(&key.chat_id).as_deref() != Some(&key.turn_id) {
            return Err(ManagedWatchError::Inactive);
        }
        if self.untracked_scripts.borrow().contains_key(&key) {
            return Err(ManagedWatchError::UntrackedScript);
        }
        self.register(key, Observation::Steering)
    }

    fn register(
        self: &Rc<Self>,
        key: ManagedTurnKey,
        observation: Observation,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        if self.closed.get() {
            return Err(ManagedWatchError::ObserverClosed);
        }
        let mut watches = self.watches.borrow_mut();
        if watches
            .values()
            .flatten()
            .map(|w| w.events.borrow().iter().filter(|s| !s.is_closed()).count())
            .sum::<usize>()
            >= MAX_PENDING_WATCHES
        {
            return Err(ManagedWatchError::TooManyWatches);
        }
        let chat = watches.entry(key.chat_id.clone()).or_default();
        let active = observation == Observation::Steering;
        let (intake, passive) = match observation {
            Observation::Managed(intake) => (intake, false),
            _ => (ManagedSignalIntake::None, true),
        };
        if active && let Some(watch) = chat.iter().find(|w| w.owns(&key.turn_id)) {
            let (sender, events) = mpsc::unbounded_channel();
            let mut subscribers = watch.events.borrow_mut();
            let mut first = true;
            subscribers.retain(|s| std::mem::take(&mut first) || !s.is_closed());
            subscribers.push(sender);
            return Ok(ManagedTurnWatch {
                key,
                events,
                observer: Rc::downgrade(self),
                watch: Rc::downgrade(watch),
                finished: false,
            });
        }
        if chat.iter().any(|watch| {
            watch.key == key || (!passive && matches!(watch.observation, Observation::Managed(_)))
        }) {
            return Err(ManagedWatchError::AlreadyWatched {
                chat_id: key.chat_id.to_string(),
            });
        }
        let late = !active
            && self.ledger.active_run_id(key.chat_id.as_str()).as_deref()
                == Some(key.turn_id.as_str());
        let (sender, receiver) = mpsc::unbounded_channel();
        let watch = Rc::new(Watch {
            observer: Rc::downgrade(self),
            queued_handoff: RefCell::default(),
            key: key.clone(),
            intake,
            state: RefCell::new(WatchState {
                run: key.turn_id.clone(),
                gap: late.then_some(ManagedUnknownReason::LateAttach),
                ..WatchState::default()
            }),
            observation,
            events: RefCell::new(vec![sender]),
            signal_intake: RefCell::new((!late && intake != ManagedSignalIntake::None).then(
                || {
                    self.ledger
                        .accept_workflow_signals(key.chat_id.as_str(), &key.turn_id)
                },
            )),
        });
        chat.push(watch.clone());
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

    fn remove_watch(&self, watch: &Watch) {
        let mut watches = self.watches.borrow_mut();
        let Some(chat) = watches.get_mut(&watch.key.chat_id) else {
            return;
        };
        chat.retain(|current| !std::ptr::eq(current.as_ref(), watch));
        if chat.is_empty() {
            watches.remove(&watch.key.chat_id);
        }
    }

    fn find_watch(&self, chat_id: &str, matches: impl Fn(&Watch) -> bool) -> Option<Rc<Watch>> {
        self.watches
            .borrow()
            .get(chat_id)?
            .iter()
            .find(|watch| matches(watch))
            .cloned()
    }

    pub(crate) fn pending(&self, chat_id: &str) -> Option<Rc<Watch>> {
        self.find_watch(chat_id, Watch::blocks_handoff)
    }

    fn exact(&self, chat_id: &str, run_id: &str) -> Option<Rc<Watch>> {
        self.find_watch(chat_id, |watch| watch.owns(run_id))
    }

    pub(crate) fn note_exact_stop(&self, chat: &str, run: &str) {
        if let Some(watch) = self.exact(chat, run)
            && self.ledger.is_run_active(chat, Some(run))
        {
            watch.state.borrow_mut().stop_run = Some(run.to_owned());
        }
    }

    fn provider_rows_committed(&self, event: &ProviderRowsCommitEvent<'_>) {
        let Some(watch) = event
            .run_id
            .and_then(|run_id| self.exact(event.chat_id, run_id))
        else {
            return;
        };
        let mut finalize = Vec::new();
        {
            let mut state = watch.state.borrow_mut();
            let command_overflowed = state.command.overflowed;
            for row in event.rows {
                observe_turn_row(&mut state, row);
            }
            if state.command.overflowed && !command_overflowed {
                self.limit_exceeded(&watch.key, "command output", MAX_COMMAND_OUTPUT_BYTES);
            }
            if !event.emit_only {
                return;
            }
            let view_id = event.view_id.as_str().to_owned();
            let chat = self.chats.get_chat(watch.key.chat_id.as_str()).map(|chat| {
                (
                    chat.agent_ownership_epoch.clone(),
                    effective_executor_id(chat.executor_id.as_deref()),
                )
            });
            let occurrence = |script: &CommittedScript<'_>| {
                chat.as_ref()
                    .map(|(epoch, executor_id)| ManagedSignalScript {
                        turn: watch.key.clone(),
                        invocation_id: script.invocation_id.to_owned(),
                        transcript_view_id: view_id.clone(),
                        request_ordinal: script.request_ordinal,
                        agent_ownership_epoch: epoch.clone(),
                        executor_id: executor_id.clone(),
                        source: script.source.map(str::to_owned),
                    })
            };
            if watch.intake == ManagedSignalIntake::None || state.gap.is_some() {
                for script in &event.scripts {
                    if let Some(occurrence) = occurrence(script) {
                        finalize.push((occurrence, ScriptResultStatus::Unknown, None));
                    }
                }
            } else {
                let newly_rejected = event.workflow_signal_rejected;
                state.signal_rejected |= newly_rejected;
                if state.signal_rejected {
                    for script in &event.scripts {
                        if let Some(occurrence) = occurrence(script) {
                            if newly_rejected {
                                let code = script
                                    .source
                                    .as_ref()
                                    .err()
                                    .map(|error| error.code().to_owned())
                                    .or_else(|| Some(MALFORMED_WORKFLOW_SIGNAL_CODE.to_owned()));
                                finalize.push((occurrence, ScriptResultStatus::Error, code));
                            } else {
                                finalize.push((occurrence, ScriptResultStatus::Unknown, None));
                            }
                        }
                    }
                } else if !event.scripts.is_empty() {
                    let writer = match self.signal_writer(event.chat_id) {
                        Ok(pin) => Some(Rc::new(pin)),
                        Err(error) => {
                            self.logger.warn(&format!(
                                "Could not retain the signal writer for {}: {error}",
                                event.chat_id
                            ));
                            None
                        }
                    };
                    for (index, script) in event.scripts.iter().enumerate() {
                        let ordinal = script.request_ordinal;
                        let bytes = script.source.as_ref().map_or(0, |source| source.len());
                        if state.signal_limit.is_none() {
                            if state.signals >= MAX_SIGNALS_PER_TURN {
                                state.signal_limit =
                                    Some(ManagedUnknownReason::SignalLimitExceeded);
                            } else if state.signal_bytes + bytes > MAX_SIGNAL_BYTES_PER_TURN {
                                state.signal_limit =
                                    Some(ManagedUnknownReason::SignalSourceLimitExceeded);
                                self.limit_exceeded(
                                    &watch.key,
                                    "signal script source",
                                    MAX_SIGNAL_BYTES_PER_TURN,
                                );
                            }
                        }
                        if state.signal_limit.is_some() {
                            if let Some(occurrence) = occurrence(script) {
                                let code = script
                                    .source
                                    .as_ref()
                                    .err()
                                    .map(|error| error.code().to_owned())
                                    .or_else(|| Some("SIGNAL_LIMIT_EXCEEDED".to_owned()));
                                finalize.push((occurrence, ScriptResultStatus::Error, code));
                            }
                            continue;
                        }
                        let (Some(occurrence), Some(writer)) =
                            (occurrence(script), writer.as_ref())
                        else {
                            state.gap = Some(ManagedUnknownReason::PublicationGap);
                            for remaining in &event.scripts[index..] {
                                if let Some(occurrence) = occurrence(remaining) {
                                    finalize.push((occurrence, ScriptResultStatus::Unknown, None));
                                }
                            }
                            break;
                        };
                        state.signals += 1;
                        state.signal_bytes += bytes;
                        state.pending_signals.insert(
                            ordinal,
                            PendingSignal {
                                occurrence,
                                _writer: writer.clone(),
                            },
                        );
                    }
                }
            }
        }
        for (occurrence, status, code) in finalize {
            self.record_signal_terminal(&occurrence, status, code);
        }
    }

    fn signal_writer(&self, chat: &str) -> crate::types::ExecutionOperationResult<LedgerPin> {
        let key = self.ledger.capture_chat_key(chat)?;
        Ok(self.ledger.pin_installed(&key)?)
    }

    fn record_signal_terminal(
        &self,
        occurrence: &ManagedSignalScript,
        status: ScriptResultStatus,
        code: Option<String>,
    ) {
        let chat_id = occurrence.turn.chat_id.as_str();
        let Some(chat) = self.chats.get_chat(chat_id) else {
            return;
        };
        if chat.agent_ownership_epoch != occurrence.agent_ownership_epoch
            || effective_executor_id(chat.executor_id.as_deref()) != occurrence.executor_id
        {
            return;
        }
        let Ok(view_id) = transcript_view_id(&occurrence.transcript_view_id) else {
            return;
        };
        let stored = ScriptOutcomeStored {
            invocation_id: Some(occurrence.invocation_id.clone()),
            request_view_id: occurrence.transcript_view_id.clone(),
            request_ordinal: occurrence.request_ordinal,
            status,
            return_kind: ScriptReturnKind::Silent,
            effect_count: 0,
            effects: vec![],
            message: None,
            code,
            line: None,
            denial_cause: None,
            executor_id: Some(occurrence.executor_id.clone()),
            native_result_input: false,
        };
        if let Err(error) = self
            .ledger
            .append_script_outcome(chat_id, &view_id, &stored)
        {
            self.logger.warn(&format!(
                "Managed turn {}/{} could not record a signal script outcome: {error}",
                occurrence.turn.chat_id, occurrence.turn.turn_id
            ));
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

    fn for_chat(&self, chat: &str) -> Vec<Rc<Watch>> {
        self.watches.borrow().get(chat).cloned().unwrap_or_default()
    }

    fn transcript_committed(&self, event: &TranscriptCommitEvent) {
        match event {
            TranscriptCommitEvent::Rows { chat_id, rows, .. } => {
                for watch in self.for_chat(chat_id) {
                    if watch.state.borrow().terminal.is_some() {
                        continue;
                    }
                    for signal in release_committed_signals(&watch, rows) {
                        self.record_signal_terminal(
                            &signal.occurrence,
                            ScriptResultStatus::Unknown,
                            None,
                        );
                    }
                }
            }
            TranscriptCommitEvent::ViewReplaced { chat_id, .. } => {
                for watch in self.for_chat(chat_id) {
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
                    let chat = self.chats.get_chat(chat_id);
                    let evidence = settle_evidence(
                        &watch,
                        view_id.as_str(),
                        row,
                        final_response.as_ref(),
                        chat.as_ref(),
                    );
                    if matches!(
                        evidence,
                        ManagedTurnEvidence::Unknown {
                            reason: ManagedUnknownReason::ResultTooLarge
                        }
                    ) {
                        self.limit_exceeded(&watch.key, "agent result", MAX_AGENT_RESULT_BYTES);
                    }
                    if matches!(
                        evidence,
                        ManagedTurnEvidence::AgentSucceeded { .. }
                            | ManagedTurnEvidence::AgentText { .. }
                            | ManagedTurnEvidence::MissingResponse
                    ) {
                        let mut state = watch.state.borrow_mut();
                        if state.scripts_cancelled {
                            drop(state);
                            watch.settle(ManagedTurnEvidence::Interrupted);
                            return;
                        }
                        if !state.scripts.is_empty() {
                            state.terminal = Some(evidence);
                            return;
                        }
                    }
                    watch.settle(evidence);
                }
            }
            TranscriptCommitEvent::Permission { .. } | TranscriptCommitEvent::Session { .. } => {}
        }
    }
}

fn release_committed_signals(watch: &Watch, rows: &[LedgerRow]) -> Vec<PendingSignal> {
    let mut state = watch.state.borrow_mut();
    let mut emitted = Vec::new();
    let mut dropped = Vec::new();
    for row in rows {
        if state.gap.is_some() {
            dropped.extend(std::mem::take(&mut state.pending_signals).into_values());
            break;
        }
        if is_publication_gap_row(row) {
            state.gap = Some(ManagedUnknownReason::PublicationGap);
            continue;
        }
        if let Some(signal) = state.pending_signals.remove(&row.ordinal) {
            emitted.push(ManagedTurnEvent::SignalScript {
                occurrence: signal.occurrence,
            });
        }
    }
    drop(state);
    for event in emitted {
        watch.emit(event);
    }
    dropped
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
                if channel.next_offset.is_none() {
                    channel.starts_late = true;
                } else {
                    channel.gapped = true;
                }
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
        let starts_late = self.stdout.starts_late || self.stderr.starts_late;
        let capture = match result.capture {
            _ if self.overflowed => CommandCapture::Incomplete,
            _ if self.conflicting || gapped => CommandCapture::Incomplete,
            CommandCapture::Complete if starts_late => CommandCapture::Incomplete,
            capture => capture,
        };
        Some(ManagedCommandOutcome {
            outcome: result.outcome,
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
    chat: Option<&garcon_chats::registry_contracts::ChatRegistryEntry>,
) -> ManagedTurnEvidence {
    let state = watch.state.borrow();
    let LedgerRowData::RunEnded {
        outcome,
        origin,
        error,
    } = &row.data
    else {
        return ManagedTurnEvidence::Unknown {
            reason: ManagedUnknownReason::CoreTerminal,
        };
    };
    if *origin == RunOrigin::Core
        && (*outcome != RunOutcome::Interrupted
            || state.stop_run.as_ref() != Some(&state.run)
            || state.uncertain)
    {
        return ManagedTurnEvidence::Unknown {
            reason: ManagedUnknownReason::CoreTerminal,
        };
    }
    if let Some(reason) = state.gap {
        return ManagedTurnEvidence::Unknown { reason };
    }
    if !state.pending_signals.is_empty() {
        return ManagedTurnEvidence::Unknown {
            reason: ManagedUnknownReason::PublicationGap,
        };
    }
    if let Some(reason) = state.signal_limit {
        return ManagedTurnEvidence::Unknown { reason };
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
            let Some(AgentFinalResponse::Text { text }) = final_response else {
                return ManagedTurnEvidence::MissingResponse;
            };
            if text.len() > MAX_AGENT_RESULT_BYTES {
                return ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::ResultTooLarge,
                };
            }
            let (Some(anchor), Some(chat)) = (state.anchor_ordinal, chat) else {
                return ManagedTurnEvidence::AgentText { text: text.clone() };
            };
            ManagedTurnEvidence::AgentSucceeded {
                text: text.clone(),
                checkpoint: ManagedCheckpoint {
                    source: watch.key.clone(),
                    transcript_view_id: view_id.to_owned(),
                    ordinal: row.ordinal,
                    anchor_ordinal: anchor,
                    agent_ownership_epoch: chat.agent_ownership_epoch.clone(),
                    route: Box::new(super::checkpoint_route(chat)),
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
