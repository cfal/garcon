//! Ports `legacy/server/controller/chats/agent-command-replies.ts`.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    future::Future,
    ops::Deref,
    rc::Rc,
};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{
    errors::{ErrorInput, diagnostic_error_code},
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
};
use garcon_contract::{
    garcon_command_results::{
        AgentCommandOutcomeNoticeDetail, agent_command_outcome_content,
        agent_command_outcome_title, garcon_command_result_content,
    },
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_js::{Clock, to_iso_string};
use garcon_ledger::{
    contracts::TranscriptViewId,
    garcon_command_publication,
    sqlite_operations::LedgerResult,
    store::{LedgerAdmissionError, LedgerKey, LedgerPin},
};
use indexmap::IndexMap;
use serde::Serialize;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommandSource {
    pub chat_id: String,
    pub view_id: TranscriptViewId,
    pub request_ordinal: u64,
    pub run_id: Option<String>,
    pub at: String,
}

impl From<garcon_command_publication::AgentCommandSource<'_>> for AgentCommandSource {
    fn from(source: garcon_command_publication::AgentCommandSource<'_>) -> Self {
        Self {
            chat_id: source.chat_id.to_owned(),
            view_id: source.view_id.clone(),
            request_ordinal: source.request_ordinal,
            run_id: source.run_id.map(str::to_owned),
            at: source.at.to_owned(),
        }
    }
}

#[derive(Clone)]
pub struct GarconCommandRejectionSource {
    pub chat_id: String,
    pub view_id: TranscriptViewId,
    pub notice_ordinal: u64,
}

#[derive(Clone)]
pub enum ReplySource {
    Request(AgentCommandSource),
    Rejection(GarconCommandRejectionSource),
}

impl ReplySource {
    fn chat_id(&self) -> &str {
        match self {
            Self::Request(source) => &source.chat_id,
            Self::Rejection(source) => &source.chat_id,
        }
    }

    fn view_id(&self) -> &TranscriptViewId {
        match self {
            Self::Request(source) => &source.view_id,
            Self::Rejection(source) => &source.view_id,
        }
    }

    fn address(&self) -> String {
        let (key, ordinal) = match self {
            Self::Request(source) => ("requestOrdinal", source.request_ordinal),
            Self::Rejection(source) => ("noticeOrdinal", source.notice_ordinal),
        };
        format!(
            "chatId={} viewId={} {key}={ordinal}",
            self.chat_id(),
            self.view_id()
        )
    }
}

pub struct AgentCommandNotice {
    pub title: String,
    pub content: String,
    pub detail: TranscriptNoticeDetail,
    pub at: Option<String>,
}

pub trait AgentCommandNotices {
    fn capture_chat_key(&self, _chat_id: &str) -> LedgerResult<Option<LedgerKey>> {
        Ok(None)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        _key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, LedgerResult<Option<LedgerPin>>> {
        Box::pin(std::future::ready(Err(
            "Notice source does not admit ledger reads".into(),
        )))
    }

    fn existing_current_view(&self, chat_id: &str) -> LedgerResult<Option<TranscriptViewId>>;
    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerControlInput {
    pub content: String,
    pub transcript_view_id: TranscriptViewId,
    pub created_at: String,
    pub receipt: Option<ServerControlReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServerControlReceipt {
    pub title: String,
    pub content: String,
    pub detail: Box<TranscriptNoticeDetail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerControlDisposition {
    Delivered,
    Queued,
}

// The execution crate depends on chats. Composition adapts its public coordinator here.
#[async_trait(?Send)]
pub trait AgentCommandControl {
    async fn deliver_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition>;
    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition>;
}

#[derive(Clone)]
pub struct AgentCommandReplyContext {
    pub chat_exists: Rc<dyn Fn(&str) -> bool>,
    pub notices: Rc<dyn AgentCommandNotices>,
    pub execution: Rc<dyn AgentCommandControl>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub clock: Rc<dyn Clock>,
    pub tasks: TaskTracker,
}

#[derive(Clone)]
pub struct AgentCommandContext {
    pub replies: AgentCommandReplyContext,
    pub is_enabled: Rc<dyn Fn() -> bool>,
}

#[derive(Default)]
struct Attempts {
    by_chat: RefCell<IndexMap<String, Vec<Rc<CancellationToken>>>>,
    stopped: Cell<bool>,
}

#[derive(Clone)]
pub struct ReplyAttempt {
    cancellation: CancellationToken,
    key: Option<LedgerKey>,
}

impl Deref for ReplyAttempt {
    type Target = CancellationToken;

    fn deref(&self) -> &CancellationToken {
        &self.cancellation
    }
}

pub struct ReplyPin {
    _pin: Option<LedgerPin>,
}

#[derive(Clone)]
pub struct AgentCommandReplies {
    context: AgentCommandReplyContext,
    attempts: Rc<Attempts>,
}

impl AgentCommandReplies {
    pub fn new(context: AgentCommandReplyContext) -> Self {
        Self {
            context,
            attempts: Rc::default(),
        }
    }

    pub fn launch<F, Fut>(&self, source: ReplySource, operation: F)
    where
        F: FnOnce(ReplyAttempt) -> Fut + 'static,
        Fut: Future<Output = LedgerResult<()>> + 'static,
    {
        if self.attempts.stopped.get() {
            return;
        }
        let chat_id = source.chat_id().to_owned();
        let key = match self.context.notices.capture_chat_key(&chat_id) {
            Ok(key) => key,
            Err(error) => {
                self.report(&source, "source-admission", error.as_ref(), None);
                return;
            }
        };
        let attempt = Rc::new(CancellationToken::new());
        self.attempts
            .by_chat
            .borrow_mut()
            .entry(chat_id.clone())
            .or_default()
            .push(attempt.clone());
        let replies = self.clone();
        self.context.tasks.spawn_local(async move {
            if let Err(error) = operation(ReplyAttempt {
                cancellation: attempt.as_ref().clone(),
                key,
            })
            .await
                && !attempt.is_cancelled()
            {
                replies.report(&source, "operation", error.as_ref(), None);
            }
            let mut by_chat = replies.attempts.by_chat.borrow_mut();
            if let Some(attempts) = by_chat.get_mut(&chat_id) {
                attempts.retain(|current| !Rc::ptr_eq(current, &attempt));
                if attempts.is_empty() {
                    by_chat.shift_remove(&chat_id);
                }
            }
        });
    }

    pub async fn deliver(
        &self,
        source: &AgentCommandSource,
        detail: &AgentCommandOutcomeNoticeDetail,
        signal: &CancellationToken,
    ) {
        if signal.is_cancelled() {
            return;
        }
        let reply = async {
            let input = ServerControlInput {
                content: garcon_command_result_content(&serde_json::to_value(detail)?)?,
                transcript_view_id: source.view_id.clone(),
                created_at: to_iso_string(self.context.clock.now_ms())?,
                receipt: None,
            };
            self.context
                .execution
                .deliver_server_control_input(&source.chat_id, input, signal)
                .await
        }
        .await;
        let source = ReplySource::Request(source.clone());
        match reply {
            Ok(disposition) => create_logger("agent-commands").debug(&format!(
                "Agent command result disposition: {} disposition={disposition:?}",
                source.address()
            )),
            Err(error) if !signal.is_cancelled() => {
                self.report(&source, "result-delivery", error.as_ref(), Some(detail))
            }
            Err(_) => {}
        }
    }

    pub fn current(&self, source: &ReplySource, attempt: &ReplyAttempt) -> LedgerResult<bool> {
        if attempt.is_cancelled() || !(self.context.chat_exists)(source.chat_id()) {
            return Ok(false);
        }
        let notices = self.context.notices.as_ref();
        Ok(
            original_chat(notices, source.chat_id(), attempt.key.as_ref())?
                && notices.existing_current_view(source.chat_id())?.as_ref()
                    == Some(source.view_id()),
        )
    }

    pub async fn pin_current(
        &self,
        source: &ReplySource,
        attempt: &ReplyAttempt,
    ) -> LedgerResult<Option<ReplyPin>> {
        if !self.current(source, attempt)? {
            return Ok(None);
        }
        if attempt.key.is_none() {
            return Ok(Some(ReplyPin { _pin: None }));
        }
        let Some(pin) =
            pin_captured_chat(self.context.notices.as_ref(), attempt.key.as_ref()).await?
        else {
            return Ok(None);
        };
        Ok(self.current(source, attempt)?.then_some(pin))
    }

    pub fn can_deliver(&self, source: &ReplySource, attempt: &ReplyAttempt) -> LedgerResult<bool> {
        if attempt.key.is_none() {
            return Ok(!attempt.is_cancelled());
        }
        self.current(source, attempt)
    }

    pub fn record(
        &self,
        source: &AgentCommandSource,
        detail: AgentCommandOutcomeNoticeDetail,
    ) -> Option<AgentCommandOutcomeNoticeDetail> {
        let recorded = (|| {
            let notice = AgentCommandNotice {
                title: agent_command_outcome_title(&detail).to_owned(),
                content: agent_command_outcome_content(&detail)?,
                detail: TranscriptNoticeDetail::AgentCommandOutcome(detail.clone()),
                at: Some(to_iso_string(self.context.clock.now_ms())?),
            };
            self.context
                .notices
                .append_notice(&source.chat_id, &source.view_id, notice)
        })();
        match recorded {
            Ok(()) => Some(detail),
            Err(error) => {
                self.report(
                    &ReplySource::Request(source.clone()),
                    "outcome",
                    error.as_ref(),
                    Some(&detail),
                );
                None
            }
        }
    }

    pub fn report(
        &self,
        source: &ReplySource,
        phase: &str,
        error: &(dyn Error + 'static),
        detail: Option<&AgentCommandOutcomeNoticeDetail>,
    ) {
        let mut target = String::new();
        if let Some(detail) = detail.and_then(|detail| serde_json::to_value(detail).ok()) {
            if let Some(chat_id) = detail["chatId"].as_str() {
                target = format!(" childChatId={chat_id}");
            }
            if let Some(schedule_id) = detail["scheduleId"].as_str() {
                target = format!(" scheduleId={schedule_id}");
            }
        }
        let code = diagnostic_error_code(ErrorInput::Error(error));
        create_logger("agent-commands").warn(&format!(
            "Agent command operation failed: {} phase={phase} errorCode={code}{target}",
            source.address()
        ));
    }

    pub fn discard_source(&self, chat_id: &str) {
        if let Some(attempts) = self.attempts.by_chat.borrow_mut().shift_remove(chat_id) {
            for attempt in attempts {
                attempt.cancel();
            }
        }
    }

    pub fn shutdown(&self) {
        self.attempts.stopped.set(true);
        for attempts in self.attempts.by_chat.take().into_values() {
            for attempt in attempts {
                attempt.cancel();
            }
        }
    }
}

pub(crate) fn retired(error: &(dyn Error + 'static)) -> bool {
    matches!(
        error.downcast_ref(),
        Some(LedgerAdmissionError::UnknownChat | LedgerAdmissionError::Retired)
    )
}

pub(crate) fn original_chat(
    notices: &dyn AgentCommandNotices,
    chat_id: &str,
    key: Option<&LedgerKey>,
) -> LedgerResult<bool> {
    match notices.capture_chat_key(chat_id) {
        Ok(current) => Ok(current.as_ref() == key),
        Err(error) if retired(error.as_ref()) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) async fn pin_captured_chat(
    notices: &dyn AgentCommandNotices,
    key: Option<&LedgerKey>,
) -> LedgerResult<Option<ReplyPin>> {
    let pin = match key {
        Some(key) => match notices.probe_existing_pinned(key).await {
            Ok(Some(pin)) => Some(pin),
            Ok(None) => return Ok(None),
            Err(error) if retired(error.as_ref()) => return Ok(None),
            Err(error) => return Err(error),
        },
        None => None,
    };
    Ok(Some(ReplyPin { _pin: pin }))
}
