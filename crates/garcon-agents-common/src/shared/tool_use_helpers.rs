use garcon_contract::chat_plan::{PlanStep, coerce_todo_items};
use garcon_js::{Number, is_whitespace, string_to_number};
use serde_json::Value;

pub fn canonicalize_tool_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|&ch| !matches!(ch, '_' | '-') && !is_whitespace(ch))
        .collect()
}

pub fn as_number(value: &Value) -> Option<Number> {
    let number = value
        .as_str()
        .map(string_to_number)
        .or_else(|| garcon_js::json::as_number(value))?;
    number.is_finite().then_some(Number(number))
}

pub fn owned_string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

pub fn first_present<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> &'a Value {
    values
        .into_iter()
        .flatten()
        .find(|value| !value.is_null())
        .unwrap_or(&Value::Null)
}

pub fn normalize_plan_steps(raw: &Value) -> Option<Vec<PlanStep>> {
    coerce_todo_items(raw).map(|items| {
        items
            .into_iter()
            .map(|item| PlanStep {
                content: item.content,
                status: item.status.into(),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn accepts_javascript_numeric_strings_but_not_nonfinite_or_non_numeric_values() {
        for (value, expected) in [
            (json!(5), 5.0),
            (json!(" \t"), 0.0),
            (json!("0x10000000000000000"), 2_f64.powi(64)),
            (json!("0o1000000000000000000000"), 2_f64.powi(63)),
            (json!(format!("0b1{}", "0".repeat(65))), 2_f64.powi(65)),
        ] {
            assert_eq!(as_number(&value), Some(Number(expected)), "{value}");
        }
        for value in [
            json!("0x"),
            json!("-0x1"),
            json!("1.5x"),
            json!("Infinity"),
            json!(null),
            json!(true),
        ] {
            assert_eq!(as_number(&value), None, "{value}");
        }
    }

    #[test]
    fn aliases_skip_only_absent_or_null_values() {
        let primary = json!(false);
        let fallback = json!("fallback");
        assert_eq!(
            first_present([None, Some(&Value::Null), Some(&primary), Some(&fallback)]),
            &primary
        );
        assert!(first_present([None, Some(&Value::Null)]).is_null());
    }

    #[test]
    fn canonicalizes_javascript_whitespace_and_separators_only() {
        assert_eq!(canonicalize_tool_name(" Web_\t-Fetch "), "webfetch");
        assert_eq!(canonicalize_tool_name("a\u{feff}b\u{a0}c\u{2028}d"), "abcd");
        assert_eq!(canonicalize_tool_name("a\u{85}b"), "a\u{85}b");
    }
}
