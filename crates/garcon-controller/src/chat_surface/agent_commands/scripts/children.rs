use std::{rc::Rc, sync::Arc, time::Duration};

use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_child_turn_replies::{ChildTurnTerminals, terminal_outcome},
    script_activities::ScriptActivityStore,
    script_invocations::{ScriptDisclosureGuard, ScriptHostRequest, ScriptInvocationOrigin},
};
use garcon_contract::{
    chat_id::ChatId,
    garcon_agent_result::{AgentChildInterruptionReason, AgentChildTerminalOutcome},
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_execution::{
    chat_execution_coordinator::ChatExecutionCoordinator,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlCheck,
    types::ServerControlInput,
};
use garcon_ledger::service::{TranscriptLedgerService, TranscriptNoticeInput};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::legacy::LegacyChild;
use super::{Scope, ScriptFollowUpSuppression, ScriptUsage, ScriptUsageKind};

mod binding;

use binding::TurnBinding;

const COLLECTION_TIMEOUT: Duration = Duration::from_secs(3600);

type LegacyNotice = (&'static str, String, TranscriptNoticeDetail, String);

pub(super) struct ChildReplies {
    scope: Rc<Scope>,
    ledger: Rc<TranscriptLedgerService>,
    coordinator: Rc<ChatExecutionCoordinator>,
    terminals: Rc<dyn ChildTurnTerminals>,
    activities: Rc<ScriptActivityStore>,
    admission: Arc<Semaphore>,
    stop: CancellationToken,
    tasks: TaskTracker,
    usage: Rc<ScriptUsage>,
}

impl ChildReplies {
    pub(super) fn new(
        scope: Rc<Scope>,
        ledger: Rc<TranscriptLedgerService>,
        coordinator: Rc<ChatExecutionCoordinator>,
        terminals: Rc<dyn ChildTurnTerminals>,
        activities: Rc<ScriptActivityStore>,
        usage: Rc<ScriptUsage>,
    ) -> Self {
        Self {
            scope,
            ledger,
            coordinator,
            terminals,
            activities,
            admission: Arc::new(Semaphore::new(128)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            usage,
        }
    }

    pub(super) fn reserve(&self) -> Option<OwnedSemaphorePermit> {
        self.admission.clone().try_acquire_owned().ok()
    }

    pub(super) fn watch(
        self: &Rc<Self>,
        request: &ScriptHostRequest<'_>,
        kind: LegacyChild,
        child: &ChatId,
        turn: &str,
        disclosure: ScriptDisclosureGuard,
        permit: OwnedSemaphorePermit,
    ) -> Option<Box<dyn FnOnce()>> {
        let origin = request.invocation.origin.clone();
        let signal = origin.reply_chain.lifetime().child_token();
        if signal.is_cancelled() {
            return None;
        }
        let binding = TurnBinding::capture(&self.scope, origin.ledger_key.chat_id(), child)?;
        let scope = self.scope.clone();
        let deleted = binding.watch_deletion(&scope.chats);
        let pending = self
            .terminals
            .wait_for_turn_terminal(child, turn, signal.clone());
        let owner = self.clone();
        let at = request.invocation.at.clone();
        let request_ordinal = request.invocation.ordinal;
        let legacy = request.legacy_child.cloned()?;
        let child = child.to_string();
        Some(Box::new(move || {
            let tasks = owner.tasks.clone();
            tasks.spawn_local(async move {
                let _permit = permit;
                let _cancel = signal.clone().drop_guard();
                let receipt = tokio::select! {
                    biased;
                    () = owner.stop.cancelled() => { owner.usage.suppressed(ScriptUsageKind::Legacy, ScriptFollowUpSuppression::Stale); return; },
                    () = signal.cancelled() => { owner.usage.suppressed(ScriptUsageKind::Legacy, ScriptFollowUpSuppression::Stale); return; },
                    () = origin.lifetime.cancelled() => { owner.usage.suppressed(ScriptUsageKind::Legacy, ScriptFollowUpSuppression::Stale); return; },
                    result = tokio::time::timeout(COLLECTION_TIMEOUT, pending) => {
                        result.ok().and_then(Result::ok).flatten()
                    }
                };
                owner.wait_for_scripts(&child, &origin).await;
                let outcome = terminal_outcome(receipt, child);
                let disclosure: ScriptDisclosureGuard = match &outcome {
                    AgentChildTerminalOutcome::Interrupted {
                        reason: AgentChildInterruptionReason::ChatDeleted, ..
                    } => Rc::new(move || disclosure() && deleted()),
                    _ => Rc::new(move || disclosure() && binding.is_current(&scope)),
                };
                let output = super::legacy::child_terminal(
                    kind,
                    origin.view_id.as_str(),
                    request_ordinal,
                    &outcome,
                    legacy,
                );
                owner
                    .deliver(origin, output, at, signal, disclosure)
                    .await;
            });
        }))
    }

    async fn deliver(
        &self,
        origin: ScriptInvocationOrigin,
        reply: Option<LegacyNotice>,
        at: String,
        signal: CancellationToken,
        disclosure: ScriptDisclosureGuard,
    ) {
        let chat = origin.ledger_key.chat_id();
        let suppress = |reason| self.usage.suppressed(ScriptUsageKind::Legacy, reason);
        let append = || {
            let Some((title, summary, detail, content)) = reply else {
                return Ok(None);
            };
            if self
                .ledger
                .append_notice(
                    chat,
                    &origin.view_id,
                    TranscriptNoticeInput {
                        title: Some(title),
                        content: &summary,
                        detail: Some(&detail),
                        at: None,
                    },
                )
                .is_err()
            {
                return Ok(None);
            }
            Ok(Some(content))
        };
        let current = || !self.stop.is_cancelled() && disclosure();
        let published = tokio::select! {
            biased;
            () = self.stop.cancelled() => Ok(None),
            result = self.scope.publish(&origin, &signal, current, append) => result,
        };
        let content = match published {
            Ok(Some(Some(content))) => content,
            Ok(Some(None)) => {
                suppress(ScriptFollowUpSuppression::Unavailable);
                return;
            }
            Ok(None) | Err(_) => {
                suppress(ScriptFollowUpSuppression::Stale);
                return;
            }
        };
        let guard = ScriptControlCheck::for_reply(
            origin.profile,
            origin.managed,
            origin.reply_chain.clone(),
            {
                let scope = self.scope.clone();
                let origin = origin.clone();
                move || disclosure() && scope.is_current(&origin)
            },
        );
        let input = ServerControlInput {
            content,
            transcript_view_id: origin.view_id.to_string(),
            created_at: at,
            receipt: None,
        };
        let reason = || LockAborted.into();
        let input_signal = ControlInputSignal {
            token: &signal,
            reason: &reason,
        };
        let delivered = if origin.managed {
            self.coordinator
                .queue_script_control_input(chat, input, guard, input_signal)
                .await
        } else {
            self.coordinator
                .deliver_script_control_input(chat, &origin.run_id, input, guard, input_signal)
                .await
        };
        if delivered.is_err() {
            suppress(ScriptFollowUpSuppression::Unavailable);
        }
    }

    async fn wait_for_scripts(&self, chat: &str, origin: &ScriptInvocationOrigin) {
        let idle = async {
            while self.activities.has_running_chat(chat) && self.scope.chats.has_chat(chat) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            biased;
            () = self.stop.cancelled() => {}
            () = origin.reply_chain.lifetime().cancelled() => {}
            () = origin.lifetime.cancelled() => {}
            _ = tokio::time::timeout(Duration::from_secs(30), idle) => {}
        }
    }

    pub(super) fn shutdown(&self) {
        self.stop.cancel();
        self.admission.close();
        self.tasks.close();
    }

    pub(super) async fn drain(&self) {
        self.tasks.wait().await;
    }
}
