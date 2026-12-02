use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::manifest::RecordedCase;
use crate::markers;

#[derive(Default)]
pub(crate) struct ComparisonPolicy {
    ordered_results: HashSet<String>,
    unordered_result_fields: HashMap<String, HashSet<String>>,
    exact_error_text: HashSet<String>,
    legacy_returned_errors: HashSet<String>,
}

impl ComparisonPolicy {
    #[expect(
        clippy::disallowed_methods,
        reason = "comparison metadata contains function names, not JavaScript values"
    )]
    pub(crate) fn read(directory: &Path, cases: &[RecordedCase]) -> Result<Self, String> {
        let path = directory.join("comparison.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let parse = || {
            let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            let fields = value.as_object().ok_or("expected a comparison object")?;
            let mut policy = Self::default();
            for (field, selectors) in fields {
                if field == "unorderedResultFields" {
                    continue;
                }
                let (target, matches_result): (&mut HashSet<String>, fn(&Value) -> bool) =
                    match field.as_str() {
                        "orderedResults" => (&mut policy.ordered_results, has_ordered_keys),
                        "exactErrorText" => (&mut policy.exact_error_text, is_rejection),
                        "legacyReturnedErrors" => {
                            (&mut policy.legacy_returned_errors, is_returned_error)
                        }
                        _ => return Err(format!("unknown comparison field: {field}")),
                    };
                let selectors = selectors
                    .as_array()
                    .filter(|entries| !entries.is_empty())
                    .ok_or_else(|| format!("{field} needs a nonempty function list"))?;
                for selector in selectors {
                    let function = selector
                        .as_str()
                        .filter(|name| !name.trim().is_empty())
                        .ok_or_else(|| format!("{field} needs nonempty function names"))?;
                    if !target.insert(function.to_owned()) {
                        return Err(format!("{field}: duplicate selector {function}"));
                    }
                    if function == "*" && (selectors.len() != 1 || field == "legacyReturnedErrors")
                    {
                        return Err(format!("{field}: unexpected wildcard selector"));
                    }
                    if !cases.iter().any(|case| {
                        (function == "*" || case.function == function)
                            && matches_result(&case.result)
                    }) {
                        return Err(format!("{field}: no applicable result for {function}"));
                    }
                }
            }
            if let Some(exceptions) = fields.get("unorderedResultFields") {
                let exceptions = exceptions
                    .as_object()
                    .filter(|entries| !entries.is_empty())
                    .ok_or("unorderedResultFields needs a nonempty function map")?;
                for (function, fields) in exceptions {
                    if !policy.orders_result(function) {
                        return Err(format!("unorderedResultFields: {function} is not ordered"));
                    }
                    let list = fields
                        .as_array()
                        .filter(|entries| !entries.is_empty())
                        .ok_or("unorderedResultFields needs a nonempty field list")?;
                    let mut fields = HashSet::new();
                    for field in list {
                        let field = field
                            .as_str()
                            .ok_or("unorderedResultFields needs field names")?;
                        if !fields.insert(field.to_owned()) {
                            return Err(format!(
                                "unorderedResultFields: duplicate field {function}.{field}"
                            ));
                        }
                        if !cases.iter().any(|case| {
                            case.function == *function
                                && case.result.get(field).is_some_and(has_ordered_keys)
                        }) {
                            return Err(format!(
                                "unorderedResultFields: no applicable field {function}.{field}"
                            ));
                        }
                    }
                    policy
                        .unordered_result_fields
                        .insert(function.clone(), fields);
                }
            }
            Ok(policy)
        };
        parse().map_err(|error| format!("{}: {error}", path.display()))
    }

    pub(crate) fn orders_result(&self, function: &str) -> bool {
        self.ordered_results.contains("*") || self.ordered_results.contains(function)
    }

    pub(crate) fn keeps_error_text(&self, function: &str) -> bool {
        self.exact_error_text.contains("*") || self.exact_error_text.contains(function)
    }

    pub(crate) fn orders_fields_below(&self, function: &str, field: &str) -> bool {
        !self
            .unordered_result_fields
            .get(function)
            .is_some_and(|fields| fields.contains(field))
    }

    pub(crate) fn legacy_returns_error(&self, function: &str) -> bool {
        self.legacy_returned_errors.contains(function)
    }
}

fn is_rejection(value: &Value) -> bool {
    matches!(markers::kind(value), Some("error" | "rejection"))
}

fn is_returned_error(value: &Value) -> bool {
    matches!(markers::kind(value), Some("error" | "returned-error"))
}

fn has_ordered_keys(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.len() > 1 || fields.values().any(has_ordered_keys),
        Value::Array(items) => items.iter().any(has_ordered_keys),
        _ => false,
    }
}
