//! Ports `server/controller/chats/chat-id-discovery-controller.ts`.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
};

use futures::future::LocalBoxFuture;
use garcon_base::event_loop::spawn_started;
use garcon_contract::{
    chat_id::ChatId,
    chat_id_discovery::{
        CHAT_ID_DISCOVERY_NOTICE_TITLE, chat_id_disclosure_content,
        chat_id_disclosure_notice_content, chat_id_discovery_failure_content,
    },
    transcript_notice_details::{ChatIdDiscoveryFailureReason, TranscriptNoticeDetail},
};
use garcon_ledger::{contracts::TranscriptViewId, sqlite_operations::LedgerResult};
use indexmap::IndexMap;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::agent_command_replies::{AgentCommandNotice, AgentCommandNotices};

#[derive(Clone)]
pub struct ChatIdDiscoveryRequest {
    pub chat_id: String,
    pub view_id: TranscriptViewId,
    pub run_id: Option<String>,
    pub at: String,
}

pub trait ChatIdDiscoveryExecution {
    fn deliver_control_input(
        &self,
        request: &ChatIdDiscoveryRequest,
        content: String,
        signal: CancellationToken,
        on_control_run: Rc<dyn Fn(String)>,
    ) -> LedgerResult<LocalBoxFuture<'static, LedgerResult<()>>>;
}

pub type OnChatIdDiscoveryError = dyn Fn(&dyn Error, &str);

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
}

pub struct ChatIdDiscoveryController {
    options: ChatIdDiscoveryControllerOptions,
    attempts: RefCell<IndexMap<String, Rc<Attempt>>>,
    control_run_ids: RefCell<IndexMap<String, String>>,
}

impl ChatIdDiscoveryController {
    pub fn new(options: ChatIdDiscoveryControllerOptions) -> Rc<Self> {
        Rc::new(Self {
            options,
            attempts: RefCell::default(),
            control_run_ids: RefCell::default(),
        })
    }

    pub fn request(self: &Rc<Self>, input: ChatIdDiscoveryRequest) {
        if self
            .control_run_ids
            .borrow()
            .get(&input.chat_id)
            .is_some_and(|run| !run.is_empty() && input.run_id.as_ref().is_none_or(|id| id == run))
            || self
                .attempts
                .borrow()
                .get(&input.chat_id)
                .is_some_and(|attempt| attempt.pending.get())
        {
            return;
        }
        let attempt = Rc::new(Attempt {
            cancellation: CancellationToken::new(),
            pending: Cell::new(true),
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
            &input,
            chat_id_disclosure_content(&chat_id),
            attempt.cancellation.clone(),
            Rc::new({
                let controller = Rc::downgrade(self);
                let chat_id = input.chat_id.clone();
                move |run_id| {
                    if let Some(controller) = controller.upgrade() {
                        controller
                            .control_run_ids
                            .borrow_mut()
                            .insert(chat_id.clone(), run_id);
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
        // Starts delivery inline while keeping notice publication deferred.
        let delivery = spawn_started(self.options.tasks.track_future(delivery));
        self.options.tasks.spawn_local(async move {
            match delivery.await {
                Ok(Ok(())) => controller.record_success(&input, &attempt, &chat_id),
                Ok(Err(error)) if !attempt.cancellation.is_cancelled() => {
                    controller.delivery_failed(&input, &attempt, error.as_ref())
                }
                _ => {}
            }
        });
    }

    pub fn discard(&self, chat_id: &str) {
        if let Some(attempt) = self.attempts.borrow_mut().shift_remove(chat_id) {
            attempt.cancellation.cancel();
        }
        self.control_run_ids.borrow_mut().shift_remove(chat_id);
    }

    pub(crate) fn shutdown(&self) {
        for (_, attempt) in std::mem::take(&mut *self.attempts.borrow_mut()) {
            attempt.cancellation.cancel();
        }
        self.control_run_ids.borrow_mut().clear();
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
