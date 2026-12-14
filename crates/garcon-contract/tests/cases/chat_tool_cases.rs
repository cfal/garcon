use garcon_cases::{
    CaseError, markers, replay_with_expected_wildcards, round_tripped, text, unknown,
};
use garcon_js::json::{Opaque, as_number};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use garcon_contract::{
    ask_user_question_response, async_user_questions, chat_message_coercion, chat_types,
    tool_result_content, tool_result_message,
};

fn json_value(value: impl Serialize) -> Value {
    garcon_js::json::from_str(&serde_json::to_string(&value).unwrap()).unwrap()
}

fn optional_value(value: Option<impl Serialize>) -> Value {
    value.map_or_else(markers::undefined, json_value)
}

fn typed<T: DeserializeOwned>(function: &str, value: Option<&Value>) -> Result<T, CaseError> {
    let value = unknown(function, value)?;
    serde_json::from_value(value.into_owned()).map_err(|_| CaseError::unhandled(function))
}

fn run(suite: &str, dispatch: impl Fn(&str, &[Value]) -> Result<Value, CaseError>) {
    run_with_refusal_wildcards(suite, 0, dispatch);
}

fn question_reply_error(error: async_user_questions::InvalidAsyncQuestionReply) -> CaseError {
    use async_user_questions::InvalidAsyncQuestionReply;
    let variant = match error {
        InvalidAsyncQuestionReply::Reply => "Reply",
        InvalidAsyncQuestionReply::Source => "Source",
    };
    CaseError::new("TypeError", error.to_string()).with_property("variant", variant)
}

fn run_with_refusal_wildcards(
    suite: &str,
    count: usize,
    dispatch: impl Fn(&str, &[Value]) -> Result<Value, CaseError>,
) {
    let cases = format!("{}/tests/cases/common/{suite}", env!("CARGO_MANIFEST_DIR"));
    let stats = replay_with_expected_wildcards(cases, count, dispatch);
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, count);
}

#[test]
fn chat_tool_use_cases_match() {
    use chat_types::*;
    run("chat-types-tool-use", |function, args| match function {
        "parseChatMessage" => {
            let value = unknown(function, args.first())?;
            let parsed = parse_tool_use_message(&value);
            Ok(json!(serde_json::to_string(&parsed).unwrap()))
        }
        "isToolUseMessage" => {
            let value = unknown(function, args.first())?;
            Ok(json!(
                value["type"]
                    .as_str()
                    .is_some_and(ToolUseChatMessage::has_type)
            ))
        }
        "codexSubagentSourceFingerprint" => {
            if let Some(value) = args.first()
                && markers::kind(value) == Some("utf16")
            {
                let units: Vec<u16> = serde_json::from_value(value["value"].clone())
                    .map_err(|_| CaseError::unhandled(function))?;
                return Ok(json!(codex_subagent_source_fingerprint_utf16(&units)));
            }
            let content =
                text(function, args.first())?.ok_or_else(|| CaseError::unhandled(function))?;
            Ok(json!(codex_subagent_source_fingerprint(content)))
        }
        _ => Err(CaseError::unhandled(function)),
    });
}

#[test]
fn chat_message_coercion_cases_match() {
    use chat_message_coercion::*;
    run("chat-message-coercion", |function, args| {
        let value = unknown(function, args.first())?;
        Ok(match function {
            "str" => json!(str(&value)),
            "asCodexSubagentInputItems" => optional_value(as_codex_subagent_input_items(&value)),
            "asOptionalString" => optional_value(as_optional_string(&value)),
            "asOptionalStringArray" => optional_value(as_optional_string_array(&value)),
            "asOptionalNumber" => as_optional_number(&value)
                .map_or_else(markers::undefined, |number| markers::number(number.0)),
            "asRecord" => json_value(Opaque::from_value(Value::Object(as_record(&value).clone()))),
            "parseChatMessageMetadata" => optional_value(
                parse_chat_message_metadata(&value)
                    .map_err(|error| CaseError::new("TypeError", error.to_string()))?,
            ),
            "asStringArray" => optional_value(as_string_array(&value)),
            "asChatImages" => optional_value(as_chat_images(&value)),
            "asAllowedPrompts" => optional_value(as_allowed_prompts(&value)),
            "asOptionalBoolean" => optional_value(as_optional_boolean(&value)),
            "asAskUserQuestions" => json_value(as_ask_user_questions(&value)),
            "asOptionalChanges" => optional_value(as_optional_changes(&value)),
            _ => return Err(CaseError::unhandled(function)),
        })
    });
}

#[test]
fn async_user_question_cases_match() {
    use async_user_questions::*;
    run_with_refusal_wildcards(
        "async-user-questions",
        48,
        |function, args| match function {
            "parseAsyncQuestionSet" => {
                let value = unknown(function, args.first())?;
                Ok(optional_value(parse_async_question_set(&value)))
            }
            "parseAsyncQuestionReply" => {
                let value = round_tripped(function, args.first())?;
                parse_async_question_reply(value.as_deref())
                    .map(optional_value)
                    .map_err(question_reply_error)
            }
            "asyncQuestionReplyText" => {
                let reply: AsyncQuestionReply = typed(function, args.first())?;
                Ok(json!(async_question_reply_text(&reply)))
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
}

mod async_question_titles {
    use super::*;
    use async_user_questions::{async_question_reply_text, parse_async_question_reply};
    use chat_types::parse_chat_message;
    use garcon_contract::{
        chat_command_contracts::*, garcon_commands::extract_garcon_commands,
        self_handoff_contracts::SelfHandoffRunCommandRequest,
    };

    fn deserialize_error<T: DeserializeOwned>(value: &Value) -> Option<String> {
        serde_json::from_value::<T>(value.clone())
            .err()
            .map(|error| error.to_string())
    }

    fn question() -> Value {
        json!({"id": "question-1", "prompt": "Which environment?", "options": [{"id": "option-0", "label": "Staging"}], "allowFreeText": true})
    }

    fn questions() -> Value {
        json!({"id": "message-1", "questions": [question()]})
    }

    fn reply() -> Value {
        json!({"questionId": "question-1", "question": "Which environment?", "answer": "  Staging\nOnly tests.  ",
            "source": {"chatId": "1000000000000001", "transcriptViewId": "view-1", "ordinal": 3}})
    }

    #[test]
    fn does_not_execute_in_band_commands_quoted_in_a_structured_question() {
        let input = json!({"type": "assistant-message", "timestamp": "now", "content": "<garcon-get-chat-id />", "questions": questions()});
        let parsed = parse_chat_message(&input).unwrap().unwrap();
        assert_eq!(json!(parsed)["questions"], questions());
        assert!(extract_garcon_commands(&parsed).is_none());
    }

    #[test]
    fn round_trips_assistant_questions_and_readable_user_replies_without_permission_data() {
        let at = "2026-01-01T00:00:00Z";
        let assistant = json!({"type": "assistant-message", "timestamp": at, "content": "Fallback text", "questions": questions()});
        assert_eq!(json!(parse_chat_message(&assistant).unwrap()), assistant);
        let reply = reply();
        let content =
            async_question_reply_text(&parse_async_question_reply(Some(&reply)).unwrap().unwrap());
        assert_eq!(content, "> Which environment?\n\n  Staging\nOnly tests.  ");
        let user = json!({"type": "user-message", "timestamp": at, "content": content, "metadata": {"questionReply": reply}});
        assert_eq!(json!(parse_chat_message(&user).unwrap()), user);
    }

    #[test]
    fn degrades_malformed_optional_question_data_to_assistant_text() {
        let single = question();
        let mut private = single.clone();
        private["isSecret"] = json!(true);
        let mut oversized = single.clone();
        oversized["prompt"] = json!("x".repeat(16385));
        let mut repeated_option = single.clone();
        let option = &single["options"][0];
        repeated_option["options"] = json!([option, option]);
        let assistant =
            json!({"type": "assistant-message", "timestamp": "now", "content": "Keep this"});
        for questions in [
            json!({}),
            json!({"id": "message-1", "questions": []}),
            json!({"id": "message-1", "questions": [single, single]}),
            json!({"id": "message-1", "questions": [private]}),
            json!({"id": "message-1", "questions": [oversized]}),
            json!({"id": "message-1", "questions": [repeated_option]}),
        ] {
            let mut input = assistant.clone();
            input["questions"] = questions;
            assert_eq!(json!(parse_chat_message(&input).unwrap()), assistant);
        }
    }

    #[test]
    fn preserves_typed_correlation_only_on_ownership_fenced_direct_run_and_steer() {
        let reply = reply();
        let command =
            async_question_reply_text(&parse_async_question_reply(Some(&reply)).unwrap().unwrap());
        let req = json!({"chatId": "1000000000000001", "transcriptViewId": "view-1", "ordinal": 3,
            "clientRequestId": "request-1", "clientMessageId": "message-1", "expectedAgentId": "codex",
            "expectedAgentOwnershipEpoch": "owner-1", "questionReply": reply});
        let mut run = req.clone();
        run["command"] = json!(command);
        let run_request =
            |run: &Value| serde_json::from_value::<AgentRunCommandRequest>(run.clone());
        let steer_request =
            |steer: &Value| serde_json::from_value::<SteerCommandRequest>(steer.clone());
        assert_eq!(json!(run_request(&run).unwrap())["questionReply"], reply);
        let mut different = run.clone();
        different["command"] = json!("Different text");
        let unanchored = deserialize_error::<AgentRunCommandRequest>(&different).unwrap();
        let image = json!([{"data": "data:image/png;base64,iVBORw0K", "name": "screen.png", "mimeType": "image/png"}]);
        let handoff = json!({"target": {"agentId": "claude", "model": "fixture"}, "expectedAgentOwnershipEpoch": "owner-2"});
        let presentation = json!({"origin": "cli", "style": "error", "title": "Blocker"});
        for (key, value) in [
            ("images", image),
            ("handoff", handoff),
            ("userMessagePresentation", presentation.clone()),
        ] {
            let mut invalid = run.clone();
            invalid[key] = value;
            assert_eq!(
                deserialize_error::<AgentRunCommandRequest>(&invalid).as_ref(),
                Some(&unanchored),
                "{key}"
            );
        }
        let mut steer = req;
        steer["content"] = json!(command);
        let parsed = json!(steer_request(&steer).unwrap());
        assert_eq!(parsed["questionReply"], reply);
        assert_eq!(parsed["expectedAgentOwnershipEpoch"], "owner-1");
        for key in ["expectedAgentId", "expectedAgentOwnershipEpoch"] {
            let mut invalid = run.clone();
            invalid.as_object_mut().unwrap().remove(key);
            assert_eq!(
                deserialize_error::<AgentRunCommandRequest>(&invalid).as_ref(),
                Some(&unanchored),
                "{key}"
            );
            let mut invalid = steer.clone();
            invalid.as_object_mut().unwrap().remove(key);
            assert_eq!(
                deserialize_error::<SteerCommandRequest>(&invalid).as_ref(),
                Some(&unanchored),
                "{key}"
            );
        }
        for (key, value) in [
            ("whenTurnUnavailable", json!("queue")),
            ("handoff", Value::Null),
            ("images", json!(["x"])),
            ("userMessagePresentation", presentation),
            ("content", json!("Different text")),
        ] {
            let mut invalid = steer.clone();
            invalid[key] = value;
            assert_eq!(
                deserialize_error::<SteerCommandRequest>(&invalid).as_ref(),
                Some(&unanchored),
                "{key}"
            );
        }
        for (key, value) in [
            ("chatId", json!("1000000000000002")),
            ("transcriptViewId", json!("view-2")),
        ] {
            let mut invalid = steer.clone();
            invalid["questionReply"]["source"][key] = value;
            assert_eq!(
                deserialize_error::<SteerCommandRequest>(&invalid).as_ref(),
                Some(&unanchored),
                "{key}"
            );
        }

        let mut other = steer;
        other["command"] = json!(command);
        other["entryId"] = json!("entry-1");
        other["expectedRevision"] = json!(1);
        other["expectedReorderRevision"] = json!(0);
        for failure in [
            deserialize_error::<QueueEntryCreateCommandRequest>(&other),
            deserialize_error::<QueueEntryReplaceCommandRequest>(&other),
            deserialize_error::<QueueEntrySteerCommandRequest>(&other),
            deserialize_error::<StartChatCommandRequest>(&other),
            deserialize_error::<ForkRunCommandRequest>(&other),
            deserialize_error::<SelfHandoffRunCommandRequest>(&other),
        ] {
            assert!(failure.unwrap().contains("direct run or steer"));
        }
    }
}

#[test]
fn ask_user_question_response_cases_match() {
    use ask_user_question_response::*;
    run(
        "ask-user-question-response",
        |function, args| match function {
            "normalizeAskUserQuestionDecisionResponse" => {
                let value = unknown(function, args.first())?;
                Ok(json_value(normalize_ask_user_question_decision_response(
                    &value,
                )))
            }
            "isAskUserQuestionId" => {
                let value = unknown(function, args.first())?;
                Ok(json!(is_ask_user_question_id(&value)))
            }
            "askUserQuestionAnswersValidationError" => {
                let questions: Vec<chat_message_coercion::AskUserQuestionPrompt> =
                    typed(function, args.first())?;
                let answers: Vec<AskUserQuestionAnswerPayload> = typed(function, args.get(1))?;
                Ok(json!(ask_user_question_answers_validation_error(
                    &questions, &answers
                )))
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
}

#[test]
fn ask_user_question_decisions_match() {
    use ask_user_question_response::*;

    #[derive(Deserialize)]
    #[serde(tag = "outcome", rename_all = "lowercase")]
    enum Decision {
        Answered {
            answers: Vec<AskUserQuestionAnswerPayload>,
        },
        Skipped {
            reason: Option<String>,
        },
    }

    run(
        "ask-user-question-decisions",
        |function, args| match function {
            "askUserQuestionDecisionValidationError" => {
                let raw = unknown(function, args.first())?;
                let tool = chat_types::parse_tool_use_message(&raw)
                    .ok_or_else(|| CaseError::unhandled(function))?;
                let allow = args
                    .get(1)
                    .and_then(Value::as_bool)
                    .ok_or_else(|| CaseError::unhandled(function))?;
                let decision = match typed(function, args.get(2))? {
                    Decision::Answered { answers } => {
                        AskUserQuestionDecisionResponse::Answered { answers }
                    }
                    Decision::Skipped { reason } => {
                        AskUserQuestionDecisionResponse::Skipped { reason }
                    }
                };
                Ok(json!(ask_user_question_decision_validation_error(
                    &tool, allow, &decision
                )))
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
}

#[test]
fn tool_result_content_cases_match() {
    use tool_result_content::*;
    run("tool-result-content", |function, args| {
        let value = unknown(function, args.first())?;
        Ok(match function {
            "isPlainTextPart" => json!(is_plain_text_part(&value)),
            "toolResultTextPart" => json_value(tool_result_text_part(&value).map(|part| part.raw)),
            "plainToolResultTextPart" => {
                json_value(plain_tool_result_text_part(&value).map(|part| part.raw))
            }
            "isEmptyToolResult" => {
                let limits = round_tripped(function, args.get(1))?;
                let limits = limits.as_deref().map(|value| ToolResultLimits {
                    max_chars: as_number(&value["maxChars"]).unwrap_or(f64::INFINITY),
                    max_blocks: as_number(&value["maxBlocks"]).unwrap_or(f64::INFINITY),
                });
                json!(is_empty_tool_result(&value, limits))
            }
            _ => return Err(CaseError::unhandled(function)),
        })
    });
}

#[test]
fn tool_result_message_cases_match() {
    use tool_result_message::*;
    run("tool-result-message", |function, args| {
        let value = unknown(function, args.first())?;
        Ok(match function {
            "isTextPart" => json!(is_text_part(&value)),
            "toolResultTextPart" => json_value(tool_result_text_part(&value).map(|part| part.raw)),
            "ToolResultMessage.fromData" => {
                let data = value
                    .as_object()
                    .ok_or_else(|| CaseError::unhandled(function))?;
                let result = json_value(ToolResultMessage::from_data(data));
                markers::instance("ToolResultMessage", result.as_object().unwrap().clone())
            }
            _ => return Err(CaseError::unhandled(function)),
        })
    });
}
