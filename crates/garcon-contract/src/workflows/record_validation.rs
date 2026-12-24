use serde::Deserialize;
use serde_json::Value;

use super::{WorkflowAction, WorkflowChoice, WorkflowData, WorkflowFieldType, WorkflowSchema};

pub const WORKFLOW_DATA_MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowFieldProblem {
    Missing,
    WrongType(WorkflowFieldType),
    ContainsNull,
    TooDeep,
    Undeclared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkflowFieldError<'a> {
    pub field: &'a str,
    pub problem: WorkflowFieldProblem,
}

pub fn workflow_record_errors<'a>(
    schema: &'a WorkflowSchema,
    record: &'a WorkflowData,
    max_depth: usize,
) -> impl Iterator<Item = WorkflowFieldError<'a>> + 'a {
    let declared = schema.iter().filter_map(move |(field, kind)| {
        let problem = match record.get(field) {
            None => Some(WorkflowFieldProblem::Missing),
            Some(value) if !has_type(value, *kind) => Some(WorkflowFieldProblem::WrongType(*kind)),
            Some(value) => value_problem(value, 0, max_depth),
        }?;
        Some(WorkflowFieldError { field, problem })
    });
    let undeclared = record
        .keys()
        .filter(move |field| !schema.contains_key(*field))
        .map(|field| WorkflowFieldError {
            field,
            problem: WorkflowFieldProblem::Undeclared,
        });
    declared.chain(undeclared)
}

pub fn check_workflow_record(
    schema: &WorkflowSchema,
    record: &WorkflowData,
    subject: &str,
) -> Result<(), String> {
    let Some(WorkflowFieldError { field, problem }) =
        workflow_record_errors(schema, record, WORKFLOW_DATA_MAX_DEPTH).next()
    else {
        return Ok(());
    };
    Err(match problem {
        WorkflowFieldProblem::Missing => format!("{subject} is missing field {field:?}"),
        WorkflowFieldProblem::WrongType(kind) => {
            format!(
                "{subject} field {field:?} must be {}",
                field_type_name(kind)
            )
        }
        WorkflowFieldProblem::ContainsNull => {
            format!("{subject} field {field:?} cannot be null")
        }
        WorkflowFieldProblem::TooDeep => format!(
            "{subject} field {field:?} is nested deeper than {WORKFLOW_DATA_MAX_DEPTH} levels"
        ),
        WorkflowFieldProblem::Undeclared => format!("{subject} has an undeclared field {field:?}"),
    })
}

pub fn workflow_decision_choice<'a>(
    action: &'a WorkflowAction,
    choice_id: &str,
) -> Option<&'a WorkflowChoice> {
    action.choices.iter().find(|choice| choice.id == choice_id)
}

pub fn validate_workflow_decision(
    action: &WorkflowAction,
    choice_id: &str,
    fields: &WorkflowData,
) -> Result<(), String> {
    let choice = workflow_decision_choice(action, choice_id)
        .ok_or_else(|| format!("{choice_id:?} is not a choice of {}.", action.id))?;
    if choice_id == super::WORKFLOW_FIELDS_CHOICE_ID {
        return check_workflow_record(&choice.fields, fields, "The answer");
    }
    check_workflow_record(&choice.fields, fields, &format!("The {choice_id} answer"))
}

fn has_type(value: &Value, kind: WorkflowFieldType) -> bool {
    match kind {
        WorkflowFieldType::Text => value.is_string(),
        WorkflowFieldType::Number => value.is_number(),
        WorkflowFieldType::Boolean => value.is_boolean(),
        WorkflowFieldType::Json => true,
        WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew => {
            super::WorkflowProjectSpec::deserialize(value).is_ok()
        }
        WorkflowFieldType::Model => super::WorkflowModelSpec::deserialize(value).is_ok(),
    }
}

fn value_problem(value: &Value, depth: usize, max_depth: usize) -> Option<WorkflowFieldProblem> {
    let nested = |item| value_problem(item, depth + 1, max_depth);
    match value {
        Value::Null if depth == 0 => Some(WorkflowFieldProblem::ContainsNull),
        Value::Array(_) | Value::Object(_) if depth >= max_depth => {
            Some(WorkflowFieldProblem::TooDeep)
        }
        Value::Array(items) => items.iter().find_map(nested),
        Value::Object(map) => map.values().find_map(nested),
        _ => None,
    }
}

pub(super) fn field_type_name(kind: WorkflowFieldType) -> &'static str {
    match kind {
        WorkflowFieldType::Text => "text",
        WorkflowFieldType::Number => "number",
        WorkflowFieldType::Boolean => "boolean",
        WorkflowFieldType::Json => "json",
        WorkflowFieldType::Model => "model",
        WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew => "project",
    }
}
