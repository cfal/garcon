use std::{cell::RefCell, collections::BTreeMap, error::Error, future::Future, rc::Rc};

use async_trait::async_trait;
use futures::{FutureExt, future::LocalBoxFuture, future::join_all};
use garcon_base::{
    event_loop::microtask_hop,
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
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    adoption::TranscriptAdoptionService,
    contracts::TranscriptViewId,
    store::{LedgerKey, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use indexmap::IndexMap;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::agent_command_replies::{
    AgentCommandNotice, AgentCommandNotices, ServerControlDisposition, ServerControlInput,
    ServerControlReceipt, original_chat, pin_captured_chat,
};

pub struct InterAgentMessageRequest {
    pub source_chat_id: String,
    pub source_view_id: TranscriptViewId,
    pub request_at: String,
    pub recipients: Vec<ChatId>,
    pub hide_sender: bool,
    pub body: String,
}

pub enum InterAgentControlOffer {
    Delivered,
    Queued,
    AfterTurn(LocalBoxFuture<'static, ExecutorResult<()>>),
}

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
    async fn offer_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
        deadline: f64,
    ) -> ExecutorResult<InterAgentControlOffer>;
    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<()>;

    async fn offer_checked_message(
        &self,
        _chat_id: &str,
        _input: ServerControlInput,
        _signal: &CancellationToken,
        _deadline: f64,
        _guards: CheckedMessageGuards,
    ) -> ExecutorResult<ServerControlDisposition> {
        Err(LockAborted.into())
    }
}

#[async_trait(?Send)]
pub trait InterAgentMessageAdoption {
    async fn ensure(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptViewId>;
}

#[async_trait(?Send)]
impl InterAgentMessageAdoption for TranscriptAdoptionService {
    async fn ensure(
        &self,
        chat_id: &str,
        key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptViewId> {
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

pub struct InterAgentMessageErrorContext<'a> {
    pub source_chat_id: &'a str,
    pub target_chat_id: Option<&'a ChatId>,
    pub phase: &'static str,
}

pub(crate) type OnDisposition = dyn Fn(&str, &DeliveryResult);
pub(crate) type OnRoutingError = dyn Fn(&(dyn Error + 'static), InterAgentMessageErrorContext<'_>);

pub struct InterAgentMessageControllerOptions {
    pub chat_exists: Rc<dyn Fn(&str) -> bool>,
    pub adoption: Rc<dyn InterAgentMessageAdoption>,
    pub execution: Rc<dyn InterAgentMessageExecution>,
    pub notices: Rc<dyn AgentCommandNotices>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub is_enabled: Rc<dyn Fn() -> bool>,
    pub on_disposition: Option<Rc<OnDisposition>>,
    pub on_error: Option<Rc<OnRoutingError>>,
    pub tasks: TaskTracker,
}

pub struct InterAgentMessageController {
    options: InterAgentMessageControllerOptions,
    attempts: RefCell<IndexMap<String, Vec<Rc<CancellationToken>>>>,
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
            attempts: RefCell::default(),
            deliveries: KeyedLock::new(),
        })
    }

    pub fn request(self: &Rc<Self>, input: InterAgentMessageRequest) {
        let source_key = match self.options.notices.capture_chat_key(&input.source_chat_id) {
            Ok(key) => key,
            Err(error) => {
                let error: Box<dyn Error> = error.into();
                self.report(error.as_ref(), &input, None, "source-admission");
                return;
            }
        };
        let attempt = Rc::new(CancellationToken::new());
        self.attempts
            .borrow_mut()
            .entry(input.source_chat_id.clone())
            .or_default()
            .push(attempt.clone());
        let controller = self.clone();
        let mut delivery = Box::pin(async move {
            controller
                .deliver(&input, source_key.as_ref(), &attempt)
                .await;
            let mut by_chat = controller.attempts.borrow_mut();
            if let Some(attempts) = by_chat.get_mut(&input.source_chat_id) {
                attempts.retain(|other| !Rc::ptr_eq(other, &attempt));
                if attempts.is_empty() {
                    by_chat.shift_remove(&input.source_chat_id);
                }
            }
        });
        if delivery.as_mut().now_or_never().is_none() {
            self.options.tasks.spawn_local(delivery);
        }
    }

    pub async fn send_checked(
        &self,
        input: CheckedMessage<'_>,
        signal: &CancellationToken,
        check: Rc<dyn Fn() -> bool>,
    ) -> ExecutorResult<Vec<DeliveryResult>> {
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
    ) -> ExecutorResult<DeliveryResult> {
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

    pub fn discard_source(&self, chat_id: &str) {
        if let Some(attempts) = self.attempts.borrow_mut().shift_remove(chat_id) {
            for attempt in attempts {
                attempt.cancel();
            }
        }
    }

    pub(crate) fn shutdown(&self) {
        for (_, attempts) in std::mem::take(&mut *self.attempts.borrow_mut()) {
            for attempt in attempts {
                attempt.cancel();
            }
        }
    }

    async fn deliver(
        &self,
        input: &InterAgentMessageRequest,
        source_key: Option<&LedgerKey>,
        signal: &CancellationToken,
    ) {
        let results = if !(self.options.is_enabled)() {
            failed_recipients(input, Failure::Disabled)
        } else {
            match ChatId::parse_str(&input.source_chat_id) {
                Ok(source) => {
                    let settled = join_all(
                        input
                            .recipients
                            .iter()
                            .map(|target| self.deliver_to_target(input, &source, target, signal)),
                    )
                    .await;
                    microtask_hop().await;
                    if signal.is_cancelled() {
                        return;
                    }
                    settled
                        .into_iter()
                        .zip(&input.recipients)
                        .map(|(result, target)| match result {
                            Ok(result) => result,
                            Err(error) => {
                                self.report(error.as_ref(), input, Some(target), "target-delivery");
                                self.failed(input, target, Failure::DeliveryFailed)
                            }
                        })
                        .collect()
                }
                Err(error) => {
                    self.report(&error, input, None, "source-validation");
                    failed_recipients(input, Failure::DeliveryFailed)
                }
            }
        };
        let outcome = async {
            if signal.is_cancelled() {
                return Ok(());
            }
            let notices = self.options.notices.as_ref();
            let Some(_pin) = pin_captured_chat(notices, source_key).await? else {
                return Ok(());
            };
            if signal.is_cancelled()
                || (source_key.is_some()
                    && (!original_chat(notices, &input.source_chat_id, source_key)?
                        || notices
                            .existing_current_view(&input.source_chat_id)?
                            .as_ref()
                            != Some(&input.source_view_id)))
            {
                return Ok(());
            }
            notices.append_notice(
                &input.source_chat_id,
                &input.source_view_id,
                AgentCommandNotice {
                    title: INTER_AGENT_MESSAGE_NOTICE_TITLE.to_owned(),
                    content: input.body.clone(),
                    detail: TranscriptNoticeDetail::InterAgentMessageOutcome { results },
                    at: Some(input.request_at.clone()),
                },
            )
        }
        .await;
        if let Err(error) = outcome {
            self.report(error.as_ref(), input, None, "source-outcome");
        }
    }

    async fn deliver_to_target(
        &self,
        input: &InterAgentMessageRequest,
        source: &ChatId,
        target: &ChatId,
        signal: &CancellationToken,
    ) -> ExecutorResult<DeliveryResult> {
        if target == source {
            return Ok(self.failed(input, target, Failure::SelfSend));
        }
        let target_key = match self.options.notices.capture_chat_key(target.as_str()) {
            Ok(key) => key,
            Err(error) if error.chat_is_gone() => {
                return Ok(self.failed(input, target, Failure::TargetNotFound));
            }
            Err(error) => return Err(error.into()),
        };
        let target_key = target_key.as_ref();
        self.deliveries
            .run_exclusive(
                target.as_str(),
                || async {
                    let offered = self
                        .with_target(
                            input,
                            source,
                            target,
                            target_key,
                            signal,
                            |control, deadline| async move {
                                let offer = self
                                    .options
                                    .execution
                                    .offer_server_control_input(
                                        target.as_str(),
                                        control.clone(),
                                        signal,
                                        deadline,
                                    )
                                    .await?;
                                check_signal(signal)?;
                                if !original_chat(
                                    self.options.notices.as_ref(),
                                    target.as_str(),
                                    target_key,
                                )? {
                                    return Ok(TargetStep::Done(self.failed(
                                        input,
                                        target,
                                        Failure::TargetNotFound,
                                    )));
                                }
                                match offer {
                                    InterAgentControlOffer::AfterTurn(turn) => {
                                        Ok(TargetStep::AfterTurn(turn))
                                    }
                                    InterAgentControlOffer::Queued => {
                                        Ok(TargetStep::Done(self.result(
                                            input,
                                            DeliveryResult::Queued {
                                                chat_id: target.clone(),
                                            },
                                        )))
                                    }
                                    InterAgentControlOffer::Delivered => {
                                        self.append_receipt(input, target, control);
                                        Ok(TargetStep::Done(self.result(
                                            input,
                                            DeliveryResult::Delivered {
                                                chat_id: target.clone(),
                                            },
                                        )))
                                    }
                                }
                            },
                        )
                        .await?;
                    let turn = match offered {
                        TargetStep::Done(result) => return Ok(result),
                        TargetStep::AfterTurn(turn) => turn,
                    };
                    tokio::select! {
                        biased;
                        () = signal.cancelled() => return Err(LockAborted.into()),
                        settled = turn => settled?,
                    }
                    let result = self
                        .with_target(
                            input,
                            source,
                            target,
                            target_key,
                            signal,
                            |control, _| async move {
                                self.options
                                    .execution
                                    .queue_server_control_input(target.as_str(), control, signal)
                                    .await?;
                                check_signal(signal)?;
                                Ok(self.result(
                                    input,
                                    DeliveryResult::Queued {
                                        chat_id: target.clone(),
                                    },
                                ))
                            },
                        )
                        .await?;
                    Ok(result)
                },
                Some(signal),
            )
            .await?
    }

    async fn with_target<T, F, Fut>(
        &self,
        input: &InterAgentMessageRequest,
        source: &ChatId,
        target: &ChatId,
        target_key: Option<&LedgerKey>,
        signal: &CancellationToken,
        step: F,
    ) -> ExecutorResult<T>
    where
        T: From<DeliveryResult>,
        F: FnOnce(ServerControlInput, f64) -> Fut,
        Fut: Future<Output = ExecutorResult<T>>,
    {
        let deadline = interactive_deadline();
        self.options
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{target}"),
                || async {
                    check_signal(signal)?;
                    let notices = self.options.notices.as_ref();
                    let exists = || {
                        Ok::<_, Box<dyn Error>>(
                            (self.options.chat_exists)(target.as_str())
                                && original_chat(notices, target.as_str(), target_key)?,
                        )
                    };
                    if !exists()? {
                        return Ok(self.failed(input, target, Failure::TargetNotFound).into());
                    }
                    let adopted = self
                        .options
                        .adoption
                        .ensure(target.as_str(), target_key, signal)
                        .await;
                    check_signal(signal)?;
                    if !exists()? {
                        return Ok(self.failed(input, target, Failure::TargetNotFound).into());
                    }
                    let view = match adopted {
                        Ok(view) => view,
                        Err(error) => {
                            self.report(error.as_ref(), input, Some(target), "target-adoption");
                            return Ok(self
                                .failed(input, target, Failure::TargetUnavailable)
                                .into());
                        }
                    };
                    let Some(_pin) = pin_captured_chat(notices, target_key).await? else {
                        return Ok(self.failed(input, target, Failure::TargetNotFound).into());
                    };
                    check_signal(signal)?;
                    if !exists()? {
                        return Ok(self.failed(input, target, Failure::TargetNotFound).into());
                    }
                    if target_key.is_some()
                        && notices.existing_current_view(target.as_str())?.as_ref() != Some(&view)
                    {
                        return Ok(self
                            .failed(input, target, Failure::TargetUnavailable)
                            .into());
                    }
                    let from = (!input.hide_sender).then_some(source);
                    let control = ServerControlInput {
                        content: garcon_message_content(from, &input.body),
                        transcript_view_id: view,
                        created_at: input.request_at.clone(),
                        receipt: Some(received_message_notice(from, &input.body)),
                    };
                    match step(control, deadline).await {
                        Ok(result) => Ok(result),
                        Err(error) => {
                            check_signal(signal)?;
                            Ok(self
                                .failed(input, target, classify_delivery_failure(error.as_ref()))
                                .into())
                        }
                    }
                },
                Some(signal),
            )
            .await?
    }

    fn append_receipt(
        &self,
        input: &InterAgentMessageRequest,
        target: &ChatId,
        control: ServerControlInput,
    ) {
        if let Some(receipt) = control.receipt
            && let Err(error) = self.options.notices.append_notice(
                target.as_str(),
                &control.transcript_view_id,
                AgentCommandNotice {
                    title: receipt.title,
                    content: receipt.content,
                    detail: *receipt.detail,
                    at: Some(input.request_at.clone()),
                },
            )
        {
            self.report(error.as_ref(), input, Some(target), "target-receipt");
        }
    }

    fn failed(
        &self,
        input: &InterAgentMessageRequest,
        target: &ChatId,
        reason: Failure,
    ) -> DeliveryResult {
        self.result(
            input,
            DeliveryResult::Failed {
                chat_id: target.clone(),
                reason,
            },
        )
    }

    fn result(&self, input: &InterAgentMessageRequest, result: DeliveryResult) -> DeliveryResult {
        if let Some(observe) = &self.options.on_disposition {
            observe(&input.source_chat_id, &result);
        }
        result
    }

    fn report(
        &self,
        error: &(dyn Error + 'static),
        input: &InterAgentMessageRequest,
        target: Option<&ChatId>,
        phase: &'static str,
    ) {
        if let Some(report) = &self.options.on_error {
            report(
                error,
                InterAgentMessageErrorContext {
                    source_chat_id: &input.source_chat_id,
                    target_chat_id: target,
                    phase,
                },
            );
        }
    }
}

enum TargetStep {
    Done(DeliveryResult),
    AfterTurn(LocalBoxFuture<'static, ExecutorResult<()>>),
}

impl From<DeliveryResult> for TargetStep {
    fn from(result: DeliveryResult) -> Self {
        Self::Done(result)
    }
}

fn check_signal(signal: &CancellationToken) -> Result<(), LockAborted> {
    if signal.is_cancelled() {
        Err(LockAborted)
    } else {
        Ok(())
    }
}

fn failed_recipients(input: &InterAgentMessageRequest, reason: Failure) -> Vec<DeliveryResult> {
    input
        .recipients
        .iter()
        .cloned()
        .map(|chat_id| DeliveryResult::Failed { chat_id, reason })
        .collect()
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
