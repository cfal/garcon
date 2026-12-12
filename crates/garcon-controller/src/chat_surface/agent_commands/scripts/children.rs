use std::{rc::Rc, sync::Arc, time::Duration};

use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_child_turn_replies::{ChildTurnTerminals, terminal_outcome},
    script_invocations::{ScriptDisclosureGuard, ScriptHostRequest, ScriptInvocationOrigin},
};
use garcon_contract::{
    chat_id::ChatId,
    script_result::{ScriptChildKind, ScriptChildResult, parse_script_child_result_notice},
};
use garcon_execution::{
    chat_execution_coordinator::ChatExecutionCoordinator,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlGuard,
    types::ServerControlInput,
};
use garcon_ledger::service::{TranscriptLedgerService, TranscriptNoticeInput};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{ReplyChains, Scope, reserve_reply};

pub(super) struct ChildReplies {
    scope: Rc<Scope>,
    ledger: Rc<TranscriptLedgerService>,
    coordinator: Rc<ChatExecutionCoordinator>,
    turns: Rc<dyn ChildTurnTerminals>,
    chains: ReplyChains,
    admission: Arc<Semaphore>,
    stop: CancellationToken,
    tasks: TaskTracker,
}

impl ChildReplies {
    pub(super) fn new(
        scope: Rc<Scope>,
        ledger: Rc<TranscriptLedgerService>,
        coordinator: Rc<ChatExecutionCoordinator>,
        turns: Rc<dyn ChildTurnTerminals>,
        chains: ReplyChains,
    ) -> Self {
        Self {
            scope,
            ledger,
            coordinator,
            turns,
            chains,
            admission: Arc::new(Semaphore::new(128)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }
    }

    pub(super) fn reserve(&self) -> Option<OwnedSemaphorePermit> {
        self.admission.clone().try_acquire_owned().ok()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "completion binds one child turn and one originating script call"
    )]
    pub(super) fn watch(
        self: &Rc<Self>,
        request: &ScriptHostRequest<'_>,
        kind: ScriptChildKind,
        child: &ChatId,
        turn: &str,
        reference: Option<String>,
        disclosure: ScriptDisclosureGuard,
        permit: OwnedSemaphorePermit,
    ) -> Option<Box<dyn FnOnce()>> {
        let origin = request.invocation.origin.clone();
        let chain = reserve_reply(&self.chains, origin.ledger_key.chat_id(), false)?;
        let signal = chain.child_token();
        let pending = self
            .turns
            .wait_for_turn_terminal(child, turn, signal.clone());
        let owner = self.clone();
        let at = request.invocation.at.clone();
        let (child, turn, ordinal, index) = (
            child.to_string(),
            turn.to_owned(),
            request.invocation.ordinal,
            request.index,
        );
        Some(Box::new(move || {
            let tasks = owner.tasks.clone();
            tasks.spawn_local(async move {
                let _permit = permit;
                let _cancel = signal.clone().drop_guard();
                let receipt = tokio::select! {
                    biased;
                    () = owner.stop.cancelled() => return,
                    () = signal.cancelled() => return,
                    () = origin.lifetime.cancelled() => return,
                    result = tokio::time::timeout(Duration::from_secs(300), pending) => {
                        result.ok().and_then(Result::ok).flatten()
                    }
                };
                let result = ScriptChildResult {
                    request_view_id: origin.view_id.to_string(),
                    request_ordinal: ordinal,
                    call_index: index,
                    kind,
                    turn_id: turn,
                    reference,
                    outcome: terminal_outcome(receipt, child),
                };
                owner.deliver(origin, result, at, signal, disclosure).await;
            });
        }))
    }

    async fn deliver(
        &self,
        origin: ScriptInvocationOrigin,
        result: ScriptChildResult,
        at: String,
        signal: CancellationToken,
        disclosure: ScriptDisclosureGuard,
    ) {
        let chat = origin.ledger_key.chat_id();
        let current = || !signal.is_cancelled() && disclosure() && self.scope.is_current(&origin);
        if !current() {
            return;
        }
        let Some(content) = result.to_control_input() else {
            return;
        };
        let Some((summary, detail)) = parse_script_child_result_notice(&content) else {
            return;
        };
        let Ok(Some(pin)) = self
            .scope
            .store
            .probe_existing_pinned(&origin.ledger_key)
            .await
        else {
            return;
        };
        if !current() {
            return;
        }
        if self
            .ledger
            .append_notice(
                chat,
                &origin.view_id,
                TranscriptNoticeInput {
                    title: Some("Garcon Script child"),
                    content: &summary,
                    detail: Some(&detail),
                    at: None,
                },
            )
            .is_err()
        {
            return;
        }
        drop(pin);
        let Some(chain) = reserve_reply(&self.chains, chat, true) else {
            return;
        };
        let guard = ScriptControlGuard::from_turn(origin.profile, origin.managed, {
            let scope = self.scope.clone();
            let origin = origin.clone();
            move || !chain.is_cancelled() && disclosure() && scope.is_current(&origin)
        });
        let _ = self
            .coordinator
            .queue_script_control_input(
                chat,
                ServerControlInput {
                    content,
                    transcript_view_id: origin.view_id.to_string(),
                    created_at: at,
                    receipt: None,
                },
                guard,
                ControlInputSignal {
                    token: &signal,
                    reason: &|| LockAborted.into(),
                },
            )
            .await;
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
