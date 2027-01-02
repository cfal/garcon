use crate::{script_permissions::broker::ScriptApprovalBroker, telegram::TelegramNotifier};
use garcon_base::{
    log::{Logger, create_logger},
    subscription::Subscription,
    tracked_tasks::TrackedTasks,
};
use garcon_chats::{
    chat_title::resolve_chat_title,
    metadata_store::MetadataIndex,
    store::{ChatRegistry, RegistryEvent},
};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_id::ChatId,
    chat_stop::{ChatStopOutcome, is_abort_acknowledged},
    chat_types::{ChatMessage, ToolUseChatMessage},
};
use garcon_execution::{
    agent_registry::AgentRegistry, chat_execution_coordinator::ChatExecutionCoordinator,
    listener_dispatch::ListenerWork,
};
use garcon_interface::producer::AgentFinalResponse;
use garcon_js::{trim, utf16};
use garcon_ledger::{
    contracts::{LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRowData, RunOutcome},
    service::TranscriptCommitEvent,
};
use garcon_remote_client::directory::AgentDirectory;
use garcon_stores::{settings::SettingsStore, telegram_settings_store::TelegramSettingsStore};
use indexmap::{IndexMap, IndexSet};
use std::{borrow::Cow, cell::RefCell, error::Error, future::Future, pin::Pin, rc::Rc};

const TITLE_LENGTH: usize = 120;
const INPUT_EXCERPT_LENGTH: usize = 200;
const DETAIL_EXCERPT_LENGTH: usize = 400;

type Fallible<T> = Result<T, Box<dyn Error>>;

pub(crate) struct AttentionChat {
    pub agent_id: String,
    pub project_path: String,
}

pub(crate) trait AttentionHost {
    fn telegram_enabled(&self) -> Fallible<bool>;
    fn recipient_chat_id(&self) -> String;
    fn chat(&self, id: &str) -> Option<AttentionChat>;
    fn chat_execution_policy(&self, id: &str) -> Fallible<AgentExecutionPolicy>;
    fn chat_name(&self, id: &str) -> Option<String>;
    fn first_message(&self, id: &str) -> Option<String>;
}

pub(crate) struct WorkspaceAttentionHost {
    pub settings: Rc<SettingsStore>,
    pub telegram_settings: Rc<TelegramSettingsStore>,
    pub chats: Rc<ChatRegistry>,
    pub metadata: Rc<MetadataIndex>,
    pub agents: Rc<AgentDirectory>,
}

impl AttentionHost for WorkspaceAttentionHost {
    fn telegram_enabled(&self) -> Fallible<bool> {
        Ok(
            self.settings.snapshot().ui["notifications"]["telegram"]["enabled"].as_bool()
                == Some(true),
        )
    }

    fn recipient_chat_id(&self) -> String {
        self.telegram_settings.recipient_chat_id()
    }

    fn chat(&self, id: &str) -> Option<AttentionChat> {
        self.chats.get_chat(id).map(|chat| AttentionChat {
            agent_id: chat.agent_id,
            project_path: chat.project_path,
        })
    }

    fn chat_execution_policy(&self, id: &str) -> Fallible<AgentExecutionPolicy> {
        let chat = self
            .chats
            .get_chat(id)
            .ok_or_else(|| format!("Session not initialized: {id}"))?;
        let executor = chat.executor_id.as_deref();
        let integration = match self.agents.get(&chat.agent_id, executor) {
            Some(integration) => integration,
            None => self.agents.require(&chat.agent_id, executor)?,
        };
        Ok(if integration.literal_execution.is_some() {
            AgentExecutionPolicy::Literal
        } else {
            AgentExecutionPolicy::Conversation
        })
    }

    fn chat_name(&self, id: &str) -> Option<String> {
        self.settings.chat_name(id)
    }

    fn first_message(&self, id: &str) -> Option<String> {
        let id = ChatId::parse_str(id).ok()?;
        self.metadata
            .get_chat_metadata(&id)
            .map(|metadata| metadata.first_message)
    }
}

pub(crate) trait AttentionTelegram {
    fn is_configured(&self) -> bool;
    fn send_html(&self, recipient: &str, html: &str) -> Pin<Box<dyn Future<Output = bool>>>;
}

impl AttentionTelegram for TelegramNotifier {
    fn is_configured(&self) -> bool {
        self.is_configured()
    }

    fn send_html(&self, recipient: &str, html: &str) -> Pin<Box<dyn Future<Output = bool>>> {
        Box::pin(self.send(recipient, html, true))
    }
}

enum TurnReason {
    Completed,
    Failed(String),
}

struct TurnResult {
    turn_id: Option<String>,
    reason: TurnReason,
}

#[derive(Default)]
struct State {
    pending_permissions: IndexMap<String, IndexSet<String>>,
    last_turn_result: IndexMap<String, TurnResult>,
    last_assistant_message: IndexMap<String, String>,
    last_user_message: IndexMap<String, String>,
    notified_turns: IndexMap<String, Option<String>>,
}

impl State {
    fn was_notified(&self, chat: &str, turn: Option<&str>) -> bool {
        self.notified_turns
            .get(chat)
            .is_some_and(|notified| turn.is_none() || notified.as_deref() == turn)
    }

    fn cleanup(&mut self, chat: &str) {
        self.pending_permissions.shift_remove(chat);
        self.last_turn_result.shift_remove(chat);
        self.last_assistant_message.shift_remove(chat);
        self.last_user_message.shift_remove(chat);
    }
}

pub(crate) struct AttentionTracker {
    host: Rc<dyn AttentionHost>,
    telegram: Rc<dyn AttentionTelegram>,
    logger: Rc<dyn Logger>,
    state: RefCell<State>,
    subscriptions: RefCell<Vec<Subscription>>,
    deliveries: TrackedTasks,
}

impl AttentionTracker {
    pub(crate) fn new(host: Rc<dyn AttentionHost>, telegram: Rc<dyn AttentionTelegram>) -> Self {
        Self {
            host,
            telegram,
            logger: Rc::new(create_logger("notifications:attention-tracker")),
            state: RefCell::default(),
            subscriptions: RefCell::default(),
            deliveries: TrackedTasks::default(),
        }
    }

    pub(crate) fn attach(
        host: WorkspaceAttentionHost,
        telegram: Rc<TelegramNotifier>,
        agents: &AgentRegistry,
        queue: &ChatExecutionCoordinator,
    ) -> Rc<Self> {
        let chats = host.chats.clone();
        Rc::new_cyclic(|owner| {
            let mut tracker = Self::new(Rc::new(host), telegram);
            *tracker.subscriptions.get_mut() = Self::subscribe(owner, agents, queue, &chats).into();
            tracker
        })
    }

    pub(crate) fn watch_script_approvals(self: &Rc<Self>, broker: &Rc<ScriptApprovalBroker>) {
        let owner = Rc::downgrade(self);
        let source = Rc::downgrade(broker);
        let subscription = broker.opened.subscribe(Rc::new(move |chat, id, summary| {
            let Some(tracker) = owner.upgrade() else {
                return;
            };
            let source = source.clone();
            let key = chat.clone();
            let id = id.to_owned();
            tracker.notify_permission(chat, &truncate(summary, DETAIL_EXCERPT_LENGTH), move || {
                source
                    .upgrade()
                    .is_some_and(|broker| broker.has_pending_approval(&key, Some(&id)))
            });
        }));
        self.subscriptions.borrow_mut().push(subscription);
    }

    pub(crate) fn stop(&self) {
        self.subscriptions.borrow_mut().clear();
        self.deliveries.close();
    }

    #[cfg(test)]
    pub(crate) async fn drain(&self) {
        self.deliveries.wait().await;
    }

    pub(crate) fn cancel_pending(&self) {
        self.deliveries.cancel();
    }

    fn subscribe(
        owner: &std::rc::Weak<Self>,
        agents: &AgentRegistry,
        queue: &ChatExecutionCoordinator,
        chats: &Rc<ChatRegistry>,
    ) -> [Subscription; 5] {
        let tracker = owner.clone();
        let transcript = agents.subscribe_transcript_commits(Rc::new(move |event| {
            if let Some(tracker) = tracker.upgrade() {
                tracker.transcript_committed(event);
            }
            ListenerWork::Synchronous(Ok(()))
        }));
        let tracker = owner.clone();
        let idle = queue.on_chat_idle(move |chat| {
            if let Some(tracker) = tracker.upgrade() {
                tracker.chat_idle(chat);
            }
            Ok(())
        });
        let tracker = owner.clone();
        let failed = queue.on_turn_failed(move |chat, message, options| {
            if let Some(tracker) = tracker.upgrade() {
                tracker.turn_failed(chat, message, options.turn_id.as_deref());
            }
            Ok(())
        });
        let tracker = owner.clone();
        let stopped = queue.on_session_stopped(move |chat, outcome, _, turn| {
            if let Some(tracker) = tracker.upgrade() {
                tracker.session_stopped(
                    chat,
                    outcome,
                    turn.and_then(|turn| turn.turn_id.as_deref()),
                );
            }
            Ok(())
        });
        let tracker = owner.clone();
        let removed = chats.subscribe(Rc::new(move |event| {
            if let RegistryEvent::ChatRemoved(chat, _) = event
                && let Some(tracker) = tracker.upgrade()
            {
                tracker.chat_removed(chat.as_str());
            }
            Ok(())
        }));
        [transcript, idle, failed, stopped, removed]
    }

    pub(crate) fn transcript_committed(&self, event: &TranscriptCommitEvent) {
        match event {
            TranscriptCommitEvent::ViewReplaced { chat_id, .. } => self.chat_removed(chat_id),
            TranscriptCommitEvent::Rows { chat_id, rows, .. } => {
                let mut state = self.state.borrow_mut();
                for row in rows {
                    match &row.data {
                        LedgerRowData::UserInput { detail } => {
                            state.notified_turns.shift_remove(chat_id);
                            state.last_turn_result.shift_remove(chat_id);
                            state.last_assistant_message.shift_remove(chat_id);
                            state.last_user_message.insert(
                                chat_id.clone(),
                                truncate(&detail.message.display_content(), INPUT_EXCERPT_LENGTH),
                            );
                        }
                        LedgerRowData::ProviderRow {
                            message: ChatMessage::Assistant(message),
                        } => {
                            state.last_assistant_message.insert(
                                chat_id.clone(),
                                truncate(&message.content, DETAIL_EXCERPT_LENGTH),
                            );
                        }
                        _ => {}
                    }
                }
            }
            TranscriptCommitEvent::RunEnded {
                chat_id,
                run_id,
                row,
                final_response,
                ..
            } => {
                let LedgerRowData::RunEnded { outcome, error, .. } = &row.data else {
                    return;
                };
                let mut state = self.state.borrow_mut();
                if state.was_notified(chat_id, Some(run_id)) {
                    return;
                }
                state.pending_permissions.shift_remove(chat_id);
                state.notified_turns.shift_remove(chat_id);
                let reason = match outcome {
                    RunOutcome::Finished => {
                        if let Some(
                            AgentFinalResponse::Text { text }
                            | AgentFinalResponse::LiteralText { text },
                        ) = final_response
                        {
                            state
                                .last_assistant_message
                                .insert(chat_id.clone(), truncate(text, DETAIL_EXCERPT_LENGTH));
                        }
                        TurnReason::Completed
                    }
                    RunOutcome::Failed => {
                        let detail = error
                            .as_ref()
                            .map(|error| error.message.as_deref().unwrap_or(&error.code))
                            .unwrap_or("");
                        TurnReason::Failed(truncate(detail, DETAIL_EXCERPT_LENGTH))
                    }
                    RunOutcome::Interrupted => {
                        state.last_turn_result.shift_remove(chat_id);
                        state.last_assistant_message.shift_remove(chat_id);
                        return;
                    }
                };
                state.last_turn_result.insert(
                    chat_id.clone(),
                    TurnResult {
                        turn_id: Some(run_id.clone()),
                        reason,
                    },
                );
            }
            TranscriptCommitEvent::Permission {
                chat_id,
                run_id,
                row,
                ..
            } => {
                let lifecycle = match &row.data {
                    LedgerRowData::PermissionRequested { lifecycle }
                    | LedgerRowData::PermissionResolved { lifecycle }
                    | LedgerRowData::PermissionCancelled { lifecycle }
                    | LedgerRowData::PermissionExpired { lifecycle } => lifecycle,
                    _ => return,
                };
                match lifecycle {
                    LedgerPermissionLifecycle::Requested {
                        permission_occurrence_id,
                        requested_tool,
                        ..
                    } => {
                        if run_id.as_deref().is_some_and(|id| !id.is_empty()) {
                            self.track_permission(
                                chat_id,
                                permission_occurrence_id,
                                &tool_display_name(requested_tool),
                            );
                        }
                    }
                    LedgerPermissionLifecycle::Resolved {
                        permission_occurrence_id,
                        ..
                    }
                    | LedgerPermissionLifecycle::Cancelled {
                        permission_occurrence_id,
                        ..
                    }
                    | LedgerPermissionLifecycle::Expired {
                        permission_occurrence_id,
                        ..
                    } => {
                        self.clear_permission(chat_id, permission_occurrence_id);
                    }
                }
            }
            TranscriptCommitEvent::Session { .. } => {}
        }
    }

    pub(crate) fn turn_failed(&self, chat: &str, message: &str, turn: Option<&str>) {
        let mut state = self.state.borrow_mut();
        if state.was_notified(chat, turn)
            || turn.is_some_and(|turn| {
                !turn.is_empty()
                    && state
                        .last_turn_result
                        .get(chat)
                        .and_then(|result| result.turn_id.as_deref())
                        == Some(turn)
            })
        {
            return;
        }
        state.notified_turns.shift_remove(chat);
        state.last_turn_result.insert(
            chat.to_owned(),
            TurnResult {
                turn_id: turn.map(str::to_owned),
                reason: TurnReason::Failed(truncate(message, DETAIL_EXCERPT_LENGTH)),
            },
        );
    }

    pub(crate) fn session_stopped(&self, chat: &str, outcome: ChatStopOutcome, turn: Option<&str>) {
        if !is_abort_acknowledged(outcome) {
            return;
        }
        let user = {
            let mut state = self.state.borrow_mut();
            if state.was_notified(chat, turn) {
                return;
            }
            state
                .notified_turns
                .insert(chat.to_owned(), turn.map(str::to_owned));
            let user = state.last_user_message.shift_remove(chat);
            state.cleanup(chat);
            user
        };
        self.notify(chat, user.as_deref(), None, Some("Stopped"), || true);
    }

    pub(crate) fn chat_removed(&self, chat: &str) {
        let mut state = self.state.borrow_mut();
        state.cleanup(chat);
        state.notified_turns.shift_remove(chat);
    }

    pub(crate) fn chat_idle(&self, chat: &str) {
        let (user, assistant, status) = {
            let mut state = self.state.borrow_mut();
            if state.pending_permissions.contains_key(chat) {
                return;
            }
            let Some(result) = state.last_turn_result.shift_remove(chat) else {
                return;
            };
            state.notified_turns.insert(chat.to_owned(), result.turn_id);
            let user = state.last_user_message.shift_remove(chat);
            let (assistant, status) = match result.reason {
                TurnReason::Completed => (state.last_assistant_message.shift_remove(chat), None),
                TurnReason::Failed(detail) => (
                    None,
                    Some(if detail.is_empty() {
                        "Failed".to_owned()
                    } else {
                        format!("Failed: {detail}")
                    }),
                ),
            };
            state.cleanup(chat);
            (user, assistant, status)
        };
        self.notify(
            chat,
            user.as_deref(),
            assistant.as_deref(),
            status.as_deref(),
            || true,
        );
    }

    fn track_permission(&self, chat: &str, id: &str, tool: &str) {
        if self
            .state
            .borrow_mut()
            .pending_permissions
            .entry(chat.to_owned())
            .or_default()
            .insert(id.to_owned())
        {
            self.notify_permission(chat, tool, || true);
        }
    }

    fn notify_permission(&self, chat: &str, tool: &str, current: impl FnOnce() -> bool + 'static) {
        let user = self.state.borrow().last_user_message.get(chat).cloned();
        self.notify(
            chat,
            user.as_deref(),
            None,
            Some(&format!("Needs permission: {tool}")),
            current,
        );
    }

    fn clear_permission(&self, chat: &str, id: &str) {
        let mut state = self.state.borrow_mut();
        if let Some(ids) = state.pending_permissions.get_mut(chat) {
            ids.shift_remove(id);
            if ids.is_empty() {
                state.pending_permissions.shift_remove(chat);
            }
        }
    }

    fn notification(
        &self,
        chat: &str,
        user: Option<&str>,
        assistant: Option<&str>,
        status: Option<&str>,
    ) -> Fallible<Option<(String, String)>> {
        let enabled = self.host.telegram_enabled()?;
        let recipient = self.host.recipient_chat_id();
        if !enabled
            || recipient.is_empty()
            || self.host.chat(chat).is_none()
            || self.host.chat_execution_policy(chat)? != AgentExecutionPolicy::Conversation
        {
            return Ok(None);
        }
        let meta = self.host.chat(chat);
        let title = self.host.chat_name(chat);
        let fallback = self
            .host
            .first_message(chat)
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| utf16_prefix(chat, 8).0.into_owned());
        let resolved = truncate(
            resolve_chat_title(title.as_deref(), Some(&fallback)),
            TITLE_LENGTH,
        );
        Ok(Some((
            recipient,
            format_message(
                &resolved,
                title.as_ref().is_some_and(|name| !name.is_empty()),
                meta.as_ref()
                    .map_or("unknown", |meta| meta.agent_id.as_str()),
                meta.as_ref().map_or("", |meta| meta.project_path.as_str()),
                user,
                assistant,
                status,
            ),
        )))
    }

    fn notify(
        &self,
        chat: &str,
        user: Option<&str>,
        assistant: Option<&str>,
        status: Option<&str>,
        current: impl FnOnce() -> bool + 'static,
    ) {
        if self.deliveries.is_closed() || !self.telegram.is_configured() {
            return;
        }
        match self.notification(chat, user, assistant, status) {
            Ok(Some((recipient, html))) => {
                let telegram = self.telegram.clone();
                let (logger, chat) = (self.logger.clone(), chat.to_owned());
                self.deliveries.spawn_local(async move {
                    if current() && !telegram.send_html(&recipient, &html).await {
                        logger.warn(&format!(
                            "attention: telegram delivery failed for chat {chat}"
                        ));
                    }
                });
            }
            Ok(None) => {}
            Err(failure) => self
                .logger
                .warn(&format!("attention: settings read error: {failure}")),
        }
    }
}

fn tool_display_name(tool: &LedgerPermissionTool) -> String {
    let kind = match tool {
        LedgerPermissionTool::ToolUse(tool) => {
            if let ToolUseChatMessage::Unknown { raw_name, .. } = tool.as_ref() {
                return if raw_name.is_empty() {
                    "unknown".to_owned()
                } else {
                    raw_name.clone()
                };
            }
            tool.message_type()
        }
        LedgerPermissionTool::ToolResult(_) => "tool-result",
    };
    let words = kind
        .strip_suffix("-tool-use")
        .unwrap_or(kind)
        .replace('-', " ");
    let mut previous_word = false;
    words
        .chars()
        .map(|character| {
            let word = character.is_ascii_alphanumeric() || character == '_';
            let result = if word && !previous_word {
                character.to_ascii_uppercase()
            } else {
                character
            };
            previous_word = word;
            result
        })
        .collect()
}

fn truncate(text: &str, max: usize) -> String {
    let (head, was_cut) = utf16_prefix(text, max * 4);
    let mut one_line = String::new();
    let mut previous_newline = false;
    for character in head.chars() {
        if character != '\n' {
            one_line.push(character);
            previous_newline = false;
        } else if !previous_newline {
            one_line.push(' ');
            previous_newline = true;
        }
    }
    let one_line = trim(&one_line);
    if !was_cut && utf16::len(one_line) <= max {
        return one_line.to_owned();
    }
    format!(
        "{}\u{2026}",
        utf16_prefix(one_line, max.saturating_sub(1)).0
    )
}

fn utf16_prefix(text: &str, limit: usize) -> (Cow<'_, str>, bool) {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        if units == limit {
            return (Cow::Borrowed(&text[..index]), true);
        }
        units += character.len_utf16();
        if units > limit {
            return (Cow::Owned(format!("{}\u{fffd}", &text[..index])), true);
        }
    }
    (Cow::Borrowed(text), false)
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn format_message(
    title: &str,
    has_generated_title: bool,
    agent: &str,
    project_path: &str,
    user: Option<&str>,
    assistant: Option<&str>,
    status: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    let user = user.filter(|text| !text.is_empty());
    let bold = if has_generated_title {
        title.to_owned()
    } else {
        user.map_or_else(|| title.to_owned(), |text| truncate(text, TITLE_LENGTH))
    };
    lines.push(format!("<b>{}</b>", escape_html(&bold)));
    if has_generated_title && let Some(user) = user {
        lines.push(format!(
            "<blockquote>{}</blockquote>",
            escape_html(&truncate(user, INPUT_EXCERPT_LENGTH))
        ));
    }
    if let Some(status) = status.filter(|text| !text.is_empty()) {
        lines.push(escape_html(status));
    } else if let Some(assistant) = assistant.filter(|text| !text.is_empty()) {
        lines.push(escape_html(&truncate(assistant, DETAIL_EXCERPT_LENGTH)));
    }
    let short = project_path
        .strip_prefix("/home/")
        .and_then(|rest| rest.split_once('/'))
        .filter(|(user, _)| !user.is_empty())
        .map(|(_, tail)| format!("~/{tail}"));
    lines.push(format!(
        "<code>{} - {}</code>",
        escape_html(agent),
        escape_html(short.as_deref().unwrap_or(project_path))
    ));
    lines.join("\n")
}

#[cfg(test)]
pub(crate) mod startup_probe;
#[cfg(test)]
pub(crate) mod tests;
