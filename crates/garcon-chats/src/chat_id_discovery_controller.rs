use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
};

use futures::future::LocalBoxFuture;
use garcon_contract::{
    chat_id::ChatId,
    chat_id_discovery::{
        CHAT_ID_DISCOVERY_NOTICE_TITLE, chat_id_disclosure_content,
        chat_id_disclosure_notice_content, chat_id_discovery_failure_content,
    },
    transcript_notice_details::{ChatIdDiscoveryFailureReason, TranscriptNoticeDetail},
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{contracts::TranscriptViewId, store::LedgerKey};
use indexmap::IndexMap;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::agent_command_replies::{
    AgentCommandNotice, AgentCommandNotices, original_chat, pin_captured_chat,
};

#[derive(Clone)]
pub struct ChatIdDiscoveryRequest<Id = String> {
    pub chat_id: Id,
    pub view_id: TranscriptViewId,
    pub run_id: Option<String>,
    pub at: String,
}

pub trait ChatIdDiscoveryExecution {
    fn deliver_control_input(
        &self,
        request: ChatIdDiscoveryRequest<ChatId>,
        content: String,
        signal: CancellationToken,
        on_control_run: Rc<dyn Fn(String)>,
    ) -> ExecutorResult<LocalBoxFuture<'static, ExecutorResult<()>>>;
}

pub(crate) type OnChatIdDiscoveryError = dyn Fn(&dyn Error, &str);

pub struct ChatIdDiscoveryControllerOptions {
    pub execution: Rc<dyn ChatIdDiscoveryExecution>,
    pub notices: Rc<dyn AgentCommandNotices>,
    pub is_enabled: Rc<dyn Fn() -> bool>,
    pub on_error: Option<Rc<OnChatIdDiscoveryError>>,
    pub tasks: TaskTracker,
}

struct Attempt {
    cancellation: CancellationToken,
    pending: Cell<bool>,
    key: Option<LedgerKey>,
}

struct ControlRunFence {
    view_id: TranscriptViewId,
    run_id: Option<String>,
}

pub struct ChatIdDiscoveryController {
    options: ChatIdDiscoveryControllerOptions,
    attempts: RefCell<IndexMap<String, Rc<Attempt>>>,
    control_run_fences: RefCell<IndexMap<String, ControlRunFence>>,
}

impl ChatIdDiscoveryController {
    pub fn new(options: ChatIdDiscoveryControllerOptions) -> Rc<Self> {
        Rc::new(Self {
            options,
            attempts: RefCell::default(),
            control_run_fences: RefCell::default(),
        })
    }

    pub fn request(self: &Rc<Self>, input: ChatIdDiscoveryRequest) {
        if self
            .control_run_fences
            .borrow()
            .get(&input.chat_id)
            .is_some_and(|fence| {
                fence.view_id == input.view_id
                    && (input.run_id.is_none() || fence.run_id == input.run_id)
            })
            || self
                .attempts
                .borrow()
                .get(&input.chat_id)
                .is_some_and(|attempt| attempt.pending.get())
        {
            return;
        }
        let key = match self.options.notices.capture_chat_key(&input.chat_id) {
            Ok(key) => key,
            Err(error) => {
                let error: Box<dyn Error> = error.into();
                self.report(error.as_ref(), &input.chat_id);
                return;
            }
        };
        let attempt = Rc::new(Attempt {
            cancellation: CancellationToken::new(),
            pending: Cell::new(true),
            key,
        });
        self.attempts
            .borrow_mut()
            .insert(input.chat_id.clone(), attempt.clone());
        if !(self.options.is_enabled)() {
            self.record_failure(&input, &attempt, ChatIdDiscoveryFailureReason::Disabled);
            return;
        }
        let chat_id = match ChatId::parse_str(&input.chat_id) {
            Ok(chat_id) => chat_id,
            Err(error) => {
                self.delivery_failed(&input, &attempt, &error);
                return;
            }
        };
        let delivery = self.options.execution.deliver_control_input(
            ChatIdDiscoveryRequest {
                chat_id: chat_id.clone(),
                view_id: input.view_id.clone(),
                run_id: input.run_id.clone(),
                at: input.at.clone(),
            },
            chat_id_disclosure_content(&chat_id),
            attempt.cancellation.clone(),
            Rc::new({
                let controller = Rc::downgrade(self);
                let chat_id = input.chat_id.clone();
                let view_id = input.view_id.clone();
                let current = Rc::downgrade(&attempt);
                move |run_id| {
                    if let (Some(controller), Some(attempt)) =
                        (controller.upgrade(), current.upgrade())
                        && !attempt.cancellation.is_cancelled()
                        && original_chat(
                            controller.options.notices.as_ref(),
                            &chat_id,
                            attempt.key.as_ref(),
                        )
                        .unwrap_or(false)
                    {
                        controller.control_run_fences.borrow_mut().insert(
                            chat_id.clone(),
                            ControlRunFence {
                                view_id: view_id.clone(),
                                run_id: Some(run_id),
                            },
                        );
                    }
                }
            }),
        );
        let delivery = match delivery {
            Ok(delivery) => delivery,
            Err(error) => {
                self.delivery_failed(&input, &attempt, error.as_ref());
                return;
            }
        };
        let controller = self.clone();
        let delivery = tokio::task::spawn_local(self.options.tasks.track_future(delivery));
        self.options.tasks.spawn_local(async move {
            let delivery = delivery.await;
            let notices = controller.options.notices.as_ref();
            let ready = async {
                let pin = pin_captured_chat(notices, attempt.key.as_ref()).await?;
                if attempt.cancellation.is_cancelled()
                    || (attempt.key.is_some()
                        && (!original_chat(notices, &input.chat_id, attempt.key.as_ref())?
                            || notices.existing_current_view(&input.chat_id)?.as_ref()
                                != Some(&input.view_id)))
                {
                    return Ok::<_, Box<dyn Error>>(None);
                }
                Ok(pin)
            }
            .await;
            let _pin = match ready {
                Ok(Some(pin)) => pin,
                Ok(None) => {
                    attempt.pending.set(false);
                    return;
                }
                Err(error) => {
                    attempt.pending.set(false);
                    controller.report(error.as_ref(), &input.chat_id);
                    return;
                }
            };
            match delivery {
                Ok(Ok(())) => controller.record_success(&input, &attempt, &chat_id),
                Ok(Err(error)) if !attempt.cancellation.is_cancelled() => {
                    controller.delivery_failed(&input, &attempt, error.as_ref())
                }
                _ => {}
            }
        });
    }

    pub fn note_user_input(&self, chat_id: &str, view_id: &TranscriptViewId) {
        if let Some(fence) = self.control_run_fences.borrow_mut().get_mut(chat_id)
            && &fence.view_id == view_id
        {
            fence.run_id = None;
        }
    }

    pub fn discard(&self, chat_id: &str) {
        if let Some(attempt) = self.attempts.borrow_mut().shift_remove(chat_id) {
            attempt.cancellation.cancel();
        }
        self.control_run_fences.borrow_mut().shift_remove(chat_id);
    }

    pub(crate) fn shutdown(&self) {
        for (_, attempt) in std::mem::take(&mut *self.attempts.borrow_mut()) {
            attempt.cancellation.cancel();
        }
        self.control_run_fences.borrow_mut().clear();
    }

    fn delivery_failed(
        &self,
        input: &ChatIdDiscoveryRequest,
        attempt: &Attempt,
        error: &dyn Error,
    ) {
        self.report(error, &input.chat_id);
        self.record_failure(input, attempt, ChatIdDiscoveryFailureReason::DeliveryFailed);
    }

    fn record_success(&self, input: &ChatIdDiscoveryRequest, attempt: &Attempt, chat_id: &ChatId) {
        self.record(
            input,
            attempt,
            chat_id_disclosure_notice_content(chat_id),
            TranscriptNoticeDetail::ChatIdDisclosure,
        );
    }

    fn record_failure(
        &self,
        input: &ChatIdDiscoveryRequest,
        attempt: &Attempt,
        reason: ChatIdDiscoveryFailureReason,
    ) {
        self.record(
            input,
            attempt,
            chat_id_discovery_failure_content(reason).to_owned(),
            TranscriptNoticeDetail::ChatIdDiscoveryFailure { reason },
        );
    }

    fn record(
        &self,
        input: &ChatIdDiscoveryRequest,
        attempt: &Attempt,
        content: String,
        detail: TranscriptNoticeDetail,
    ) {
        if !self
            .attempts
            .borrow()
            .get(&input.chat_id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), attempt))
        {
            return;
        }
        attempt.pending.set(false);
        if let Err(error) = self.options.notices.append_notice(
            &input.chat_id,
            &input.view_id,
            AgentCommandNotice {
                title: CHAT_ID_DISCOVERY_NOTICE_TITLE.to_owned(),
                content,
                detail,
                at: Some(input.at.clone()),
            },
        ) {
            self.report(error.as_ref(), &input.chat_id);
        }
    }

    fn report(&self, error: &dyn Error, chat_id: &str) {
        if let Some(report) = &self.options.on_error {
            report(error, chat_id);
        }
    }
}
