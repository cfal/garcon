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
fn rejects_null_at_the_root_and_inside_arrays_and_objects() {
    let fields = schema(&[("data", WorkflowFieldType::Json)]);
    for value in [
        json!(null),
        json!([1, null]),
        json!({"a": {"b": null}}),
        json!([{"a": [false, null]}]),
    ] {
        let values = record(json!({ "data": value }));
        assert_eq!(
            problems(&fields, &values, WORKFLOW_DATA_MAX_DEPTH),
            [("data".to_owned(), WorkflowFieldProblem::ContainsNull)],
            "{value}"
        );
        assert_eq!(
            check_workflow_record(&fields, &values, "Inputs").unwrap_err(),
            "Inputs field \"data\" contains null, which workflow data does not support"
        );
    }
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
        (json!([null, []]), Some(WorkflowFieldProblem::ContainsNull)),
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
            ("data".to_owned(), WorkflowFieldProblem::ContainsNull),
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
        fork_sources: Vec::new(),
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
        )
        .unwrap_err(),
        "The revise answer field \"extra\" contains null, which workflow data does not support"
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
