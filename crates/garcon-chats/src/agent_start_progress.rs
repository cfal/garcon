use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
};

use garcon_base::{
    errors::ErrorInput,
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_contract::{
    agent_start_progress::{
        AGENT_START_PROGRESS_CONTENT, AgentStartProgressNoticeDetail, AgentStartProgressNoticeKind,
        AgentStartProgressPhase,
    },
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{diagnostics::error_metadata, domain_error::as_domain_error};
use garcon_ledger::{
    contracts::{LedgerRowData, RunOutcome, TranscriptViewId},
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
    store::LedgerPin,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::agent_command_replies::{AgentCommandNotice, AgentCommandNotices};
use crate::diagnostics::chat_error_input;

pub struct AgentStartProgress {
    notices: Rc<dyn AgentCommandNotices>,
    chat_id: String,
    turn_id: String,
    view_id: TranscriptViewId,
    last_phase: Cell<Option<AgentStartProgressPhase>>,
    signal: CancellationToken,
    done: CancellationToken,
    terminal_committed_before_abort: Cell<bool>,
    tasks: TaskTracker,
    subscriptions: RefCell<Option<[Subscription; 2]>>,
    pin: RefCell<Option<LedgerPin>>,
}

impl AgentStartProgress {
    pub fn new(
        notices: Rc<dyn AgentCommandNotices>,
        ledger: &TranscriptLedgerService,
        chat_id: &str,
        turn_id: &str,
        signal: CancellationToken,
        tasks: TaskTracker,
    ) -> ExecutorResult<Rc<Self>> {
        let pin = ledger.pin_installed(&ledger.capture_chat_key(chat_id)?)?;
        let view_id = notices
            .existing_current_view(chat_id)?
            .ok_or("Accepted child has no transcript view")?;
        let progress = Rc::new(Self {
            notices,
            chat_id: chat_id.to_owned(),
            turn_id: turn_id.to_owned(),
            view_id,
            last_phase: Cell::new(None),
            signal,
            done: CancellationToken::new(),
            terminal_committed_before_abort: Cell::new(false),
            tasks,
            subscriptions: RefCell::default(),
            pin: RefCell::new(Some(pin)),
        });
        let weak = Rc::downgrade(&progress);
        let subscription = ledger.subscribe(Rc::new(move |event| {
            if let Some(progress) = weak.upgrade() {
                progress.on_commit(&event);
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        let weak = Rc::downgrade(&progress);
        let terminal = ledger.subscribe_run_ended_committed(Rc::new(move |run| {
            if let Some(progress) = weak.upgrade()
                && progress.chat_id == run.chat_id
                && progress.turn_id == run.run_id
                && !progress.signal.is_cancelled()
            {
                progress.terminal_committed_before_abort.set(true);
            }
            Ok(())
        }));
        progress
            .subscriptions
            .replace(Some([subscription, terminal]));
        if !progress.signal.is_cancelled() {
            let weak = Rc::downgrade(&progress);
            let done = progress.done.clone();
            let signal = progress.signal.clone();
            progress.tasks.spawn_local(async move {
                tokio::select! {
                    biased;
                    () = done.cancelled() => {},
                    () = signal.cancelled() => if let Some(progress) = weak.upgrade() {
                        progress.finish_abort(None);
                    },
                }
            });
        }
        Ok(progress)
    }

    pub fn report(
        &self,
        phase: AgentStartProgressPhase,
        explanation: Option<&str>,
    ) -> ExecutorResult<()> {
        use AgentStartProgressPhase::*;
        if self.done.is_cancelled()
            || self.last_phase.get() == Some(phase)
            || (self.signal.is_cancelled() && !matches!(phase, Failed | Interrupted))
        {
            return Ok(());
        }
        if self.notices.existing_current_view(&self.chat_id)?.as_ref() != Some(&self.view_id) {
            return Ok(());
        }
        let content = AGENT_START_PROGRESS_CONTENT
            .iter()
            .find(|(candidate, _)| *candidate == phase)
            .expect("progress phase has content")
            .1;
        let content = explanation
            .filter(|explanation| !explanation.is_empty())
            .map_or_else(
                || content.to_owned(),
                |explanation| format!("{content} {explanation}"),
            );
        self.notices.append_notice(
            &self.chat_id,
            &self.view_id,
            AgentCommandNotice {
                title: "Agent startup".to_owned(),
                content,
                at: None,
                detail: TranscriptNoticeDetail::AgentStartProgress(
                    AgentStartProgressNoticeDetail {
                        kind: AgentStartProgressNoticeKind::AgentStartProgress,
                        phase,
                    },
                ),
            },
        )?;
        self.last_phase.set(Some(phase));
        if matches!(phase, Started | Failed | Interrupted) {
            self.dispose();
        }
        Ok(())
    }

    pub fn view_id(&self) -> &TranscriptViewId {
        &self.view_id
    }

    pub fn fail(self: &Rc<Self>, error: &(dyn Error + 'static)) {
        let explanation = as_domain_error(error).map(|error| error.message.as_str());
        if self.signal.is_cancelled() {
            let progress = self.clone();
            let explanation = explanation.map(str::to_owned);
            self.tasks.spawn_local(async move {
                progress.finish_abort(explanation.as_deref());
            });
        } else {
            self.finish_failure(AgentStartProgressPhase::Failed, explanation);
        }
    }

    fn finish_abort(&self, explanation: Option<&str>) {
        if !self.terminal_committed_before_abort.get() {
            self.finish_failure(AgentStartProgressPhase::Interrupted, explanation);
        }
    }

    fn finish_failure(&self, phase: AgentStartProgressPhase, explanation: Option<&str>) {
        if let Err(error) = self.report(phase, explanation) {
            let name = match chat_error_input(error.as_ref()) {
                ErrorInput::Diagnostic(diagnostic) => diagnostic.diagnostic_metadata().name,
                _ => error_metadata(error.as_ref()).name,
            };
            create_logger("agent-start-progress").warn(&format!(
                "Startup outcome notice could not be recorded: chatId={} errorType={name}",
                self.chat_id
            ));
        }
        self.dispose();
    }

    fn on_commit(&self, event: &TranscriptCommitEvent) {
        match event {
            TranscriptCommitEvent::ViewReplaced {
                chat_id,
                previous_view_id,
                ..
            } if chat_id == &self.chat_id && previous_view_id == &self.view_id => self.dispose(),
            TranscriptCommitEvent::RunEnded {
                chat_id,
                view_id,
                run_id,
                row,
                ..
            } if chat_id == &self.chat_id
                && view_id == &self.view_id
                && run_id == &self.turn_id =>
            {
                if self.signal.is_cancelled() && !self.terminal_committed_before_abort.get() {
                    self.finish_abort(None);
                    return;
                }
                match row.data {
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Failed,
                        ..
                    } => self.finish_failure(AgentStartProgressPhase::Failed, None),
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Interrupted,
                        ..
                    } => self.finish_failure(AgentStartProgressPhase::Interrupted, None),
                    _ => self.dispose(),
                }
            }
            _ => {}
        }
    }

    pub fn dispose(&self) {
        self.done.cancel();
        drop(self.subscriptions.take());
        drop(self.pin.take());
    }
}

impl Drop for AgentStartProgress {
    fn drop(&mut self) {
        self.dispose();
    }
}
