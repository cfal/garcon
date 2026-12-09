//! Typed decision cases of question responses that the
//! `ask-user-question-response` recording cannot encode.

use garcon_contract::{
    ask_user_question_response::{
        ASK_USER_QUESTION_TEXT_MAX_BYTES, AskUserQuestionAnswerPayload,
        AskUserQuestionDecisionResponse, ask_user_question_decision_validation_error,
        normalize_ask_user_question_decision_response,
    },
    chat_types::{ChatMessage, ToolUseChatMessage, parse_chat_message, parse_tool_use_message},
};
use serde_json::{Value, json};

fn detail() -> Value {
    json!({
        "id": "detail",
        "prompt": "Which detail?",
        "options": [{"id": "preset", "label": "Preset"}],
        "allowFreeText": true,
    })
}

fn tool_wire(questions: Value) -> Value {
    json!({
        "type": "ask-user-question-tool-use",
        "timestamp": "2026-09-08T00:00:00.000Z",
        "toolId": "question",
        "questions": questions,
    })
}

fn question_tool(questions: Value) -> ToolUseChatMessage {
    parse_tool_use_message(&tool_wire(questions)).unwrap()
}

fn answer(id: &str, selected: &[&str], text: Option<&str>) -> AskUserQuestionAnswerPayload {
    AskUserQuestionAnswerPayload {
        question_id: id.to_owned(),
        selected_option_ids: selected.iter().map(|id| (*id).to_owned()).collect(),
        text: text.map(str::to_owned),
    }
}

fn decision(answers: Vec<AskUserQuestionAnswerPayload>) -> AskUserQuestionDecisionResponse {
    AskUserQuestionDecisionResponse::Answered { answers }
}

fn detail_decision(text: Option<&str>, selected: &[&str]) -> AskUserQuestionDecisionResponse {
    decision(vec![answer("detail", selected, text)])
}

fn assert_invalid(
    tool: &ToolUseChatMessage,
    response: &AskUserQuestionDecisionResponse,
    reason: &str,
) {
    let error = ask_user_question_decision_validation_error(tool, true, response).unwrap();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn requires_a_text_capability_and_an_exclusive_answer() {
    let mut detail = detail();
    let tool = question_tool(json!([detail]));
    let free_text = detail_decision(Some("Custom"), &[]);
    assert_eq!(
        ask_user_question_decision_validation_error(&tool, true, &free_text),
        None
    );
    assert_invalid(
        &tool,
        &detail_decision(Some("Custom"), &["preset"]),
        "either text",
    );

    detail["allowFreeText"] = json!(false);
    let restricted = question_tool(json!([detail]));
    assert_invalid(&restricted, &free_text, "does not accept free text");
}

#[test]
fn requires_text_on_free_text_only_questions_not_empty_selections() {
    let mut detail = detail();
    detail["options"] = json!([]);
    let tool = question_tool(json!([detail]));
    assert_invalid(&tool, &detail_decision(None, &[]), "requires text");
    assert_eq!(
        ask_user_question_decision_validation_error(
            &tool,
            true,
            &detail_decision(Some("Custom"), &[])
        ),
        None
    );
}

#[test]
fn round_trips_the_opt_in_notes_capability_and_preserves_selections_with_exact_text() {
    let mut detail = detail();
    detail["allowFreeText"] = json!(false);
    detail["allowNotes"] = json!(true);
    let wire = tool_wire(json!([detail]));
    let parsed = parse_chat_message(&wire).unwrap().unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), wire);
    let ChatMessage::ToolUse(tool) = parsed else {
        panic!("expected an ask-user-question tool");
    };

    let answer = detail_decision(Some("  Only for tests\nKeep the default.  "), &["preset"]);
    assert_eq!(
        normalize_ask_user_question_decision_response(&json!(answer)).unwrap(),
        answer
    );
    assert_eq!(
        ask_user_question_decision_validation_error(&tool, true, &answer),
        None
    );
    assert_invalid(
        &tool,
        &detail_decision(Some("Note without selection"), &[]),
        "does not accept free text",
    );
    assert_invalid(
        &tool,
        &detail_decision(Some("Note"), &["unknown"]),
        "unknown option",
    );
    assert_invalid(
        &tool,
        &detail_decision(Some("   "), &["preset"]),
        "nonblank",
    );
    let oversized = "x".repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES + 1);
    for text in ["", &oversized] {
        let wire = json!(detail_decision(Some(text), &["preset"]));
        assert!(normalize_ask_user_question_decision_response(&wire).is_none());
    }
}

#[test]
fn keeps_option_cardinality_validation_when_notes_are_present() {
    let mut detail = detail();
    detail["allowNotes"] = json!(true);
    detail["options"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "second", "label": "Second"}));
    let answer = detail_decision(Some("Note"), &["preset", "second"]);
    assert_invalid(&question_tool(json!([detail])), &answer, "exactly one");
    detail["allowMultiple"] = json!(true);
    assert_eq!(
        ask_user_question_decision_validation_error(&question_tool(json!([detail])), true, &answer),
        None
    );
}

fn structured_questions() -> Value {
    json!([
        {"id": "mode", "prompt": "Which mode?", "options": [
            {"id": "fast", "label": "Fast"}, {"id": "careful", "label": "Careful"},
        ]},
        {"id": "databases", "prompt": "Which databases?", "options": [
            {"id": "postgres", "label": "Postgres"}, {"id": "sqlite", "label": "SQLite"},
        ], "allowMultiple": true},
        {"id": "confirmation", "prompt": "Continue?", "options": []},
    ])
}

fn structured_answers() -> Vec<AskUserQuestionAnswerPayload> {
    vec![
        answer("mode", &["careful"], None),
        answer("databases", &["postgres", "sqlite"], None),
        answer("confirmation", &[], None),
    ]
}

#[test]
fn accepts_exact_option_identities_and_skipped_questions() {
    let questions = structured_questions();
    let tool = question_tool(questions.clone());
    assert_eq!(
        ask_user_question_decision_validation_error(&tool, true, &decision(structured_answers())),
        None
    );

    let single = question_tool(json!([questions[0]]));
    assert_eq!(
        ask_user_question_decision_validation_error(
            &single,
            true,
            &decision(vec![answer("mode", &["careful"], None)])
        ),
        None
    );
    let skipped = AskUserQuestionDecisionResponse::Skipped {
        reason: Some("Not now".into()),
    };
    assert_eq!(
        ask_user_question_decision_validation_error(&tool, false, &skipped),
        None
    );
}

#[test]
fn rejects_structured_responses_for_non_question_permissions() {
    let tool =
        parse_tool_use_message(&json!({"type": "bash-tool-use", "command": "echo hello"})).unwrap();
    assert_eq!(
        ask_user_question_decision_validation_error(&tool, true, &decision(structured_answers()))
            .as_deref(),
        Some("Structured answers require a pending question request")
    );
}

#[test]
fn requires_exact_question_and_option_identities_with_valid_cardinality() {
    let tool = question_tool(structured_questions());
    for (index, invalid) in [
        (0, answer("unknown", &["careful"], None)),
        (0, answer("mode", &["unknown"], None)),
        (0, answer("mode", &[], None)),
        (0, answer("mode", &["fast", "careful"], None)),
        (2, answer("confirmation", &["yes"], None)),
    ] {
        let mut answers = structured_answers();
        answers[index] = invalid;
        assert!(
            ask_user_question_decision_validation_error(&tool, true, &decision(answers)).is_some()
        );
    }
    let mut missing = structured_answers();
    missing.pop();
    assert!(ask_user_question_decision_validation_error(&tool, true, &decision(missing)).is_some());
    assert_eq!(
        ask_user_question_decision_validation_error(&tool, false, &decision(structured_answers()))
            .as_deref(),
        Some("An answered question response must allow the request")
    );
    assert_eq!(
        ask_user_question_decision_validation_error(
            &tool,
            true,
            &AskUserQuestionDecisionResponse::Skipped { reason: None },
        )
        .as_deref(),
        Some("A skipped question response must deny the request")
    );
}
