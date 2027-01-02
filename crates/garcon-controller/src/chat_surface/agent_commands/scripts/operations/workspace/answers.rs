use super::*;
use garcon_contract::{
    ask_user_question_response::{
        AskUserQuestionAnswerPayload, AskUserQuestionDecisionResponse,
        ask_user_question_answers_validation_error,
    },
    chat_command_contracts::{PermissionDecisionCommandRequest, PermissionDecisionResponse},
    chat_transient_feed::{ChatTransientControlAction, TransientFeedRow},
    chat_types::ToolUseChatMessage,
    script::{ScriptAnswerReceipt, ScriptDecision},
};
use garcon_execution::command_validation_error::CommandValidationError;
use std::cell::Cell;

pub(super) fn request_id(
    server: &str,
    chat: &str,
    row: &TransientFeedRow,
) -> ExecutorResult<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(server, chat, row))?)
    ))
}

fn decision_id() -> String {
    format!("script-permission-{}", uuid::Uuid::new_v4())
}

fn question_preview(
    questions: &[garcon_contract::chat_types::AskUserQuestionPrompt],
    input: &garcon_contract::script::ScriptAnswerQuestion,
) -> Option<String> {
    const CARD_BYTES: usize = 6_000;
    const CUT: &str = "… [truncated]";
    let pair_bytes = CARD_BYTES.checked_div(questions.len())?;
    let field_bytes = pair_bytes.checked_sub("Answer: \nQuestion: \n".len())? / 2;
    let prefix_bytes = field_bytes.checked_sub(CUT.len())?;
    let preview = |text: &str| {
        if text.len() <= field_bytes {
            text.to_owned()
        } else {
            format!("{}{CUT}", &text[..text.floor_char_boundary(prefix_bytes)])
        }
    };
    let mut lines = Vec::new();
    for question in questions {
        let answer = input
            .answers
            .iter()
            .find(|a| a.question_id == question.id)?;
        let value = if question.is_secret == Some(true) {
            "[hidden]".to_owned()
        } else {
            let mut choices: Vec<_> = question
                .options
                .iter()
                .filter(|o| answer.option_ids.contains(&o.id))
                .map(|o| o.label.as_str())
                .collect();
            if let Some(text) = &answer.text {
                choices.push(text);
            }
            let mut value = choices.join(", ");
            if let Some(notes) = &answer.notes {
                value.push_str("\nNotes: ");
                value.push_str(notes);
            }
            value
        };
        lines.push(format!(
            "Answer: {}\nQuestion: {}",
            preview(&value),
            preview(&question.prompt)
        ));
    }
    Some(lines.join("\n"))
}

fn decision(
    call: &ScriptCall,
    tool: &ToolUseChatMessage,
) -> Result<(bool, Option<PermissionDecisionResponse>), String> {
    match (call, tool) {
        (
            ScriptCall::AnswerQuestion(input),
            ToolUseChatMessage::AskUserQuestion { questions, .. },
        ) => {
            let mut answers = Vec::with_capacity(input.answers.len());
            let mut seen = HashSet::new();
            for answer in &input.answers {
                let id = &answer.question_id;
                let Some(question) = questions.iter().find(|q| q.id == *id) else {
                    return Err(format!("Unknown question {id}"));
                };
                if !seen.insert(id) {
                    return Err(format!("Question {id} was answered twice"));
                }
                if answer.text.is_some() && question.allow_free_text != Some(true) {
                    return Err(format!("Question {id} does not accept text"));
                }
                if answer.notes.is_some() && question.allow_notes != Some(true) {
                    return Err(format!("Question {id} does not accept notes"));
                }
                if answer.text.is_some() && !answer.option_ids.is_empty() {
                    return Err(format!("Question {id} requires empty option_ids with text"));
                }
                if answer.notes.is_some() && answer.option_ids.is_empty() {
                    return Err(format!(
                        "Question {id} requires selected options with notes"
                    ));
                }
                answers.push(AskUserQuestionAnswerPayload {
                    question_id: id.clone(),
                    selected_option_ids: answer.option_ids.clone(),
                    text: answer.text.clone().or_else(|| answer.notes.clone()),
                });
            }
            if let Some(q) = questions.iter().find(|q| !seen.contains(&q.id)) {
                return Err(format!("Missing answer for question {}", q.id));
            }
            if let Some(message) = ask_user_question_answers_validation_error(questions, &answers) {
                return Err(message);
            }
            Ok((
                true,
                Some(PermissionDecisionResponse::Structured(
                    AskUserQuestionDecisionResponse::Answered { answers },
                )),
            ))
        }
        (
            _,
            ToolUseChatMessage::GarconScript { .. } | ToolUseChatMessage::AskUserQuestion { .. },
        ) => Err("Expected a pending agent permission.".into()),
        (ScriptCall::AnswerPermission(input), _) => {
            Ok((input.decision == ScriptDecision::Allow, None))
        }
        _ => Err("Expected a pending question.".into()),
    }
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn answer_request(
        &self,
        request: &ScriptHostRequest<'_>,
        chat: &ChatId,
        id: &str,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = request.call.function();
        let index = request.index;
        let fail = |message: &str| {
            error(
                index,
                function.qualified_name(),
                "REQUEST_UNAVAILABLE",
                message,
            )
        };
        let stale = || fail("The request was answered, replaced or is no longer available.");
        let rule = ScriptPermissionKey::AnswerRequests;
        let source = self.preflight(request, &[rule])?;
        if chat.as_str() == request.invocation.origin.ledger_key.chat_id() {
            return Err(fail("Cannot answer a request in the calling chat."));
        }
        let target = read_chat::TranscriptTarget::for_request(&self.scope, request, chat)
            .await
            .ok_or_else(stale)?;
        let snapshot = self.feeds.current_snapshot(chat).ok_or_else(stale)?;
        let row = snapshot
            .rows
            .into_iter()
            .find(|r| request_id(&snapshot.server_instance_id, chat, r).is_ok_and(|v| v == id))
            .ok_or_else(stale)?;
        let tool = &row.message.requested_tool;
        let (allow, response) = decision(&request.call, tool).map_err(|message| fail(&message))?;
        let title = self
            .scope
            .settings
            .chat_name(chat)
            .unwrap_or_else(|| "Untitled chat".into());
        let mut details = vec![format!("{title} ({chat}) on {}", target.executor_id())];
        match (tool, &request.call) {
            (
                ToolUseChatMessage::AskUserQuestion { questions, .. },
                ScriptCall::AnswerQuestion(input),
            ) => {
                details.push(question_preview(questions, input).ok_or_else(stale)?);
            }
            _ => {
                let text = serde_json::to_string(tool).map_err(|_| stale())?;
                if text.len() > crate::script_permissions::broker::APPROVAL_PREVIEW_BYTES {
                    let policy = self.approvals.snapshot(&source).map_err(|_| stale())?;
                    if script_policy_permission(&policy.effective, &[rule])
                        == Ok(ScriptPermissionValue::Ask)
                    {
                        return Err(fail(
                            "The request is too large to show in full. Ask a person to answer it in the other chat.",
                        ));
                    }
                }
                details.push(approval_preview(text));
                details.push(if allow { "Allow once" } else { "Deny" }.into());
            }
        }
        let exact = target.binding(&()).map_err(|_| stale())?;
        let current = target.into_guard(self.scope.clone(), request.replaced.clone());
        let control = ChatTransientControlAction {
            server_instance_id: snapshot.server_instance_id,
            chat_id: chat.to_string(),
            run_id: row.run_id.clone(),
            permission_occurrence_id: row.permission_occurrence_id.clone(),
        };
        let feeds = self.feeds.clone();
        let check = control.clone();
        let open = move || feeds.validate_action(&check).is_ok_and(|live| live == row);
        let authority = self
            .authorize_workspace(request, rule, function.qualified_name(), details, exact)
            .await?;
        if !current() || !open() {
            return Err(stale());
        }
        authority.admit().map_err(|_| stale())?;
        let disclosure = authority.take_disclosure(current).ok_or_else(stale)?;
        let admitted = Rc::new(Cell::new(false));
        let guard = metadata::mutation_guard(
            disclosure.clone(),
            request.prior_disclosure.clone(),
            request.budget.deadline(),
            admitted.clone(),
        );
        let command = PermissionDecisionCommandRequest {
            client_request_id: decision_id(),
            chat_id: chat.clone(),
            permission_occurrence_id: control.permission_occurrence_id.clone(),
            control,
            allow,
            always_allow: false,
            response,
        };
        let delivery = admitted.clone();
        let result = self
            .sessions
            .submit_permission_decision_with_authority(
                command,
                self.agents.clone(),
                self.feeds.clone(),
                Some(Rc::new(move || {
                    if !open() {
                        delivery.set(false);
                        return Err(garcon_interface::domain_error::DomainError::new(
                            ErrorCode::STALE_TRANSCRIPT_VIEW,
                            "The request has changed.",
                            409,
                            false,
                        ));
                    }
                    guard()
                })),
            )
            .await;
        let (answer, status) = match result {
            Ok(_) => {
                let receipt = ScriptAnswerReceipt {
                    chat_id: chat.clone(),
                };
                let result = if function == ScriptFunction::AnswerPermission {
                    ScriptCallResult::AnswerPermission(receipt)
                } else {
                    ScriptCallResult::AnswerQuestion(receipt)
                };
                (Ok(result), ScriptEffectStatus::Accepted)
            }
            Err(ref failure)
                if failure
                    .downcast_ref::<CommandValidationError>()
                    .is_some_and(|e| e.code != ErrorCode::PERMISSION_DECISION_OUTCOME_UNKNOWN) =>
            {
                (
                    Err(error(
                        index,
                        function.qualified_name(),
                        "REQUEST_REJECTED",
                        &failure.to_string(),
                    )),
                    ScriptEffectStatus::Rejected,
                )
            }
            Err(_) if admitted.get() => (
                Err(error(
                    index,
                    function.qualified_name(),
                    "REQUEST_UNKNOWN",
                    "Delivery of the answer could not be confirmed.",
                )),
                ScriptEffectStatus::Unknown,
            ),
            Err(_) => (Err(stale()), ScriptEffectStatus::Rejected),
        };
        Ok(ScriptHostOutcome {
            answer,
            disclosure: Some(disclosure),
            after_result: None,
            effect: Some(workspace_effect(
                index,
                function,
                status,
                Some(chat.to_string()),
            )),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_ids_bind_the_live_request_even_beyond_the_preview() {
        use garcon_contract::{
            chat_transient_feed::TransientFeedRowPosition, chat_types::PermissionRequestMessage,
        };
        let mut row = TransientFeedRow {
            run_id: "run".into(),
            permission_occurrence_id: "permission".into(),
            display_order: 1,
            transcript: TransientFeedRowPosition {
                transcript_view_id: "view".into(),
                after_ordinal: 1,
            },
            message: PermissionRequestMessage {
                timestamp: "now".into(),
                permission_occurrence_id: "permission".into(),
                requested_tool: ToolUseChatMessage::Bash {
                    timestamp: "now".into(),
                    tool_id: "tool".into(),
                    command: "x".repeat(4000),
                    description: None,
                },
                reason: None,
            },
        };
        let id = request_id("server", "chat", &row).unwrap();
        assert_ne!(id, request_id("other", "chat", &row).unwrap());
        assert_ne!(id, request_id("server", "other", &row).unwrap());
        row.run_id.push('2');
        assert_ne!(id, request_id("server", "chat", &row).unwrap());
        row.run_id.pop();
        let ToolUseChatMessage::Bash { command, .. } = &mut row.message.requested_tool else {
            unreachable!()
        };
        command.push('y');
        assert_ne!(id, request_id("server", "chat", &row).unwrap());
    }

    #[test]
    fn decision_attempts_are_distinct() {
        assert_ne!(decision_id(), decision_id());
    }

    #[test]
    fn long_questions_leave_room_for_each_answer() {
        let questions = serde_json::from_value::<Vec<_>>(json!([
            {"id":"a","prompt":"界".repeat(2000),"options":[],"allowFreeText":true},
            {"id":"b","prompt":"x".repeat(4000),"options":[],"allowFreeText":true}
        ]))
        .unwrap();
        let card = |text: &str| {
            let input = serde_json::from_value(json!({
                "chat_id":"1796000000000500","request_id":"id","answers":[
                    {"question_id":"a","option_ids":[],"text":text},
                    {"question_id":"b","option_ids":[],"text":"Second"}
                ]
            }))
            .unwrap();
            question_preview(&questions, &input).unwrap()
        };
        let first = card("Alpha");
        assert_ne!(first, card("Beta"));
        assert!(first.find("Alpha").unwrap() < first.find('界').unwrap());
        assert!(first.contains("Second") && first.len() <= 6000);
    }

    #[tokio::test]
    async fn allow_accepts_question_card_at_answer_limit() {
        let questions = serde_json::from_value::<Vec<_>>(
            json!([{"id":"q","prompt":"Question","options":[],"allowFreeText":true}]),
        )
        .unwrap();
        let input = serde_json::from_value(json!({"chat_id":"1796000000000500","request_id":"id","answers":[{"question_id":"q","option_ids":[],"text":"x".repeat(16*1024)}]})).unwrap();
        let preview = question_preview(&questions, &input).unwrap();
        assert!(preview.contains("truncated"));
        let authority = super::super::tests::workspace_authority_with_details(
            Rc::new(Cell::new(
                garcon_contract::script_permissions::ScriptPermissionValue::Allow,
            )),
            ScriptPermissionKey::AnswerRequests,
            &input,
            &CancellationToken::new(),
            vec!["Target chat".into(), preview],
        )
        .await
        .unwrap();
        authority.admit().unwrap();
    }

    #[test]
    fn secret_text_and_notes_stay_out_of_approval() {
        let questions = serde_json::from_value::<Vec<_>>(json!([{"id":"q","prompt":"Question","options":[{"id":"a","label":"First"}],"isSecret":true}])).unwrap();
        for answer in [
            json!({"question_id":"q","option_ids":[],"text":"private"}),
            json!({"question_id":"q","option_ids":["a"],"notes":"private"}),
        ] {
            let input = serde_json::from_value(
                json!({"chat_id":"1796000000000500","request_id":"id","answers":[answer]}),
            )
            .unwrap();
            let preview = question_preview(&questions, &input).unwrap();
            assert!(!preview.contains("private") && preview.contains("[hidden]"));
        }
    }

    #[test]
    fn validate_question_answers_before_approval() {
        let mut tool = ToolUseChatMessage::AskUserQuestion {
            timestamp: String::new(),
            tool_id: "ask".into(),
            title: None,
            questions: serde_json::from_value(json!([{
                "id":"database", "prompt":"Which database?",
                "options":[{"id":"a","label":"First"},{"id":"b","label":"Second"}]
            }]))
            .unwrap(),
        };
        let submit = |tool: &ToolUseChatMessage, answers| {
            let call = serde_json::from_value(json!({
                "kind":"answer_question", "chat_id":"1796000000000500", "request_id":"id", "answers":answers
            })).unwrap();
            decision(&call, tool)
        };
        let answer = |answers| submit(&tool, answers);
        let valid = json!({"question_id":"database","option_ids":["a"]});
        assert!(matches!(answer(json!([valid])), Ok((true, Some(_)))));
        for invalid in [
            json!([]),
            json!([valid, valid]),
            json!([{"question_id":"database","option_ids":["unknown"]}]),
            json!([{"question_id":"database","option_ids":["a","b"]}]),
        ] {
            assert!(answer(invalid).unwrap_err().contains("database"));
        }
        assert!(
            answer(json!([{"question_id":"other","option_ids":[]}]))
                .unwrap_err()
                .contains("other")
        );
        let free = json!({"question_id":"database","option_ids":[],"text":"Custom"});
        let noted = json!({"question_id":"database","option_ids":["a"],"notes":"For testing"});
        for (field, entry) in [("text", &free), ("notes", &noted)] {
            let error = answer(json!([entry])).unwrap_err();
            assert!(
                error.contains("database") && error.contains(field),
                "{error}"
            );
        }
        let ToolUseChatMessage::AskUserQuestion { questions, .. } = &mut tool else {
            unreachable!()
        };
        questions[0].allow_free_text = Some(true);
        questions[0].allow_notes = Some(true);
        for (entry, expected) in [(free, "Custom"), (noted, "For testing")] {
            let (
                true,
                Some(PermissionDecisionResponse::Structured(
                    AskUserQuestionDecisionResponse::Answered { answers },
                )),
            ) = submit(&tool, json!([entry])).unwrap()
            else {
                panic!()
            };
            assert_eq!(answers[0].text.as_deref(), Some(expected));
        }
        for invalid in [
            json!({"question_id":"database","option_ids":["a"],"text":"Custom"}),
            json!({"question_id":"database","option_ids":[],"notes":"Note"}),
            json!({"question_id":"database","option_ids":[],"text":"Custom","notes":"Note"}),
        ] {
            assert!(
                submit(&tool, json!([invalid]))
                    .unwrap_err()
                    .contains("database")
            );
        }
    }
}
