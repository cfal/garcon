#[cfg(test)]
mod tests;

use std::rc::Rc;

use garcon_contract::{
    ask_user_question_response::{
        ASK_USER_QUESTION_TEXT_MAX_BYTES, AskUserQuestionAnswerPayload,
        AskUserQuestionDecisionResponse, normalize_ask_user_question_decision_response,
    },
    chat_message_coercion::{AskUserQuestionPrompt, as_ask_user_questions},
    garcon_ticket_result::parse_ticket_command_outcome,
    ticket_command_notice::ticket_command_notice_text,
    tickets::{TicketAssignee, TicketOwner},
};
use garcon_js::trim;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value};

const ANSWER_WITHHELD: &str = "Answer withheld";
const TICKET_NOTICE_WITHHELD: &str = "Ticket command outcome";
const THREAD_ID_LENGTH: usize = 36;
const USER_NOTE_PREFIX: &str = "user_note: ";
const WORK_ID_BODY_LENGTH: usize = 26;
const WORK_PREFIXES: &[&str] = &["ses_aut_", "image_", "video_", "ses_", "sh_", "cmr_", "cm_"];

#[derive(Default)]
pub(super) struct ShareRedaction {
    agents: IndexMap<String, String>,
    work: WorkIndex,
    codex_tools: IndexSet<String>,
    questions: QuestionIndex,
}

#[derive(Default)]
struct WorkIndex {
    labels: IndexMap<String, String>,
}

impl WorkIndex {
    fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }

    fn remember(&mut self, id: &str) -> String {
        if let Some(label) = self.labels.get(id) {
            return label.clone();
        }
        let label = format!("Background work {}", self.labels.len() + 1);
        self.labels.insert(id.to_owned(), label.clone());
        label
    }

    fn renamed(&self, text: &str) -> Option<String> {
        if self.labels.is_empty() {
            return None;
        }
        let mut public = String::new();
        let mut end = 0;
        let mut renamed = false;
        for (start, id) in work_id_spans(text) {
            let Some(label) = self.labels.get(id) else {
                continue;
            };
            public.push_str(&text[end..start]);
            public.push_str(label);
            end = start + id.len();
            renamed = true;
        }
        renamed.then(|| {
            public.push_str(&text[end..]);
            public
        })
    }
}

#[derive(Default)]
pub(super) struct QuestionIndex {
    tools: IndexMap<String, Rc<QuestionTool>>,
    occurrences: IndexMap<String, Rc<QuestionTool>>,
}

struct QuestionTool {
    questions: Vec<AskUserQuestionPrompt>,
    secret: bool,
}

impl QuestionTool {
    fn question(&self, id: &str) -> Option<&AskUserQuestionPrompt> {
        self.questions.iter().find(|question| question.id == id)
    }
}

impl QuestionIndex {
    pub(super) fn remember(&mut self, message: &Value) {
        let (tool, occurrence) = if message["type"] == "permission-request" {
            (
                &message["requestedTool"],
                identifier(message.get("permissionOccurrenceId")),
            )
        } else {
            (message, None)
        };
        if !matches!(
            tool["type"].as_str(),
            Some("ask-user-question-tool-use" | "cursor-ask-question-tool-use")
        ) {
            return;
        }
        let raw = &tool["questions"];
        let mut questions = as_ask_user_questions(raw);
        let mut ids = IndexSet::new();
        questions.retain(|q| !q.id.is_empty() && ids.insert(q.id.clone()));
        let tool_id = identifier(tool.get("toolId"));
        if questions.is_empty() {
            if let Some(id) = tool_id {
                self.tools.swap_remove(id);
            }
            if let Some(id) = occurrence {
                self.occurrences.swap_remove(id);
            }
            return;
        }
        let mut secret = false;
        for row in raw
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| q["isSecret"] == true)
        {
            secret = true;
            if let Some(id) = identifier(row.get("id"))
                && let Some(index) = ids.get_index_of(id)
            {
                questions[index].is_secret = Some(true);
            }
        }
        let set = Rc::new(QuestionTool { questions, secret });
        if let Some(id) = tool_id {
            self.tools.insert(id.into(), set.clone());
        }
        if let Some(id) = occurrence {
            self.occurrences.insert(id.into(), set);
        }
    }

    pub(super) fn for_tool(&self, id: &str) -> &[AskUserQuestionPrompt] {
        self.tools.get(id).map_or(&[], |set| &set.questions)
    }

    pub(super) fn for_occurrence(&self, id: &str) -> &[AskUserQuestionPrompt] {
        self.occurrences.get(id).map_or(&[], |set| &set.questions)
    }
}

pub fn withhold_execution_context(message: Value) -> Value {
    ShareRedaction::default().withhold(message)
}

impl ShareRedaction {
    pub(super) fn learn(&mut self, message: &Value) {
        self.learn_work_ids(message);
        let tool = if message["type"] == "permission-request" {
            &message["requestedTool"]
        } else {
            message
        };
        if tool["type"] == "codex-subagent-tool-use" {
            if let Some(id) = identifier(tool.get("toolId")) {
                self.codex_tools.insert(id.to_owned());
            }
            let details = &tool["details"];
            if let Some(target) = details["target"].as_str() {
                self.learn_agent(target);
            }
            for id in details["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                self.learn_agent(id);
            }
            self.learn_states(&details["agentStates"]);
        } else if message["type"] == "tool-result"
            && identifier(message.get("toolId")).is_some_and(|id| self.codex_tools.contains(id))
        {
            self.learn_result_agents(&message["content"]);
        }
    }

    fn learn_states(&mut self, states: &Value) {
        if let Some(states) = states.as_object() {
            for id in states.keys() {
                self.learn_agent(id);
            }
        }
    }

    fn learn_result_agents(&mut self, value: &Value) {
        match value {
            Value::String(text) if text.trim_start().starts_with(['{', '[']) => {
                if let Ok(parsed) = garcon_js::json::from_str::<Value>(text) {
                    self.learn_result_agents(&parsed);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.learn_result_agents(item);
                }
            }
            Value::Object(fields) => {
                for (key, value) in fields {
                    if matches!(
                        key.as_str(),
                        "agent_id" | "agentId" | "thread_id" | "threadId"
                    ) && let Some(id) = value.as_str()
                    {
                        self.learn_agent(id);
                    }
                    if matches!(key.as_str(), "status" | "agentStates" | "agentsStates") {
                        self.learn_states(value);
                    }
                    if is_thread_id(key)
                        && value
                            .as_object()
                            .is_some_and(|state| state.contains_key("status"))
                    {
                        self.learn_agent(key);
                    }
                    self.learn_result_agents(value);
                }
            }
            _ => (),
        }
    }

    fn learn_agent(&mut self, id: &str) {
        if is_thread_id(id) {
            let label = format!("Agent {}", self.agents.len() + 1);
            self.agents.entry(id.to_ascii_lowercase()).or_insert(label);
        }
    }

    fn learn_work_ids(&mut self, value: &Value) {
        match value {
            Value::String(text) => self.learn_work_text(text),
            Value::Array(items) => {
                for item in items {
                    self.learn_work_ids(item);
                }
            }
            Value::Object(fields) => {
                for (key, value) in fields {
                    self.learn_work_text(key);
                    self.learn_work_ids(value);
                }
            }
            _ => (),
        }
    }

    fn learn_work_text(&mut self, text: &str) {
        for (_, id) in work_id_spans(text) {
            self.work.remember(id);
        }
    }

    pub(super) fn withhold(&mut self, mut message: Value) -> Value {
        self.questions.remember(&message);
        if let Some(object) = message.as_object_mut() {
            match kind(object) {
                "command-output" => {
                    object.insert("context".into(), Value::Null);
                }
                "command-result" => {
                    if let Some(cwd) = object
                        .get_mut("result")
                        .and_then(Value::as_object_mut)
                        .and_then(|result| result.get_mut("cwd"))
                        && cwd["kind"] == "reported"
                    {
                        *cwd = serde_json::json!({"kind":"withheld"});
                    }
                }
                "garcon-script-tool-use"
                | "mcp-tool-use"
                | "external-tool-use"
                | "request-permissions-tool-use"
                | "unknown-tool-use" => withhold_tool_arguments(object),
                "codex-subagent-tool-use" => self.omit_thread_internals(object),
                "tool-result" => self.withhold_tool_result(object),
                "permission-request" => {
                    if let Some(tool) = object
                        .get_mut("requestedTool")
                        .and_then(Value::as_object_mut)
                    {
                        withhold_tool_arguments(tool);
                        if kind(tool) == "codex-subagent-tool-use" {
                            self.omit_thread_internals(tool);
                        }
                    }
                }
                "permission-resolved" => self.withhold_question_response(object),
                "agent-switch" => {
                    object.remove("fromExecutorId");
                    object.remove("toExecutorId");
                }
                "transcript-notice" => {
                    if let Some(detail) = object.get_mut("detail").and_then(Value::as_object_mut)
                        && detail.remove("fromRunId").is_some()
                    {
                        object.remove("detail");
                    }
                    withhold_ticket_executor_assignee(object);
                }
                _ => (),
            }
        }

        message
    }

    fn withhold_tool_result(&self, message: &mut Map<String, Value>) {
        if let Some(script) = message.get_mut("content").and_then(Value::as_object_mut)
            && kind(script) == "garcon-script-result"
        {
            script.remove("executorId");
        }
        let tool = identifier(message.get("toolId")).and_then(|id| self.questions.tools.get(id));
        if let Some(content) = message.get_mut("content")
            && (tool.is_some() || looks_like_answer(content))
        {
            rebuild_answer(content, tool.map(Rc::as_ref));
        }
    }

    fn withhold_question_response(&self, message: &mut Map<String, Value>) {
        let tool = identifier(message.get("permissionOccurrenceId"))
            .and_then(|id| self.questions.occurrences.get(id));
        if let Some(response) = message.get_mut("questionResponse")
            && !response.is_null()
        {
            rebuild_answer(response, tool.map(Rc::as_ref));
        }
    }

    fn omit_thread_internals(&mut self, tool: &mut Map<String, Value>) {
        if let Some(details) = tool.get_mut("details").and_then(Value::as_object_mut) {
            if let Some(Value::String(thread)) = details.remove("threadId") {
                self.learn_agent(&thread);
            }
            details.remove("sourceFingerprint");
        }
    }

    pub(super) fn replace_agents(&self, value: &mut Value) {
        if self.agents.is_empty() && self.work.is_empty() {
            return;
        }
        match value {
            Value::String(text) => {
                if let Some(public) = self.renamed(text) {
                    *text = public;
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.replace_agents(item);
                }
            }
            Value::Object(fields) => {
                let entries = std::mem::take(fields);
                for (key, mut value) in entries {
                    let key = self.renamed(&key).unwrap_or(key);
                    self.replace_agents(&mut value);
                    fields.insert(key, value);
                }
            }
            _ => (),
        }
    }

    pub(super) fn renamed(&self, text: &str) -> Option<String> {
        let threads = self.renamed_threads(text);
        let work = self.work.renamed(threads.as_deref().unwrap_or(text));
        work.or(threads)
    }

    fn renamed_threads(&self, text: &str) -> Option<String> {
        if self.agents.is_empty() || text.len() < THREAD_ID_LENGTH {
            return None;
        }
        let mut public = String::new();
        let mut end = 0;
        let mut index = 0;
        while index <= text.len() - THREAD_ID_LENGTH {
            let Some(label) = thread_id_at(text, index).and_then(|id| self.agent_label(id)) else {
                index += 1;
                continue;
            };
            public.push_str(&text[end..index]);
            public.push_str(label);
            index += THREAD_ID_LENGTH;
            end = index;
        }
        (end > 0).then(|| {
            public.push_str(&text[end..]);
            public
        })
    }

    fn agent_label(&self, id: &str) -> Option<&str> {
        let mut key = [0; THREAD_ID_LENGTH];
        key.copy_from_slice(id.as_bytes());
        key.make_ascii_lowercase();
        self.agents
            .get(std::str::from_utf8(&key).ok()?)
            .map(String::as_str)
    }
}

fn kind(fields: &Map<String, Value>) -> &str {
    fields
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn identifier(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn looks_like_answer(content: &Value) -> bool {
    if let Some(text) = content.as_str() {
        return text.trim_start().starts_with('{')
            && garcon_js::json::from_str::<Value>(text)
                .is_ok_and(|parsed| looks_like_answer(&parsed));
    }
    content["type"] == "ask-user-question-response"
        || content.get("answers").is_some()
        || content.get("textAnswers").is_some()
        || content.get("toolUseResult").is_some_and(looks_like_answer)
}

fn rebuild_answer(content: &mut Value, tool: Option<&QuestionTool>) {
    if tool.is_some_and(|tool| !tool.secret) {
        return;
    }
    let response = normalize_ask_user_question_decision_response(content);
    if matches!(
        response,
        Some(AskUserQuestionDecisionResponse::Skipped { .. })
    ) {
        return;
    }
    let mut answers = Vec::new();
    if let Some(tool) = tool {
        let mut stored = match response {
            Some(AskUserQuestionDecisionResponse::Answered { answers }) => answers
                .into_iter()
                .map(|answer| (answer.question_id.clone(), answer))
                .collect(),
            _ => stored_answers(content, tool),
        };
        if stored.is_empty() && empty_native_answers(content) {
            *content = serde_json::json!({"type":"ask-user-question-response","outcome":"skipped"});
            return;
        }
        for question in &tool.questions {
            let answer = stored.swap_remove(&question.id);
            answers.push(if question.is_secret == Some(true) {
                withheld_answer(&question.id)
            } else {
                answer.unwrap_or_else(|| empty_answer(&question.id))
            });
        }
        answers.extend((0..stored.len()).map(|index| withheld_answer(&unknown_question(index))));
    }
    if answers.is_empty() {
        answers.push(withheld_answer("withheld"));
    }
    *content = serde_json::json!({"type":"ask-user-question-response","outcome":"answered","answers":answers});
}

fn empty_native_answers(content: &Value) -> bool {
    let mut found = false;
    for container in [content, &content["toolUseResult"]] {
        for key in ["answers", "textAnswers"] {
            if let Some(value) = container.get(key) {
                if !value.as_object().is_some_and(Map::is_empty) {
                    return false;
                }
                found |= key == "answers";
            }
        }
    }
    found
}

fn stored_answers(
    content: &Value,
    tool: &QuestionTool,
) -> IndexMap<String, AskUserQuestionAnswerPayload> {
    let mut stored = IndexMap::new();
    for container in [&content["toolUseResult"], content] {
        let Some(answers) = container.get("answers").and_then(Value::as_object) else {
            continue;
        };
        for (id, value) in answers {
            if stored.contains_key(id) {
                continue;
            }
            let Some(question) = tool.question(id) else {
                stored.insert(id.clone(), withheld_answer(id));
                continue;
            };
            if let Some(values) = native_values(value) {
                let note = container
                    .get("textAnswers")
                    .and_then(|notes| notes.get(id))
                    .and_then(Value::as_str);
                stored.insert(id.clone(), native_answer(question, &values, note));
            }
        }
    }
    stored
}

fn native_values(value: &Value) -> Option<Vec<&str>> {
    match value {
        Value::String(text) => Some(vec![text.as_str()]),
        Value::Array(values) => values.iter().map(|value| value.as_str()).collect(),
        Value::Object(fields) => native_values(fields.get("answers")?),
        _ => None,
    }
}

fn native_answer(
    question: &AskUserQuestionPrompt,
    values: &[&str],
    note: Option<&str>,
) -> AskUserQuestionAnswerPayload {
    let mut selected_option_ids = Vec::new();
    let mut text = Vec::new();
    let (values, note) = if let [label, encoded] = values
        && note.is_none()
        && let Some(note) = encoded.strip_prefix(USER_NOTE_PREFIX)
    {
        if question.options.iter().any(|o| o.label == *label) {
            (&values[..1], Some(note))
        } else if *label == "None of the above" {
            (&values[..0], Some(note))
        } else {
            (values, None)
        }
    } else {
        (values, note)
    };
    for value in values {
        if let Some(option) = question.options.iter().find(|o| o.label == *value) {
            if !selected_option_ids.contains(&option.id) {
                selected_option_ids.push(option.id.clone());
            }
        } else if question.allow_free_text == Some(true) || question.allow_notes == Some(true) {
            text.push(*value);
        }
    }
    text.extend(note);
    let text = text.join("\n");
    AskUserQuestionAnswerPayload {
        question_id: question.id.clone(),
        selected_option_ids,
        text: (!trim(&text).is_empty() && text.len() <= ASK_USER_QUESTION_TEXT_MAX_BYTES)
            .then_some(text),
    }
}

fn withheld_answer(id: &str) -> AskUserQuestionAnswerPayload {
    AskUserQuestionAnswerPayload {
        question_id: id.to_owned(),
        selected_option_ids: Vec::new(),
        text: Some(ANSWER_WITHHELD.into()),
    }
}

fn empty_answer(id: &str) -> AskUserQuestionAnswerPayload {
    AskUserQuestionAnswerPayload {
        question_id: id.to_owned(),
        selected_option_ids: Vec::new(),
        text: None,
    }
}

fn unknown_question(index: usize) -> String {
    if index == 0 {
        "withheld".into()
    } else {
        format!("withheld-{}", index + 1)
    }
}

fn is_thread_id(value: &str) -> bool {
    value.len() == THREAD_ID_LENGTH
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn thread_id_at(text: &str, index: usize) -> Option<&str> {
    let candidate = text.get(index..index + THREAD_ID_LENGTH)?;
    is_thread_id(candidate).then_some(candidate)
}

fn work_id_spans(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut index = 0;
    std::iter::from_fn(move || {
        while index < text.len() {
            let start = index;
            index += 1;
            if let Some(id) = work_id_at(text, start) {
                index = start + id.len();
                return Some((start, id));
            }
        }
        None
    })
}

fn work_id_at(text: &str, index: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if index > 0 && is_word_byte(bytes[index - 1]) {
        return None;
    }
    let tail = bytes.get(index..)?;
    for prefix in WORK_PREFIXES {
        if !tail.starts_with(prefix.as_bytes()) {
            continue;
        }
        let body = index + prefix.len();
        let first = bytes.get(body..body + 12)?;
        if !first
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            continue;
        }
        let second = bytes.get(body + 12..body + WORK_ID_BODY_LENGTH)?;
        if !second.iter().all(|byte| byte.is_ascii_alphanumeric()) {
            continue;
        }
        let mut end = body + WORK_ID_BODY_LENGTH;
        if *prefix == "ses_aut_" {
            if bytes.get(end) != Some(&b'_') {
                continue;
            }
            let run = end + 1;
            let digits = bytes
                .get(run..)?
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits == 0 {
                continue;
            }
            end = run + digits;
        }
        if bytes.get(end).is_some_and(|byte| is_word_byte(*byte)) {
            continue;
        }
        return text.get(index..end);
    }
    None
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

fn withhold_tool_arguments(tool: &mut Map<String, Value>) {
    match kind(tool) {
        "garcon-script-tool-use" => {
            tool.insert(
                "source".into(),
                serde_json::json!({"unavailable":"redacted"}),
            );
        }
        "mcp-tool-use" | "external-tool-use" => {
            tool.insert("input".into(), serde_json::json!({}));
        }
        "request-permissions-tool-use" => {
            tool.insert("permissions".into(), serde_json::json!({}));
        }
        "unknown-tool-use"
            if tool
                .get("rawName")
                .and_then(Value::as_str)
                .is_some_and(|name| name.starts_with("mcp__")) =>
        {
            tool.insert("input".into(), serde_json::json!({}));
        }
        _ => (),
    }
}

fn withhold_ticket_executor_assignee(notice: &mut Map<String, Value>) {
    let has_executor = ticket_notice_has_executor(notice);
    let Some(mut outcome) = notice.get("detail").and_then(parse_ticket_command_outcome) else {
        if has_executor {
            generic_ticket_notice(notice);
        }
        return;
    };
    let Some(filters) = outcome
        .identity
        .context
        .as_mut()
        .and_then(|context| context.filters.as_mut())
    else {
        if has_executor {
            generic_ticket_notice(notice);
        }
        return;
    };
    if !matches!(
        filters.assignee,
        Some(TicketAssignee::Owner(TicketOwner::Executor { .. }))
    ) {
        if has_executor {
            generic_ticket_notice(notice);
        }
        return;
    }
    filters.assignee = None;
    let Ok(detail) = serde_json::to_value(&outcome) else {
        generic_ticket_notice(notice);
        return;
    };
    let content = ticket_command_notice_text(&outcome);
    notice.insert("detail".into(), detail);
    notice.insert("content".into(), Value::String(content));
}

fn ticket_notice_has_executor(notice: &Map<String, Value>) -> bool {
    notice.get("detail").is_some_and(has_executor_id)
        || notice
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|content| content.contains("assignee \"executor "))
}

fn has_executor_id(value: &Value) -> bool {
    match value {
        Value::Object(object) => object
            .iter()
            .any(|(key, value)| key == "executorId" || has_executor_id(value)),
        Value::Array(values) => values.iter().any(has_executor_id),
        _ => false,
    }
}

fn generic_ticket_notice(notice: &mut Map<String, Value>) {
    notice.remove("detail");
    notice.insert(
        "content".into(),
        Value::String(TICKET_NOTICE_WITHHELD.into()),
    );
}
