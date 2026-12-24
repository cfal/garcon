use std::{rc::Rc, sync::Arc, time::Duration};

use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_child_turn_replies::{ChildTurnTerminals, terminal_outcome},
    script_activities::ScriptActivityStore,
    script_invocations::{ScriptDisclosureGuard, ScriptHostRequest, ScriptInvocationOrigin},
};
use garcon_contract::{
    chat_id::ChatId,
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
    garcon_agent_result::{AgentChildInterruptionReason, AgentChildTerminalOutcome},
    script::ScriptRowStyle,
    script_result::{
        ScriptChildKind, ScriptChildResult, ScriptResultStatus, ScriptUpdateKind,
        ScriptUpdateStored, parse_script_child_result_control,
    },
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_execution::{
    chat_execution_coordinator::ChatExecutionCoordinator, command_ledger::CommandLedger,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlCheck,
    types::ServerControlInput,
};
use garcon_ledger::{
    contracts::TranscriptViewId,
    service::{AppendChatRowInput, TranscriptLedgerService, TranscriptNoticeInput},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{Scope, ScriptFollowUpSuppression, ScriptUsage, ScriptUsageKind};

mod binding;
mod collection;

pub(super) use binding::TurnBinding;

const COLLECTION_TIMEOUT: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub(super) struct UpdateFacts {
    pub(super) kind: ScriptUpdateKind,
    pub(super) update_id: String,
    pub(super) status: ScriptResultStatus,
    pub(super) count: u32,
    pub(super) code: Option<String>,
}

pub(super) struct WatchRow {
    id: String,
    style: ScriptRowStyle,
    content: String,
}

type LegacyNotice = (&'static str, String, TranscriptNoticeDetail, String);

pub(super) enum ReplyContent {
    Notice(Box<LegacyNotice>),
    Update {
        content: String,
        update: UpdateFacts,
        row: Option<WatchRow>,
    },
}

type WatchRenderer =
    Rc<dyn Fn() -> Option<(String, UpdateFacts, Option<WatchRow>, ScriptDisclosureGuard)>>;

enum Reply {
    Fixed(Option<Box<ReplyContent>>),
    Watch(WatchRenderer),
}

fn append_watch_row(
    ledger: &TranscriptLedgerService,
    chat: &str,
    view_id: &TranscriptViewId,
    row: &WatchRow,
) {
    let _ = ledger.append_chat_row(
        chat,
        AppendChatRowInput {
            view_id,
            client_message_id: &format!("script-watch:{}", row.id),
            presentation: &row.style.presentation,
            format: CliRowFormat::Markdown,
            disclosure: if row.style.collapsed {
                CliBodyDisclosure::Collapsed
            } else {
                CliBodyDisclosure::Expanded
            },
            title: row.style.title.as_deref(),
            content: &row.content,
        },
    );
}

pub(super) struct ChildReplies {
    scope: Rc<Scope>,
    ledger: Rc<TranscriptLedgerService>,
    coordinator: Rc<ChatExecutionCoordinator>,
    pub(super) turns: Rc<CommandLedger>,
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
        turns: Rc<CommandLedger>,
        terminals: Rc<dyn ChildTurnTerminals>,
        activities: Rc<ScriptActivityStore>,
        usage: Rc<ScriptUsage>,
    ) -> Self {
        Self {
            scope,
            ledger,
            coordinator,
            turns,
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
        let invocation_id = request.invocation.invocation_id.clone();
        let request_ordinal = request.invocation.ordinal;
        let legacy = request.legacy_child.cloned();
        let (child, turn, index) = (child.to_string(), turn.to_owned(), request.index);
        Some(Box::new(move || {
            let tasks = owner.tasks.clone();
            tasks.spawn_local(async move {
                let _permit = permit;
                let _cancel = signal.clone().drop_guard();
                let usage_kind = ScriptUsageKind::from_legacy(origin.legacy);
                let receipt = tokio::select! {
                    biased;
                    () = owner.stop.cancelled() => { owner.usage.suppressed(usage_kind, ScriptFollowUpSuppression::Stale); return; },
                    () = signal.cancelled() => { owner.usage.suppressed(usage_kind, ScriptFollowUpSuppression::Stale); return; },
                    () = origin.lifetime.cancelled() => { owner.usage.suppressed(usage_kind, ScriptFollowUpSuppression::Stale); return; },
                    result = tokio::time::timeout(COLLECTION_TIMEOUT, pending) => {
                        result.ok().and_then(Result::ok).flatten()
                    }
                };
                owner.wait_for_scripts(&child, &origin).await;
                let result = ScriptChildResult {
                    request_view_id: origin.view_id.to_string(),
                    request_ordinal,
                    call_index: index,
                    kind,
                    turn_id: turn,
                    reference,
                    outcome: terminal_outcome(receipt, child),
                };
                let disclosure: ScriptDisclosureGuard = match &result.outcome {
                    AgentChildTerminalOutcome::Interrupted {
                        reason: AgentChildInterruptionReason::ChatDeleted, ..
                    } => Rc::new(move || disclosure() && deleted()),
                    _ => Rc::new(move || disclosure() && binding.is_current(&scope)),
                };
                let output = match legacy {
                    Some(legacy) => super::legacy::child_terminal(&result, legacy)
                        .map(|notice| Box::new(ReplyContent::Notice(Box::new(notice)))),
                    None => result.to_control_input().and_then(|content| {
                        let control = parse_script_child_result_control(&content)?;
                        Some(Box::new(ReplyContent::Update {
                            content,
                            update: UpdateFacts {
                                kind: ScriptUpdateKind::Child,
                                update_id: format!("child:{index}"),
                                status: control.status,
                                count: control.count,
                                code: control.code,
                            },
                            row: None,
                        }))
                    }),
                };
                owner
                    .deliver(
                        origin,
                        invocation_id,
                        request_ordinal,
                        Reply::Fixed(output),
                        at,
                        signal,
                        disclosure,
                    )
                    .await;
            });
        }))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "completion delivers one child or watch reply bound to its invocation"
    )]
    async fn deliver(
        &self,
        origin: ScriptInvocationOrigin,
        invocation_id: String,
        request_ordinal: u64,
        reply: Reply,
        at: String,
        signal: CancellationToken,
        disclosure: ScriptDisclosureGuard,
    ) {
        let chat = origin.ledger_key.chat_id();
        let suppress = |reason| {
            self.usage
                .suppressed(ScriptUsageKind::from_legacy(origin.legacy), reason)
        };
        let append = || {
            let (output, watch) = match reply {
                Reply::Fixed(output) => (output.map(|reply| *reply), None),
                Reply::Watch(render) => match render() {
                    Some((content, update, row, _)) => (
                        Some(ReplyContent::Update {
                            content,
                            update,
                            row,
                        }),
                        Some(render),
                    ),
                    None => (None, None),
                },
            };
            let Some(output) = output else {
                return Ok(None);
            };
            let content = match output {
                ReplyContent::Notice(notice) => {
                    let (title, summary, detail, content) = *notice;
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
                    content
                }
                ReplyContent::Update {
                    content,
                    update,
                    row,
                } => {
                    let stored = ScriptUpdateStored {
                        invocation_id: Some(invocation_id),
                        request_view_id: origin.view_id.to_string(),
                        request_ordinal,
                        update_id: update.update_id,
                        kind: update.kind,
                        status: update.status,
                        count: update.count,
                        code: update.code,
                        native_result_input: false,
                    };
                    if self
                        .ledger
                        .append_script_update(chat, &origin.view_id, &stored)
                        .is_err()
                    {
                        return Ok(None);
                    }
                    if let Some(row) = row {
                        append_watch_row(&self.ledger, chat, &origin.view_id, &row);
                    }
                    content
                }
            };
            Ok(Some((content, watch)))
        };
        let current = || !self.stop.is_cancelled() && disclosure();
        let published = tokio::select! {
            biased;
            () = self.stop.cancelled() => Ok(None),
            result = self.scope.publish(&origin, &signal, current, append) => result,
        };
        let (content, watch) = match published {
            Ok(Some(Some(reply))) => reply,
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
        let delivered = if origin.managed && watch.is_none() {
            self.coordinator
                .queue_script_control_input(chat, input, guard, input_signal)
                .await
        } else {
            let guard = match watch {
                Some(render) => guard.with_reply_refresh(move || {
                    let (content, .., current) = render()?;
                    Some((content, current))
                }),
                None => guard,
            };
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
            while self.activities.has_chat(chat) && self.scope.chats.has_chat(chat) {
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
