use std::{collections::BTreeMap, error::Error, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{
    interactive_deadline::interactive_deadline,
    keyed_lock::{KeyedLock, LockAborted},
};
use garcon_contract::{
    chat_id::ChatId,
    garcon_commands::{INTER_AGENT_MESSAGE_NOTICE_TITLE, garcon_message_content},
    transcript_notice_details::{
        InterAgentMessageFailureReason as Failure, InterAgentMessageResult as DeliveryResult,
        TranscriptNoticeDetail,
    },
};
use garcon_interface::domain_error::as_domain_error;
use garcon_ledger::{
    adoption::TranscriptAdoptionService,
    contracts::TranscriptViewId,
    sqlite_operations::LedgerResult,
    store::{LedgerKey, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use tokio_util::sync::CancellationToken;

use crate::agent_command_replies::{
    AgentCommandNotice, AgentCommandNotices, ServerControlDisposition, ServerControlInput,
    ServerControlReceipt, original_chat, pin_captured_chat,
};

#[derive(Clone)]
pub struct WorkflowMessageCheck {
    chat_id: ChatId,
    view_id: TranscriptViewId,
    check: Rc<dyn Fn() -> bool>,
    fence_wait: Option<WorkflowFenceWait>,
}

pub type WorkflowFenceWait = Rc<dyn Fn() -> Option<LocalBoxFuture<'static, ()>>>;

impl WorkflowMessageCheck {
    pub fn new(
        chat_id: ChatId,
        view_id: TranscriptViewId,
        check: impl Fn() -> bool + 'static,
    ) -> Self {
        Self {
            chat_id,
            view_id,
            check: Rc::new(check),
            fence_wait: None,
        }
    }

    pub fn allows(&self, chat: &str, view: &TranscriptViewId) -> bool {
        self.chat_id.as_str() == chat && self.view_id == *view && (self.check)()
    }

    pub fn with_fence_wait(mut self, wait: WorkflowFenceWait) -> Self {
        self.fence_wait = Some(wait);
        self
    }

    pub fn fence_wait(&self) -> Option<WorkflowFenceWait> {
        self.fence_wait.clone()
    }
}

pub struct CheckedMessageGuards {
    pub admission: Rc<dyn Fn() -> bool>,
    pub workflow: Option<WorkflowMessageCheck>,
}

#[async_trait(?Send)]
pub trait InterAgentMessageExecution {
    async fn offer_checked_message(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
        deadline: f64,
        guards: CheckedMessageGuards,
    ) -> LedgerResult<ServerControlDisposition>;
}

#[async_trait(?Send)]
pub trait InterAgentMessageAdoption {
    async fn ensure(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) -> LedgerResult<TranscriptViewId>;
}

#[async_trait(?Send)]
impl InterAgentMessageAdoption for TranscriptAdoptionService {
    async fn ensure(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) -> LedgerResult<TranscriptViewId> {
        let signal = Some(TranscriptReadSignal::new(signal));
        let captured;
        let key = match key {
            Some(key) => key,
            None => {
                captured = self.capture_chat_key(chat_id)?;
                &captured
            }
        };
        Ok(TranscriptViewAdoption::ensure(self, key, signal)
            .await?
            .view_id)
    }
}

pub struct InterAgentMessageControllerOptions {
    pub adoption: Rc<dyn InterAgentMessageAdoption>,
    pub execution: Rc<dyn InterAgentMessageExecution>,
    pub notices: Rc<dyn AgentCommandNotices>,
    pub chat_mutation_lock: Rc<KeyedLock>,
}

pub struct InterAgentMessageController {
    options: InterAgentMessageControllerOptions,
    deliveries: KeyedLock,
}

#[derive(Clone, Copy)]
pub enum CheckedMessageOrigin<'a> {
    Chat {
        chat_id: &'a ChatId,
        hide_sender: bool,
    },
    Workflow {
        run_id: &'a str,
        guards: &'a BTreeMap<ChatId, WorkflowMessageCheck>,
    },
}

pub struct CheckedMessage<'a> {
    pub origin: CheckedMessageOrigin<'a>,
    pub recipients: &'a [ChatId],
    pub body: &'a str,
    pub at: &'a str,
}

impl InterAgentMessageController {
    pub fn new(options: InterAgentMessageControllerOptions) -> Rc<Self> {
        Rc::new(Self {
            options,
            deliveries: KeyedLock::new(),
        })
    }

    pub async fn send_checked(
        &self,
        input: CheckedMessage<'_>,
        signal: &CancellationToken,
        check: Rc<dyn Fn() -> bool>,
    ) -> LedgerResult<Vec<DeliveryResult>> {
        use garcon_contract::garcon_commands::{
            GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS,
        };
        let mut unique = std::collections::HashSet::new();
        if input.body.is_empty()
            || input.body.len() > GARCON_MESSAGE_BODY_MAX_BYTES
            || input.recipients.is_empty()
            || input.recipients.len() > MAX_GARCON_MESSAGE_RECIPIENTS
            || !input.recipients.iter().all(|id| unique.insert(id))
        {
            return Err("Invalid inter-agent message".into());
        }
        let (content, receipt) = match input.origin {
            CheckedMessageOrigin::Chat {
                chat_id,
                hide_sender,
            } => {
                let from = (!hide_sender).then_some(chat_id);
                (
                    garcon_message_content(from, input.body),
                    received_message_notice(from, input.body),
                )
            }
            CheckedMessageOrigin::Workflow { run_id, .. } => {
                if !garcon_contract::workflows::is_workflow_run_id(run_id) {
                    return Err("Invalid workflow run identity".into());
                }
                let attributed = format!("Workflow run {run_id}:\n\n{}", input.body);
                (
                    garcon_message_content(None, &attributed),
                    ServerControlReceipt {
                        title: format!("Message from workflow {run_id}"),
                        content: input.body.to_owned(),
                        detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
                            from_chat_id: None,
                        }),
                    },
                )
            }
        };
        let mut receipts = Vec::with_capacity(input.recipients.len());
        let keys: Vec<_> = input
            .recipients
            .iter()
            .map(|target| self.options.notices.capture_chat_key(target.as_str()))
            .collect();
        let mut delivery_unknown = false;
        for (target, key) in input.recipients.iter().zip(keys) {
            let failed = |reason| DeliveryResult::Failed {
                chat_id: target.clone(),
                reason,
            };
            if delivery_unknown {
                receipts.push(failed(Failure::NotAttempted));
                continue;
            }
            if matches!(input.origin, CheckedMessageOrigin::Chat { chat_id, .. } if chat_id == target)
            {
                receipts.push(failed(Failure::SelfSend));
                continue;
            }
            if signal.is_cancelled() || !check() {
                receipts.push(failed(Failure::TargetUnavailable));
                continue;
            }
            let Ok(Some(key)) = key else {
                receipts.push(failed(Failure::TargetNotFound));
                continue;
            };
            let workflow = match input.origin {
                CheckedMessageOrigin::Chat { .. } => None,
                CheckedMessageOrigin::Workflow { guards, .. } => {
                    let Some(guard) = guards.get(target) else {
                        receipts.push(failed(Failure::TargetUnavailable));
                        continue;
                    };
                    Some(guard.clone())
                }
            };
            let result = self
                .send_checked_to_target(
                    target,
                    &key,
                    &content,
                    input.at,
                    &receipt,
                    signal,
                    CheckedMessageGuards {
                        admission: check.clone(),
                        workflow,
                    },
                )
                .await;
            receipts.push(match result {
                Ok(result) => result,
                Err(error) => {
                    let reason = classify_delivery_failure(error.as_ref());
                    delivery_unknown = reason == Failure::DeliveryUnknown;
                    failed(reason)
                }
            });
        }
        Ok(receipts)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "target delivery uses the captured key, frozen body and one cancellation/authority pair"
    )]
    async fn send_checked_to_target(
        &self,
        target: &ChatId,
        key: &LedgerKey,
        content: &str,
        at: &str,
        receipt: &ServerControlReceipt,
        signal: &CancellationToken,
        guards: CheckedMessageGuards,
    ) -> LedgerResult<DeliveryResult> {
        let deadline = interactive_deadline();
        self.deliveries
            .run_exclusive(
                target.as_str(),
                || async {
                    let view = match &guards.workflow {
                        Some(guard) => guard.view_id.clone(),
                        None => {
                            self.options
                                .adoption
                                .ensure(target.as_str(), Some(key), signal)
                                .await?
                        }
                    };
                    self.options
                        .chat_mutation_lock
                        .run_exclusive(
                            &format!("chat:{target}"),
                            || async {
                                check_signal(signal)?;
                                let Some(_pin) =
                                    pin_captured_chat(self.options.notices.as_ref(), Some(key))
                                        .await?
                                else {
                                    return Err(LockAborted.into());
                                };
                                let guard: Rc<dyn Fn() -> bool> = Rc::new({
                                    let key = key.clone();
                                    let view = view.clone();
                                    let signal = signal.clone();
                                    let target = target.clone();
                                    let check = guards.admission.clone();
                                    let notices = self.options.notices.clone();
                                    move || {
                                        !signal.is_cancelled()
                                            && check()
                                            && original_chat(
                                                notices.as_ref(),
                                                target.as_str(),
                                                Some(&key),
                                            )
                                            .unwrap_or(false)
                                            && notices
                                                .existing_current_view(target.as_str())
                                                .ok()
                                                .flatten()
                                                .as_ref()
                                                == Some(&view)
                                    }
                                });
                                if !guard() {
                                    return Err(LockAborted.into());
                                }
                                let message = ServerControlInput {
                                    content: content.to_owned(),
                                    transcript_view_id: view.clone(),
                                    created_at: at.into(),
                                    receipt: Some(receipt.clone()),
                                };
                                let disposition = self
                                    .options
                                    .execution
                                    .offer_checked_message(
                                        target.as_str(),
                                        message,
                                        signal,
                                        deadline,
                                        CheckedMessageGuards {
                                            admission: guard,
                                            workflow: guards.workflow,
                                        },
                                    )
                                    .await?;
                                if disposition == ServerControlDisposition::Delivered {
                                    let _ = self.options.notices.append_notice(
                                        target.as_str(),
                                        &view,
                                        AgentCommandNotice {
                                            title: receipt.title.clone(),
                                            content: receipt.content.clone(),
                                            detail: *receipt.detail.clone(),
                                            at: Some(at.to_owned()),
                                        },
                                    );
                                }
                                Ok::<_, Box<dyn Error>>(match disposition {
                                    ServerControlDisposition::Delivered => {
                                        DeliveryResult::Delivered {
                                            chat_id: target.clone(),
                                        }
                                    }
                                    ServerControlDisposition::Queued => DeliveryResult::Queued {
                                        chat_id: target.clone(),
                                    },
                                })
                            },
                            Some(signal),
                        )
                        .await?
                },
                Some(signal),
            )
            .await?
    }
}

fn check_signal(signal: &CancellationToken) -> Result<(), LockAborted> {
    if signal.is_cancelled() {
        Err(LockAborted)
    } else {
        Ok(())
    }
}

fn received_message_notice(from: Option<&ChatId>, body: &str) -> ServerControlReceipt {
    ServerControlReceipt {
        title: from.map_or_else(
            || INTER_AGENT_MESSAGE_NOTICE_TITLE.to_owned(),
            |id| format!("Message from chat {id}"),
        ),
        content: body.to_owned(),
        detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
            from_chat_id: from.cloned(),
        }),
    }
}

fn classify_delivery_failure(error: &(dyn Error + 'static)) -> Failure {
    let Some(error) = as_domain_error(error) else {
        return Failure::DeliveryFailed;
    };
    match error.code.as_str() {
        "SESSION_NOT_FOUND" | "CHAT_DELETED" => Failure::TargetNotFound,
        "CONTROL_INPUT_QUEUE_FULL" => Failure::QueueFull,
        "STEER_PROVIDER_REJECTED" => Failure::ProviderRejected,
        "STEER_OUTCOME_UNKNOWN" => Failure::DeliveryUnknown,
        "SERVER_SHUTTING_DOWN" => Failure::ServerShuttingDown,
        "SESSION_BUSY"
        | "PROJECT_UNAVAILABLE"
        | "STALE_TRANSCRIPT_VIEW"
        | "TRANSCRIPT_UNAVAILABLE"
        | "TRANSCRIPT_DEFERRED"
        | "OWNERSHIP_TRANSFER_PENDING" => Failure::TargetUnavailable,
        _ => Failure::DeliveryFailed,
    }
}

#[cfg(test)]
mod tests;
