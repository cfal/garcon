use serde_json::{Map, Value, json};

const MARKER: &str = "$";
pub(crate) const MAX_EXPANDED_BYTES: usize = 16 * 1024 * 1024;

pub fn kind(value: &Value) -> Option<&str> {
    value.as_object()?.get(MARKER)?.as_str()
}

pub fn is_undefined(value: &Value) -> bool {
    kind(value) == Some("undefined")
}

pub fn holds_marker(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(holds_marker),
        Value::Object(_) => {
            kind(value).is_some()
                || value
                    .as_object()
                    .is_some_and(|entries| entries.values().any(holds_marker))
        }
        _ => false,
    }
}

pub fn marker(kind: &str, value: Value) -> Value {
    json!({ MARKER: kind, "value": value })
}

pub fn utf16(units: &[u16]) -> Value {
    json!({ MARKER: "utf16", "value": units, "text": String::from_utf16_lossy(units) })
}

pub(crate) fn utf16_projection(value: &Value) -> Option<&Value> {
    if kind(value) != Some("utf16") {
        return None;
    }
    let units: Vec<u16> = value
        .get("value")?
        .as_array()?
        .iter()
        .map(|unit| u16::try_from(unit.as_u64()?).ok())
        .collect::<Option<_>>()?;
    let text = value.get("text")?;
    (text.as_str()? == String::from_utf16_lossy(&units)).then_some(text)
}

pub fn instance(name: &str, fields: serde_json::Map<String, Value>) -> Value {
    json!({ MARKER: "instance", "name": name, "fields": object_fields(fields) })
}

pub(crate) fn object_fields(fields: serde_json::Map<String, Value>) -> Value {
    if fields.contains_key(MARKER) {
        marker("object", Value::Object(fields))
    } else {
        Value::Object(fields)
    }
}

pub fn number(value: f64) -> Value {
    match value {
        f if f.is_nan() => marker("number", json!("NaN")),
        f if f == f64::INFINITY => marker("number", json!("Infinity")),
        f if f == f64::NEG_INFINITY => marker("number", json!("-Infinity")),
        f if f == 0.0 && f.is_sign_negative() => marker("number", json!("-0")),
        f => json!(f),
    }
}

pub fn undefined() -> Value {
    json!({ MARKER: "undefined" })
}

pub(crate) fn expand_repeats<'a>(
    values: impl IntoIterator<Item = &'a mut Value>,
) -> Result<(), String> {
    let mut budget = MAX_EXPANDED_BYTES;
    values
        .into_iter()
        .try_for_each(|value| expand_within(value, &mut budget))
}

fn expand_within(value: &mut Value, budget: &mut usize) -> Result<(), String> {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .try_for_each(|item| expand_within(item, budget)),
        Value::Object(fields) => match marker_kind(fields).map(str::to_owned).as_deref() {
            Some("repeat") => {
                let text = repeated_text(fields, budget)?;
                *value = Value::String(text);
                Ok(())
            }
            Some("object") => match fields.get_mut("value") {
                Some(Value::Object(escaped)) => escaped
                    .values_mut()
                    .try_for_each(|item| expand_within(item, budget)),
                Some(other) => expand_within(other, budget),
                None => Ok(()),
            },
            _ => fields
                .values_mut()
                .try_for_each(|item| expand_within(item, budget)),
        },
        _ => Ok(()),
    }
}

fn marker_kind(fields: &Map<String, Value>) -> Option<&str> {
    fields.get(MARKER)?.as_str()
}

fn repeated_text(fields: &Map<String, Value>, budget: &mut usize) -> Result<String, String> {
    let Some(Value::Array(parts)) = fields.get("value").filter(|_| fields.len() == 2) else {
        return Err("a repeat marker holds only a `value` array".into());
    };
    let mut text = String::new();
    for part in parts {
        let (unit, count) = match part {
            Value::String(literal) => (literal, 1),
            Value::Array(run) => match run.as_slice() {
                [Value::String(unit), count] if !unit.is_empty() => (
                    unit,
                    count
                        .as_u64()
                        .and_then(|count| usize::try_from(count).ok())
                        .ok_or("a repeat count is a non-negative integer")?,
                ),
                _ => return Err("a repeated run is a non-empty string and a count".into()),
            },
            _ => return Err("a repeat part is a string or a run".into()),
        };
        *budget = unit
            .len()
            .checked_mul(count)
            .and_then(|bytes| budget.checked_sub(bytes))
            .ok_or_else(|| {
                format!("repeat markers in one case expand beyond {MAX_EXPANDED_BYTES} bytes")
            })?;
        text.push_str(&unit.repeat(count));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_markers_and_keeps_plain_objects_apart() {
        assert_eq!(
            kind(&json!({ "$": "date", "value": "2026-11-27T00:00:00.000Z" })),
            Some("date")
        );
        assert_eq!(kind(&json!({ "label": "Worker" })), None);
        assert_eq!(kind(&json!({ "$": 5 })), None);
        assert!(is_undefined(&undefined()));
        assert!(!is_undefined(&Value::Null));
        assert!(holds_marker(&json!({ "a": [1, { "b": undefined() }] })));
        assert!(!holds_marker(&json!({ "a": [1, { "b": null }] })));
    }

    #[test]
    fn numbers_without_a_json_form_are_markers() {
        assert_eq!(number(f64::NAN), json!({ "$": "number", "value": "NaN" }));
        assert_eq!(
            number(f64::INFINITY),
            json!({ "$": "number", "value": "Infinity" })
        );
        assert_eq!(
            number(f64::NEG_INFINITY),
            json!({ "$": "number", "value": "-Infinity" })
        );
        assert_eq!(number(-0.0), json!({ "$": "number", "value": "-0" }));
        for value in [0.0, 1e21, -1.0, 0.5] {
            assert_eq!(number(value).as_f64(), Some(value));
        }
    }

    #[test]
    fn repeat_markers_expand_to_their_text_anywhere_in_a_value() {
        let mut value = json!([
            {"$": "repeat", "value": ["<", ["ab", 3], ">", ["x", 0]]},
            {"nested": [{"$": "repeat", "value": [["\u{1f600}", 2]]}]},
            {"$": "object", "value": {"$": "repeat", "inner": {"$": "repeat", "value": [["y", 2]]}}},
            {"$": "object", "value": {"$": "repeat", "value": [["y", 2]]}},
        ]);
        expand_repeats([&mut value]).unwrap();
        assert_eq!(
            value,
            json!([
                "<ababab>",
                {"nested": ["\u{1f600}\u{1f600}"]},
                {"$": "object", "value": {"$": "repeat", "inner": "yy"}},
                {"$": "object", "value": {"$": "repeat", "value": [["y", 2]]}},
            ])
        );
    }

    #[test]
    fn repeat_markers_expand_up_to_the_byte_limit_of_a_case() {
        let mut exact = json!({"$": "repeat", "value": ["ab", ["c", MAX_EXPANDED_BYTES - 2]]});
        expand_repeats([&mut exact]).unwrap();
        assert_eq!(exact.as_str().map(str::len), Some(MAX_EXPANDED_BYTES));

        let half = MAX_EXPANDED_BYTES / 2;
        for mut values in [
            vec![json!({"$": "repeat", "value": [["a", u64::MAX]]})],
            vec![json!({"$": "repeat", "value": [["ab", u64::MAX]]})],
            vec![json!({"$": "repeat", "value": [["a", MAX_EXPANDED_BYTES + 1]]})],
            vec![json!({"$": "repeat", "value": [["a", half], "b", ["c", half]]})],
            vec![
                json!({"$": "repeat", "value": [["a", half]]}),
                json!([{"$": "repeat", "value": [["b", half + 1]]}]),
            ],
        ] {
            let error = expand_repeats(&mut values).unwrap_err();
            assert!(error.contains("expand beyond 16777216 bytes"), "{error}");
        }
    }

    #[test]
    fn malformed_repeat_markers_are_refused() {
        for marker in [
            json!({"$": "repeat"}),
            json!({"$": "repeat", "value": "x"}),
            json!({"$": "repeat", "value": [], "extra": 1}),
            json!({"$": "repeat", "value": [["", 2]]}),
            json!({"$": "repeat", "value": [["x", -1]]}),
            json!({"$": "repeat", "value": [["x", 1.5]]}),
            json!({"$": "repeat", "value": [["x"]]}),
            json!({"$": "repeat", "value": [7]}),
        ] {
            assert!(expand_repeats([&mut marker.clone()]).is_err(), "{marker}");
        }
    }

    #[test]
    fn instance_markers_keep_the_class_name_and_encoded_own_fields() {
        let encoded = instance(
            "Reply",
            serde_json::Map::from_iter([
                ("$".to_owned(), json!("data")),
                ("field".to_owned(), undefined()),
            ]),
        );
        assert_eq!(
            encoded,
            json!({
                "$": "instance", "name": "Reply",
                "fields": {"$": "object", "value": {"$": "data", "field": {"$": "undefined"}}},
            })
        );
    }
}
