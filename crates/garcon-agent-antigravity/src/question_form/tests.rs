use super::*;

fn form_params(properties: Value) -> Value {
    json!({
        "mode": "form",
        "message": "The agent has questions",
        "requestedSchema": {"type": "object", "properties": properties},
    })
}

fn three_questions() -> Value {
    form_params(json!({
        "q1": {"type": "string", "title": "Pick color", "oneOf": [
            {"const": "1", "title": "Blue"}, {"const": "2", "title": "Green"},
        ]},
        "q1_other": {"type": "string", "title": "Other"},
        "q2": {"type": "array", "title": "Pick several", "items": {"anyOf": [
            {"const": "1", "title": "One"},
            {"const": "2", "title": "Two"},
            {"const": "3", "title": "Three"},
        ]}},
        "q2_other": {"type": "string", "title": "Other"},
        "q3": {"type": "string", "title": "Anything else", "oneOf": [
            {"const": "1", "title": "No"},
        ]},
        "q3_other": {"type": "string", "title": "Other"},
    }))
}

fn parse(params: &Value) -> FormResult<QuestionForm> {
    QuestionForm::parse(as_object(params))
}

fn answered(answers: Value) -> PermissionDecisionPayload {
    serde_json::from_value(json!({
        "allow": true,
        "response": {
            "type": "ask-user-question-response", "outcome": "answered", "answers": answers,
        },
    }))
    .unwrap()
}

#[test]
fn a_verified_form_becomes_questions_with_scoped_identities() {
    let form = parse(&three_questions()).ok().unwrap();
    let tool = serde_json::to_value(form.tool_use("now", "ask")).unwrap();
    assert_eq!(tool["type"], "ask-user-question-tool-use");
    assert_eq!(tool["toolId"], "ask");
    assert_eq!(tool["title"], "The agent has questions");
    assert_eq!(
        tool["questions"],
        json!([
            {"id": "q1", "prompt": "Pick color", "options": [
                {"id": "1", "label": "Blue"}, {"id": "2", "label": "Green"},
            ], "allowMultiple": false, "allowFreeText": true},
            {"id": "q2", "prompt": "Pick several", "options": [
                {"id": "1", "label": "One"}, {"id": "2", "label": "Two"},
                {"id": "3", "label": "Three"},
            ], "allowMultiple": true, "allowFreeText": true},
            {"id": "q3", "prompt": "Anything else", "options": [{"id": "1", "label": "No"}],
                "allowMultiple": false, "allowFreeText": true},
        ])
    );
}

#[test]
fn answers_to_every_question_share_one_accepted_content() {
    let settled = parse(&three_questions())
        .ok()
        .unwrap()
        .settle(&answered(json!([
            {"questionId": "q3", "selectedOptionIds": [], "text": "Free text"},
            {"questionId": "q2", "selectedOptionIds": ["3", "1"]},
            {"questionId": "q1", "selectedOptionIds": ["1"]},
        ])));
    assert_eq!(
        settled.reply,
        json!({"action": "accept", "content": {
            "q1": "1", "q2": ["1", "3"], "q3_other": "Free text",
        }})
    );
    assert_eq!(
        settled.transcript.map(Value::Object),
        Some(json!({
            "answers": {"q1": "Blue", "q2": ["One", "Three"], "q3": "Free text"},
            "textAnswers": {"q3": "Free text"},
        }))
    );
}

#[test]
fn a_choice_without_a_companion_offers_no_free_text() {
    let params = form_params(json!({"q1": {
        "type": "string", "title": "Pick", "oneOf": [{"const": "1", "title": "Only"}],
    }}));
    let form = parse(&params).ok().unwrap();
    assert_eq!(form.questions[0].allow_free_text, Some(false));
    let settled = form.settle(&answered(
        json!([{"questionId": "q1", "selectedOptionIds": [], "text": "Free text"}]),
    ));
    assert_eq!(settled.reply, cancelled_reply());
}

#[test]
fn choices_may_state_their_text_type() {
    let mut params = three_questions();
    let items = &mut params["requestedSchema"]["properties"]["q2"]["items"];
    items["type"] = json!("string");
    items["anyOf"][0]["type"] = json!("string");
    assert!(parse(&params).is_ok());
}

#[test]
fn a_denial_declines_and_an_unusable_answer_cancels() {
    let form = parse(&three_questions()).ok().unwrap();
    let denied: PermissionDecisionPayload =
        serde_json::from_value(json!({"allow": false})).unwrap();
    let settled = form.settle(&denied);
    assert_eq!(settled.reply, json!({"action": "decline"}));
    assert_eq!(
        settled.transcript.map(Value::Object),
        Some(json!({"answers": {}}))
    );
    let bare: PermissionDecisionPayload = serde_json::from_value(json!({"allow": true})).unwrap();
    for unusable in [
        bare,
        answered(json!([{"questionId": "q1", "selectedOptionIds": ["1"]}])),
        answered(json!([
            {"questionId": "q1", "selectedOptionIds": ["9"]},
            {"questionId": "q2", "selectedOptionIds": ["1"]},
            {"questionId": "q3", "selectedOptionIds": ["1"]},
        ])),
    ] {
        let settled = form.settle(&unusable);
        assert_eq!(settled.reply, cancelled_reply());
        assert!(settled.transcript.is_none());
    }
}

#[test]
fn malformed_and_unsupported_forms_are_refused() {
    let mut url = three_questions();
    url["mode"] = json!("url");
    let mut no_schema = three_questions();
    no_schema["requestedSchema"] = json!([]);
    let mut required = three_questions();
    required["requestedSchema"]["required"] = json!(["q1"]);
    let mut bad_required = three_questions();
    bad_required["requestedSchema"]["required"] = json!("q1");
    let mut constrained = three_questions();
    constrained["requestedSchema"]["properties"]["q2"]["minItems"] = json!(2);
    let mut limited_text = three_questions();
    limited_text["requestedSchema"]["properties"]["q1_other"]["maxLength"] = json!(3);
    let mut enumerated_text = three_questions();
    enumerated_text["requestedSchema"]["properties"]["q1_other"]["enum"] = json!(["Red"]);
    let mut fixed_text = three_questions();
    fixed_text["requestedSchema"]["properties"]["q1_other"]["const"] = json!("Red");
    let mut numeric_items = three_questions();
    numeric_items["requestedSchema"]["properties"]["q2"]["items"]["type"] = json!("integer");
    let restricted_text = |key: &str| {
        let mut params = three_questions();
        params["requestedSchema"]["properties"]["q1_other"][key] =
            json!([{"const": "1", "title": "Red"}]);
        params
    };
    let choice = json!({
        "type": "string", "title": "Pick", "oneOf": [{"const": "1", "title": "One"}],
    });
    let many: Map<String, Value> = (0..=ASK_USER_QUESTION_MAX_ANSWERS)
        .map(|index| (format!("q{index}"), choice.clone()))
        .collect();
    let one_of = |entries: Value| {
        form_params(json!({"q1": {"type": "string", "title": "Pick", "oneOf": entries}}))
    };
    for params in [
        json!({}),
        url,
        no_schema,
        form_params(json!({})),
        form_params(Value::Object(many)),
        required,
        bad_required,
        constrained,
        limited_text,
        enumerated_text,
        fixed_text,
        numeric_items,
        restricted_text("anyOf"),
        restricted_text("oneOf"),
        restricted_text("allOf"),
        form_params(json!({"": choice})),
        form_params(json!({"q1": true})),
        form_params(json!({"q1": {"type": "boolean", "title": "Pick"}})),
        form_params(json!({"q1": {"type": "string", "title": "Name it"}})),
        form_params(json!({"q1_other": {"type": "string", "title": "Other"}})),
        one_of(json!([])),
        one_of(json!([{"title": "No value"}])),
        one_of(json!([{"const": "1"}])),
        one_of(json!([{"const": 1, "title": "One"}])),
        one_of(json!([{"type": "integer", "const": "1", "title": "One"}])),
        one_of(json!([{"const": "1", "title": "One"}, {"const": "1", "title": "Two"}])),
        form_params(json!({"q1": {
            "type": "array", "title": "Pick", "items": {"type": "string"},
        }})),
    ] {
        assert!(parse(&params).is_err(), "{params}");
    }
}

#[test]
fn native_tool_input_uses_the_identities_of_the_form() {
    let input = json!({"questions": [
        {"question": "Pick color", "options": ["Blue", "Green"], "is_multi_select": false},
        {"question": "Pick several", "options": ["One"], "is_multi_select": true},
    ]});
    let questions = tool_questions(as_object(&input)).unwrap();
    assert_eq!(
        serde_json::to_value(questions).unwrap(),
        json!([
            {"id": "q1", "prompt": "Pick color", "options": [
                {"id": "1", "label": "Blue"}, {"id": "2", "label": "Green"},
            ], "allowMultiple": false, "allowFreeText": true},
            {"id": "q2", "prompt": "Pick several", "options": [{"id": "1", "label": "One"}],
                "allowMultiple": true, "allowFreeText": true},
        ])
    );
    let question = |options: Value| json!({"question": "Pick", "options": options});
    let too_many = vec!["Label"; ASK_USER_QUESTION_MAX_SELECTED_OPTIONS + 1];
    for malformed in [
        json!({"questions": vec![question(json!(["A"])); ASK_USER_QUESTION_MAX_ANSWERS + 1]}),
        json!({"questions": [question(json!(too_many))]}),
        json!({"questions": [question(json!(["A", " "]))]}),
        json!({"questions": [
            {"question": "Pick", "options": ["A"], "is_multi_select": "yes"},
        ]}),
        json!({}),
        json!({"questions": []}),
        json!({"questions": ["Pick"]}),
        json!({"questions": [{"options": ["A"]}]}),
        json!({"questions": [{"question": "Pick"}]}),
        json!({"questions": [{"question": "Pick", "options": []}]}),
        json!({"questions": [{"question": "Pick", "options": [1]}]}),
    ] {
        assert!(tool_questions(as_object(&malformed)).is_none());
    }
}
