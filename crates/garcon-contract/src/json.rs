use serde_json::{Map, Value};

pub type JsonPrimitive = Value;

pub type JsonValue = Value;

pub type JsonObject = Map<String, Value>;

pub fn stable_json_stringify(value: &Value) -> String {
    garcon_js::json::stable_stringify(value)
}

pub fn is_record(value: &Value) -> bool {
    value.is_object()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_keyed_objects() {
        assert!(is_record(&json!({ "value": 1 })));
    }

    #[test]
    fn rejects_non_record_json_values() {
        assert!(!is_record(&Value::Null));
        assert!(!is_record(&json!([])));
        assert!(!is_record(&json!("value")));
        assert!(!is_record(&json!(1)));
        assert!(!is_record(&json!(true)));
    }

    #[test]
    fn sorts_object_keys_recursively_while_preserving_array_order_and_json_semantics() {
        let first =
            json!({ "z": 1, "nested": { "b": 2, "a": 1 }, "rows": [{ "y": 2, "x": 1 }, 3] });
        let second =
            json!({ "rows": [{ "x": 1, "y": 2 }, 3], "nested": { "a": 1, "b": 2 }, "z": 1 });
        assert_eq!(
            stable_json_stringify(&first),
            stable_json_stringify(&second)
        );
        assert_eq!(
            stable_json_stringify(&first),
            r#"{"nested":{"a":1,"b":2},"rows":[{"x":1,"y":2},3],"z":1}"#
        );
        assert_ne!(
            stable_json_stringify(&json!([2, 1])),
            stable_json_stringify(&json!([1, 2]))
        );
        assert_eq!(
            stable_json_stringify(&json!({ "kept": null })),
            r#"{"kept":null}"#
        );
    }

    #[test]
    fn sorts_keys_as_javascript_sorts_strings() {
        assert_eq!(
            stable_json_stringify(
                &json!({ "b": 1, "10": 2, "1": 3, "\u{FF5E}": 4, "\u{1F600}": 5 })
            ),
            "{\"1\":3,\"10\":2,\"b\":1,\"\u{1F600}\":5,\"\u{FF5E}\":4}"
        );
        assert_eq!(
            stable_json_stringify(&json!({ "a": 1.0, "b": [1e21] })),
            r#"{"a":1,"b":[1e+21]}"#
        );
    }
}
