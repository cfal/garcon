use std::fmt;

use garcon_js::json::Opaque;
use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use serde_json::Value;

pub const REQUEST_JSON_TOKEN: &str = "$garcon::RequestJson";

#[derive(Clone, Serialize)]
#[serde(transparent)]
pub struct RequestJson(Opaque);

impl RequestJson {
    pub fn as_value(&self) -> &Value {
        self.0.as_value()
    }

    pub fn into_value(self) -> Value {
        self.0.into_value()
    }
}

impl<'de> Deserialize<'de> for RequestJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_newtype_struct(REQUEST_JSON_TOKEN, RequestJsonVisitor)
    }
}

struct RequestJsonVisitor;

impl<'de> Visitor<'de> for RequestJsonVisitor {
    type Value = RequestJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<RequestJson, D::Error> {
        Opaque::deserialize(deserializer).map(RequestJson)
    }
}

#[cfg(test)]
mod tests {
    use garcon_js::json::{MAX_JSON_DEPTH, parse};
    use serde_json::json;

    use super::*;

    #[test]
    fn holds_any_json_value_and_round_trips() {
        for value in [
            json!(null),
            json!(7),
            json!("text"),
            json!([1, {"a": [null]}]),
            json!({"b": {}}),
        ] {
            let read: RequestJson = serde_json::from_value(value.clone()).unwrap();
            let normalized = Opaque::from_value(value.clone());
            assert_eq!(read.as_value(), normalized.as_value());
            let written = garcon_js::json::to_string(&read).unwrap();
            assert_eq!(written, garcon_js::json::to_string(&normalized).unwrap());
            let reread: RequestJson = garcon_js::json::from_str(&written).unwrap();
            assert_eq!(reread.as_value(), read.as_value());
        }
    }

    #[test]
    fn clones_writes_and_drops_a_deep_value_on_a_small_stack() {
        let depth = MAX_JSON_DEPTH - 1;
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let deep = RequestJson(Opaque::from_value(parse(&text).unwrap()));
        let written = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let copy = deep.clone();
                let written = garcon_js::json::to_vec(&copy).unwrap().len();
                drop((copy, deep));
                written
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(written, 2 * depth);
    }
}
