use garcon_js::{
    json::{self, Opaque},
    utf16,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

fn stable_stringify(value: &Value, out: &mut String) {
    match value {
        Value::Array(elements) => {
            out.push('[');
            for (index, element) in elements.iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                stable_stringify(element, out);
            }
            out.push(']');
        }
        Value::Object(object) => {
            let mut fields: Vec<_> = object.iter().collect();
            fields.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (index, (key, value)) in fields.into_iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                out.push_str(&json::stringify(&Value::String(key.clone())));
                out.push(':');
                stable_stringify(value, out);
            }
            out.push('}');
        }
        other => out.push_str(&json::stringify(other)),
    }
}

fn sha256(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn compact_attachment(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let Some(data) = object.get("data").and_then(Value::as_str) else {
        return value.clone();
    };
    let mut compact: Map<_, _> = object
        .iter()
        .filter(|(key, _)| key.as_str() != "data")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    compact.insert("dataSha256".into(), Value::String(sha256(data)));
    compact.insert("dataLength".into(), Value::from(utf16::len(data)));
    Value::Object(compact)
}

fn compact_payload_value(value: &Value, key: Option<&str>) -> Value {
    match value {
        Value::Array(elements) if key == Some("images") => {
            Value::Array(elements.iter().map(compact_attachment).collect())
        }
        Value::Array(elements) => Value::Array(
            elements
                .iter()
                .map(|item| compact_payload_value(item, None))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| (key.clone(), compact_payload_value(value, Some(key))))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn compact_command_payload(payload: &Opaque) -> Opaque {
    Opaque::from_value(compact_payload_value(payload.as_value(), None))
}

pub fn command_payload_hash(payload: &Opaque) -> String {
    compacted_payload_hash(&compact_command_payload(payload))
}

pub(super) fn compacted_payload_hash(payload: &Opaque) -> String {
    let mut text = String::new();
    stable_stringify(payload, &mut text);
    sha256(&text)
}
