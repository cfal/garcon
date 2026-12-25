use std::collections::BTreeMap;

use garcon_contract::workflows::{
    WORKFLOW_DATA_MAX_DEPTH, WorkflowAction, WorkflowActionKind, WorkflowChoice, WorkflowData,
    WorkflowFieldError, WorkflowFieldProblem, WorkflowFieldType, WorkflowSchema, WorkflowSettings,
    check_workflow_record, validate_workflow_decision, workflow_decision_choice,
    workflow_record_errors,
};
use serde_json::{Value, json};

fn schema(fields: &[(&str, WorkflowFieldType)]) -> WorkflowSchema {
    fields
        .iter()
        .map(|(name, kind)| ((*name).to_owned(), *kind))
        .collect()
}

fn record(value: Value) -> WorkflowData {
    serde_json::from_value(value).unwrap()
}

fn problems(
    schema: &WorkflowSchema,
    record: &WorkflowData,
    max_depth: usize,
) -> Vec<(String, WorkflowFieldProblem)> {
    workflow_record_errors(schema, record, max_depth)
        .map(|WorkflowFieldError { field, problem }| (field.to_owned(), problem))
        .collect()
}

fn nested(levels: usize) -> Value {
    (0..levels).fold(json!(1), |inner, _| json!([inner]))
}

#[test]
fn accepts_false_zero_empty_text_and_empty_json_containers() {
    let fields = schema(&[
        ("done", WorkflowFieldType::Boolean),
        ("count", WorkflowFieldType::Number),
        ("label", WorkflowFieldType::Text),
        ("list", WorkflowFieldType::Json),
        ("map", WorkflowFieldType::Json),
        ("flag", WorkflowFieldType::Json),
    ]);
    let values = record(json!({
        "done": false,
        "count": 0,
        "label": "",
        "list": [],
        "map": {},
        "flag": false,
    }));
    assert_eq!(problems(&fields, &values, WORKFLOW_DATA_MAX_DEPTH), []);
    assert_eq!(check_workflow_record(&fields, &values, "Inputs"), Ok(()));
    assert_eq!(
        check_workflow_record(&WorkflowSchema::new(), &WorkflowData::new(), "Inputs"),
        Ok(())
    );
}

#[test]
fn preserves_nested_nulls_and_rejects_null_fields() {
    let fields = schema(&[("data", WorkflowFieldType::Json)]);
    let values = record(json!({"data":[null,{"key":null}]}));
    assert_eq!(check_workflow_record(&fields, &values, "Inputs"), Ok(()));
    let values = record(json!({"data":null}));
    assert_eq!(
        check_workflow_record(&fields, &values, "Inputs").unwrap_err(),
        r#"Inputs field "data" cannot be null"#
    );
}

#[test]
fn checks_the_declared_type_before_looking_for_null() {
    let fields = schema(&[("label", WorkflowFieldType::Text)]);
    let values = record(json!({ "label": null }));
    assert_eq!(
        problems(&fields, &values, WORKFLOW_DATA_MAX_DEPTH),
        [(
            "label".to_owned(),
            WorkflowFieldProblem::WrongType(WorkflowFieldType::Text)
        )]
    );
    assert_eq!(
        check_workflow_record(&fields, &values, "Inputs").unwrap_err(),
        "Inputs field \"label\" must be text"
    );
}

#[test]
fn bounds_nesting_at_the_decoded_depth_limit() {
    let fields = schema(&[("data", WorkflowFieldType::Json)]);
    let deepest = record(json!({ "data": nested(WORKFLOW_DATA_MAX_DEPTH) }));
    assert_eq!(check_workflow_record(&fields, &deepest, "Inputs"), Ok(()));
    let too_deep = record(json!({ "data": nested(WORKFLOW_DATA_MAX_DEPTH + 1) }));
    assert_eq!(
        problems(&fields, &too_deep, WORKFLOW_DATA_MAX_DEPTH),
        [("data".to_owned(), WorkflowFieldProblem::TooDeep)]
    );
    assert_eq!(
        check_workflow_record(&fields, &too_deep, "Inputs").unwrap_err(),
        "Inputs field \"data\" is nested deeper than 32 levels"
    );
}

#[test]
fn applies_a_low_depth_limit_to_every_container_shape() {
    let fields = schema(&[("data", WorkflowFieldType::Json)]);
    for (value, expected) in [
        (json!(7), None),
        (json!([]), Some(WorkflowFieldProblem::TooDeep)),
        (json!({}), Some(WorkflowFieldProblem::TooDeep)),
        (json!(null), Some(WorkflowFieldProblem::ContainsNull)),
    ] {
        let values = record(json!({ "data": value }));
        assert_eq!(
            problems(&fields, &values, 0),
            expected
                .map(|problem| ("data".to_owned(), problem))
                .into_iter()
                .collect::<Vec<_>>(),
            "{value}"
        );
    }
    for (value, expected) in [
        (json!([1, "x", false]), None),
        (json!({"a": {}}), Some(WorkflowFieldProblem::TooDeep)),
        (json!([[]]), Some(WorkflowFieldProblem::TooDeep)),
        (json!([null, []]), Some(WorkflowFieldProblem::TooDeep)),
    ] {
        let values = record(json!({ "data": value }));
        assert_eq!(
            problems(&fields, &values, 1),
            expected
                .map(|problem| ("data".to_owned(), problem))
                .into_iter()
                .collect::<Vec<_>>(),
            "{value}"
        );
    }
}

#[test]
fn reports_every_field_in_schema_order_then_undeclared_fields() {
    let fields = schema(&[
        ("count", WorkflowFieldType::Number),
        ("data", WorkflowFieldType::Json),
        ("done", WorkflowFieldType::Boolean),
        ("label", WorkflowFieldType::Text),
    ]);
    let values = record(json!({
        "count": "3",
        "data": {"a": null},
        "label": "ok",
        "zeta": 1,
        "alpha": true,
    }));
    assert_eq!(
        problems(&fields, &values, WORKFLOW_DATA_MAX_DEPTH),
        [
            (
                "count".to_owned(),
                WorkflowFieldProblem::WrongType(WorkflowFieldType::Number)
            ),
            ("done".to_owned(), WorkflowFieldProblem::Missing),
            ("alpha".to_owned(), WorkflowFieldProblem::Undeclared),
            ("zeta".to_owned(), WorkflowFieldProblem::Undeclared),
        ]
    );
    assert_eq!(
        check_workflow_record(&fields, &values, "Inputs").unwrap_err(),
        "Inputs field \"count\" must be number"
    );
    let missing = record(json!({"count": 1, "data": 1, "label": ""}));
    assert_eq!(
        check_workflow_record(&fields, &missing, "Inputs").unwrap_err(),
        "Inputs is missing field \"done\""
    );
    let extra = record(json!({"count": 1, "data": 1, "done": true, "label": "", "zeta": 1}));
    assert_eq!(
        check_workflow_record(&fields, &extra, "Inputs").unwrap_err(),
        "Inputs has an undeclared field \"zeta\""
    );
}

fn decision() -> WorkflowAction {
    WorkflowAction {
        id: "review".into(),
        kind: WorkflowActionKind::UserDecision,
        prompt: None,
        script: None,
        settings: WorkflowSettings::default(),
        choices: vec![
            WorkflowChoice {
                id: "approve".into(),
                fields: WorkflowSchema::new(),
            },
            WorkflowChoice {
                id: "revise".into(),
                fields: schema(&[
                    ("note", WorkflowFieldType::Text),
                    ("extra", WorkflowFieldType::Json),
                ]),
            },
        ],
        signals: BTreeMap::new(),
        source: None,
    }
}

#[test]
fn validates_a_decision_against_its_declared_choice() {
    let action = decision();
    assert_eq!(
        workflow_decision_choice(&action, "revise").map(|choice| choice.id.as_str()),
        Some("revise")
    );
    assert_eq!(workflow_decision_choice(&action, "Revise"), None);
    assert_eq!(
        validate_workflow_decision(&action, "approve", &WorkflowData::new()),
        Ok(())
    );
    assert_eq!(
        validate_workflow_decision(
            &action,
            "revise",
            &record(json!({"note": "", "extra": {"items": [0, false, {}]}}))
        ),
        Ok(())
    );
    assert_eq!(
        validate_workflow_decision(&action, "reject", &WorkflowData::new()).unwrap_err(),
        "\"reject\" is not a choice of review."
    );
    assert_eq!(
        validate_workflow_decision(&action, "approve", &record(json!({"note": "x"}))).unwrap_err(),
        "The approve answer has an undeclared field \"note\""
    );
    assert_eq!(
        validate_workflow_decision(
            &action,
            "revise",
            &record(json!({"note": "x", "extra": [null]}))
        ),
        Ok(())
    );
    assert_eq!(
        validate_workflow_decision(
            &action,
            "revise",
            &record(json!({"note": "x", "extra": nested(WORKFLOW_DATA_MAX_DEPTH + 1)}))
        )
        .unwrap_err(),
        "The revise answer field \"extra\" is nested deeper than 32 levels"
    );
}

#[test]
fn selections_are_executor_qualified_and_retain_explicit_nulls() {
    use garcon_contract::workflows::WorkflowRunDefaults;
    let fields:WorkflowSchema=serde_json::from_value(json!({"reviewer":"model","checkout":"project","destination":{"type":"project","allowNew":true}})).unwrap();
    assert_eq!(fields["destination"], WorkflowFieldType::ProjectAllowNew);
    let project = json!({"kind":"project","executorId":"remote","projectPath":"/repo"});
    let model = json!({"kind":"model","executorId":"remote","agentId":"a","model":"m","apiProviderId":null,"modelEndpointId":null,"thinkingMode":null});
    let inputs = json!({"reviewer":model,"checkout":project,"destination":project});
    let defaults = json!({"inputDefaults":inputs,"modelSpec":model,"projectSpec":project});
    let saved: WorkflowRunDefaults = serde_json::from_value(defaults.clone()).unwrap();
    assert_eq!(json!(saved), defaults);
    for (key, value) in [
        ("executorId", "remote"),
        ("agentId", "a"),
        ("model", "m"),
        ("apiProviderId", "provider"),
        ("modelEndpointId", "endpoint"),
        ("thinkingMode", "high"),
    ] {
        let invalid = json!({(key):value});
        assert!(
            serde_json::from_value::<WorkflowRunDefaults>(invalid).is_err(),
            "{key}"
        );
    }
    let mut blank = defaults.clone();
    blank["modelSpec"]["model"] = json!(" ");
    assert!(serde_json::from_value::<WorkflowRunDefaults>(blank).is_err());
    check_workflow_record(&fields, &record(inputs.clone()), "inputs").unwrap();
    for (key, bad) in [
        ("executorId", json!(" ")),
        ("kind", json!("project")),
        ("agentId", json!(null)),
        ("modelEndpointId", json!("endpoint")),
        ("permissionMode", json!("plan")),
        ("thinkingMode", json!("invalid")),
    ] {
        let mut invalid = inputs.clone();
        invalid["reviewer"][key] = bad;
        assert!(check_workflow_record(&fields, &record(invalid), "inputs").is_err());
    }
    let mut missing = inputs;
    missing["reviewer"]
        .as_object_mut()
        .unwrap()
        .remove("thinkingMode");
    assert!(check_workflow_record(&fields, &record(missing), "inputs").is_err());
    assert!(check_workflow_record(&fields, &WorkflowData::new(), "inputs").is_err());
}

#[test]
fn turn_records_are_exact_and_kind_specific() {
    use garcon_contract::workflows::{
        WorkflowObservation, WorkflowTurnReceipt, WorkflowTurnResult,
    };
    for kind in ["chat", "shell"] {
        let mut receipt =
            json!({"kind":kind,"receiptId":"r","chatId":"c","turnId":"t","delivery":"started"});
        let typed: WorkflowTurnReceipt = serde_json::from_value(receipt.clone()).unwrap();
        assert_eq!(json!(typed), receipt);
        receipt["delivery"] = json!("steered");
        assert_eq!(
            serde_json::from_value::<WorkflowTurnReceipt>(receipt.clone()).is_ok(),
            kind == "chat"
        );
        receipt["extra"] = json!(false);
        assert!(serde_json::from_value::<WorkflowTurnReceipt>(receipt).is_err());
        let result = if kind == "chat" {
            json!({"kind":"chat","chatId":"c","turnId":"t","delivery":"started","status":"completed","error":null,"text":"","checkpoint":null})
        } else {
            json!({"kind":"shell","chatId":"c","turnId":"t","delivery":"started","status":"completed","error":null,"exitCode":0,"output":"","complete":true})
        };
        let parsed: WorkflowTurnResult = serde_json::from_value(result.clone()).unwrap();
        assert!(parsed.matches_receipt(&typed));
        assert_eq!(json!(parsed), result);
        let mock = json!({"turn":{"result":result}});
        let observation: WorkflowObservation = serde_json::from_value(mock.clone()).unwrap();
        assert_eq!(json!(observation), mock);
        for key in result.as_object().unwrap().keys() {
            let mut malformed = result.clone();
            malformed.as_object_mut().unwrap().remove(key);
            assert!(
                serde_json::from_value::<WorkflowTurnResult>(malformed).is_err(),
                "{key}"
            );
        }
        for (key, value) in [
            ("kind", json!("other")),
            ("status", json!("running")),
            ("error", json!("bad")),
            ("extra", json!(null)),
        ] {
            let mut malformed = result.clone();
            malformed[key] = value;
            assert!(
                serde_json::from_value::<WorkflowTurnResult>(malformed).is_err(),
                "{key}"
            );
        }
        let mut truncated = result.clone();
        truncated["complete"] = json!(false);
        assert_eq!(
            serde_json::from_value::<WorkflowTurnResult>(truncated).is_ok(),
            kind == "shell"
        );
    }
}

#[test]
fn late_approval_echoes_the_pending_scope() {
    use garcon_contract::{
        strict_json::decode,
        workflows::{WorkflowDecideRequest, WorkflowPendingFixture},
    };
    let settings = json!({"executorId":"remote","projectPath":"/repo","agentId":"a","model":"m","providerRevision":42});
    let pending = json!({"pendingBypass":settings,"operationId":"op","actionId":"site","branchPath":[],"occurrence":1,"kind":"agent","choices":[],"accepts":[]});
    let fixture: WorkflowPendingFixture = serde_json::from_value(pending).unwrap();
    let mut body =
        json!({"operationId":"op","requestId":"request","runId":"run","choice":"","fields":{}});
    let ordinary: WorkflowDecideRequest = decode(&body).unwrap();
    assert!(!ordinary.approve_bypass);
    assert_eq!(ordinary.bypass_settings, None);
    body["approveBypass"] = json!(true);
    body["bypassSettings"] = settings;
    let approval: WorkflowDecideRequest = decode(&body).unwrap();
    assert!(approval.approve_bypass);
    assert_eq!(approval.bypass_settings, fixture.pending_bypass);
    assert_eq!(json!(approval), body);
    body["bypassSettings"]["unrecognized"] = json!(true);
    assert!(decode::<WorkflowDecideRequest>(&body).is_err());
}

#[test]
fn workspace_messaging_is_no_longer_a_workflow_operation() {
    use garcon_contract::workflow_workspace::{WorkflowWorkspaceCall, WorkflowWorkspaceResult};
    assert!(
        serde_json::from_value::<WorkflowWorkspaceCall>(
            json!({"kind":"sendMessage","recipients":[],"body":"test"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<WorkflowWorkspaceResult>(
            json!({"kind":"sendMessage","recipients":[]})
        )
        .is_err()
    );
}

#[test]
fn fields_question_accepts_only_its_exact_fields() {
    use garcon_contract::workflows::WORKFLOW_FIELDS_CHOICE_ID;
    let mut action = decision();
    action.choices = vec![WorkflowChoice {
        id: WORKFLOW_FIELDS_CHOICE_ID.to_owned(),
        fields: schema(&[("note", WorkflowFieldType::Text)]),
    }];
    let answer = record(json!({"note":"line one\nline two"}));
    validate_workflow_decision(&action, "", &answer).unwrap();
    assert!(validate_workflow_decision(&action, "approve", &answer).is_err());
    assert!(
        validate_workflow_decision(&action, "", &record(json!({"note":"","choice":"approve"})))
            .is_err()
    );
    assert!(validate_workflow_decision(&action, "", &WorkflowData::new()).is_err());
}

#[test]
fn inheritance_is_explicit_even_when_literal_selections_match_defaults() {
    let literal = json!({"model":"same","projectPath":"/same"});
    let settings: WorkflowSettings = serde_json::from_value(literal.clone()).unwrap();
    assert!(!settings.inherits_model && !settings.inherits_project);
    for key in ["inheritsModel", "inheritsProject"] {
        let mut wire = literal.clone();
        wire[key] = json!(true);
        let inherited: WorkflowSettings = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(inherited.inherits_model, key == "inheritsModel");
        assert_eq!(inherited.inherits_project, key == "inheritsProject");
        assert_eq!(json!(inherited), wire);
        wire[key] = json!(false);
        let explicit: WorkflowSettings = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(json!(explicit), literal);
        for invalid in [json!(null), json!("true"), json!(1)] {
            wire[key] = invalid;
            assert!(serde_json::from_value::<WorkflowSettings>(wire.clone()).is_err());
        }
    }
}

#[test]
fn recovery_requires_explicit_attempt_capabilities_independent_of_status() {
    use garcon_contract::workflows::WorkflowTraceAttempt;

    for status in ["failed", "unknown", "completed"] {
        let wire = json!({"number":1, "status":status, "outstandingUnknown":true});
        let attempt: WorkflowTraceAttempt = serde_json::from_value(wire.clone()).unwrap();
        assert!(!attempt.can_retry && !attempt.can_abandon);
        assert_eq!(json!(attempt), wire);
    }
    for (status, capability) in [
        ("failed", "canRetry"),
        ("failed", "canAbandon"),
        ("completed", "canAbandon"),
    ] {
        let mut wire = json!({"number":1, "status":status});
        wire[capability] = json!(true);
        let attempt: WorkflowTraceAttempt = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(attempt.can_retry, capability == "canRetry");
        assert_eq!(attempt.can_abandon, capability == "canAbandon");
        assert_eq!(json!(attempt), wire);
        for invalid in [json!("true"), json!(1), json!(null)] {
            wire[capability] = invalid;
            assert!(serde_json::from_value::<WorkflowTraceAttempt>(wire.clone()).is_err());
        }
    }
}
