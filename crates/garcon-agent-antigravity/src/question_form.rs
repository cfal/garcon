use garcon_agents_acp::event_converter::as_object;
use garcon_contract::ask_user_question_response::{
    ASK_USER_QUESTION_MAX_ANSWERS, ASK_USER_QUESTION_MAX_SELECTED_OPTIONS,
    AskUserQuestionAnswerPayload, AskUserQuestionDecisionResponse,
    ask_user_question_answers_validation_error, is_ask_user_question_id,
    normalize_ask_user_question_decision_response,
};
use garcon_contract::chat_command_contracts::{
    PermissionDecisionPayload, PermissionDecisionResponse,
};
use garcon_contract::chat_message_coercion::{AskUserQuestionOption, AskUserQuestionPrompt};
use garcon_contract::chat_types::ToolUseChatMessage;
use garcon_js::trim;
use serde_json::{Map, Value, json};

pub(crate) const ASK_QUESTION_TOOL: &str = "ask_question";
pub(crate) const ELICITATION_METHOD: &str = "elicitation/create";
const FREE_TEXT_SUFFIX: &str = "_other";
const UNSUPPORTED_CONSTRAINTS: [&str; 8] = [
    "enum",
    "const",
    "minItems",
    "maxItems",
    "minLength",
    "maxLength",
    "pattern",
    "format",
];

type FormResult<T> = Result<T, &'static str>;

pub(crate) struct SettledQuestions {
    pub reply: Value,
    pub transcript: Option<Map<String, Value>>,
}

pub(crate) struct QuestionForm {
    title: Option<String>,
    questions: Vec<AskUserQuestionPrompt>,
}

pub(crate) fn cancelled_reply() -> Value {
    json!({"action": "cancel"})
}

fn nonblank<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !trim(text).is_empty())
}

pub(crate) fn tool_questions(input: &Map<String, Value>) -> Option<Vec<AskUserQuestionPrompt>> {
    input
        .get("questions")?
        .as_array()
        .filter(|questions| (1..=ASK_USER_QUESTION_MAX_ANSWERS).contains(&questions.len()))?
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let question = question.as_object()?;
            let options = question
                .get("options")?
                .as_array()
                .filter(|options| {
                    (1..=ASK_USER_QUESTION_MAX_SELECTED_OPTIONS).contains(&options.len())
                })?
                .iter()
                .enumerate()
                .map(|(index, label)| {
                    Some(AskUserQuestionOption {
                        id: (index + 1).to_string(),
                        label: label
                            .as_str()
                            .filter(|label| !trim(label).is_empty())?
                            .to_owned(),
                        description: None,
                        preview: None,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            let allow_multiple = match question.get("is_multi_select") {
                None => false,
                Some(value) => value.as_bool()?,
            };
            Some(AskUserQuestionPrompt {
                id: format!("q{}", index + 1),
                prompt: nonblank(question, "question")?.to_owned(),
                options,
                header: None,
                allow_multiple: Some(allow_multiple),
                allow_free_text: Some(true),
                allow_notes: None,
                is_secret: None,
            })
        })
        .collect()
}

fn schema_type(schema: &Map<String, Value>) -> Option<&str> {
    schema.get("type").and_then(Value::as_str)
}

fn admits_strings(schema: &Map<String, Value>) -> bool {
    schema.get("type").is_none_or(|kind| kind == "string")
}

fn is_constrained(schema: &Map<String, Value>) -> bool {
    UNSUPPORTED_CONSTRAINTS
        .iter()
        .any(|key| schema.contains_key(*key))
}

fn is_choice(schema: &Map<String, Value>) -> bool {
    match schema_type(schema) {
        Some("string") => schema.contains_key("oneOf"),
        Some("array") => true,
        _ => false,
    }
}

fn choices(entries: Option<&Value>) -> FormResult<Vec<AskUserQuestionOption>> {
    let entries = entries
        .and_then(Value::as_array)
        .filter(|entries| {
            !entries.is_empty() && entries.len() <= ASK_USER_QUESTION_MAX_SELECTED_OPTIONS
        })
        .ok_or("The form question has an unsupported number of options")?;
    let mut options: Vec<AskUserQuestionOption> = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry = as_object(entry);
        if !admits_strings(entry) {
            return Err("The form question has an option that is not text");
        }
        let id = entry
            .get("const")
            .filter(|value| is_ask_user_question_id(value))
            .and_then(Value::as_str)
            .filter(|id| options.iter().all(|option| option.id != *id))
            .ok_or("The form question has an invalid or duplicate option value")?;
        options.push(AskUserQuestionOption {
            id: id.to_owned(),
            label: nonblank(entry, "title")
                .ok_or("The form question has an untitled option")?
                .to_owned(),
            description: None,
            preview: None,
        });
    }
    Ok(options)
}

fn is_free_text_companion(properties: &Map<String, Value>, key: &str) -> bool {
    key.strip_suffix(FREE_TEXT_SUFFIX)
        .and_then(|base| properties.get(base))
        .is_some_and(|base| is_choice(as_object(base)))
}

fn is_plain_text(schema: &Map<String, Value>) -> bool {
    schema_type(schema) == Some("string")
        && schema
            .keys()
            .all(|key| matches!(key.as_str(), "type" | "title" | "description"))
}

fn free_text_field(id: &str) -> String {
    format!("{id}{FREE_TEXT_SUFFIX}")
}

fn parse_choice(
    key: &str,
    schema: &Map<String, Value>,
    allow_free_text: bool,
) -> FormResult<AskUserQuestionPrompt> {
    let multiple = schema_type(schema) == Some("array");
    let entries = if multiple {
        let items = as_object(schema.get("items").unwrap_or(&Value::Null));
        if is_constrained(items) || !admits_strings(items) {
            return Err("The form question has unsupported constraints");
        }
        items.get("anyOf")
    } else {
        schema.get("oneOf")
    };
    Ok(AskUserQuestionPrompt {
        id: key.to_owned(),
        prompt: nonblank(schema, "title")
            .ok_or("The form question has no title")?
            .to_owned(),
        options: choices(entries)?,
        header: None,
        allow_multiple: Some(multiple),
        allow_free_text: Some(allow_free_text),
        allow_notes: None,
        is_secret: None,
    })
}

impl QuestionForm {
    pub(crate) fn parse(params: &Map<String, Value>) -> FormResult<Self> {
        if params.get("mode").and_then(Value::as_str) != Some("form") {
            return Err("Only form elicitation is supported");
        }
        let schema = params
            .get("requestedSchema")
            .and_then(Value::as_object)
            .filter(|schema| schema_type(schema) == Some("object"))
            .ok_or("The elicitation has no object schema")?;
        let optional = schema
            .get("required")
            .is_none_or(|required| required.as_array().is_some_and(Vec::is_empty));
        if !optional {
            return Err("Required form fields are not supported");
        }
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .filter(|properties| properties.len() <= 2 * ASK_USER_QUESTION_MAX_ANSWERS)
            .ok_or("The form has an unsupported number of fields")?;
        let mut questions = Vec::new();
        for (key, property) in properties {
            let property = as_object(property);
            if is_constrained(property) {
                return Err("The form question has unsupported constraints");
            }
            if is_free_text_companion(properties, key) {
                if is_plain_text(property) {
                    continue;
                }
                return Err("The form free-text field has unsupported constraints");
            }
            if !is_choice(property) {
                return Err("The form question type is not supported");
            }
            if questions.len() == ASK_USER_QUESTION_MAX_ANSWERS {
                return Err("The form has too many questions");
            }
            if !is_ask_user_question_id(&Value::from(key.as_str())) {
                return Err("The form question has an invalid name");
            }
            let allow_free_text = properties.contains_key(&free_text_field(key));
            questions.push(parse_choice(key, property, allow_free_text)?);
        }
        if questions.is_empty() {
            return Err("The form has no questions");
        }
        let message = nonblank(params, "message");
        let repeats_prompt = questions.len() == 1 && message == Some(questions[0].prompt.as_str());
        Ok(Self {
            title: message.filter(|_| !repeats_prompt).map(str::to_owned),
            questions,
        })
    }

    pub(crate) fn tool_use(&self, timestamp: &str, tool_id: &str) -> ToolUseChatMessage {
        ToolUseChatMessage::AskUserQuestion {
            timestamp: timestamp.to_owned(),
            tool_id: tool_id.to_owned(),
            title: self.title.clone(),
            questions: self.questions.clone(),
        }
    }

    pub(crate) fn settle(&self, decision: &PermissionDecisionPayload) -> SettledQuestions {
        if !decision.allow {
            return SettledQuestions {
                reply: json!({"action": "decline"}),
                transcript: Some(Map::from_iter([("answers".to_owned(), json!({}))])),
            };
        }
        match submitted_answers(decision).filter(|answers| {
            ask_user_question_answers_validation_error(&self.questions, answers).is_none()
        }) {
            Some(answers) => self.accept(&answers),
            None => SettledQuestions {
                reply: cancelled_reply(),
                transcript: None,
            },
        }
    }

    fn accept(&self, answers: &[AskUserQuestionAnswerPayload]) -> SettledQuestions {
        let mut content = Map::new();
        let mut displayed = Map::new();
        let mut texts = Map::new();
        for question in &self.questions {
            let Some(answer) = answers
                .iter()
                .find(|answer| answer.question_id == question.id)
            else {
                continue;
            };
            let id = &question.id;
            if let Some(text) = &answer.text {
                content.insert(free_text_field(id), json!(text));
                displayed.insert(id.clone(), json!(text));
                texts.insert(id.clone(), json!(text));
                continue;
            }
            let (ids, labels): (Vec<_>, Vec<_>) = question
                .options
                .iter()
                .filter(|option| answer.selected_option_ids.contains(&option.id))
                .map(|option| (option.id.as_str(), option.label.as_str()))
                .unzip();
            if question.allow_multiple == Some(true) {
                content.insert(id.clone(), json!(ids));
                displayed.insert(id.clone(), json!(labels));
            } else {
                content.insert(id.clone(), json!(ids.first()));
                displayed.insert(id.clone(), json!(labels.first()));
            }
        }
        let mut transcript = Map::from_iter([("answers".to_owned(), Value::Object(displayed))]);
        if !texts.is_empty() {
            transcript.insert("textAnswers".to_owned(), Value::Object(texts));
        }
        SettledQuestions {
            reply: json!({"action": "accept", "content": content}),
            transcript: Some(transcript),
        }
    }
}

fn submitted_answers(
    decision: &PermissionDecisionPayload,
) -> Option<Vec<AskUserQuestionAnswerPayload>> {
    let response = match decision.response.as_ref()? {
        PermissionDecisionResponse::Structured(response) => response.clone(),
        PermissionDecisionResponse::Provider(raw) => {
            normalize_ask_user_question_decision_response(raw)?
        }
    };
    match response {
        AskUserQuestionDecisionResponse::Answered { answers } => Some(answers),
        AskUserQuestionDecisionResponse::Skipped { .. } => None,
    }
}

#[cfg(test)]
mod tests;
