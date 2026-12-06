use std::borrow::Cow;

use serde_json::{Map, Value, json};

use crate::CaseError;
use crate::markers;

pub fn round_tripped<'a>(
    function: &str,
    argument: Option<&'a Value>,
) -> Result<Option<Cow<'a, Value>>, CaseError> {
    let Some(value) = argument else {
        return Ok(None);
    };
    if markers::is_undefined(value) {
        return Ok(None);
    }
    match json_of(value) {
        Json::Value(json) => Ok(Some(json)),
        Json::Marker => Err(CaseError::unhandled(function)),
        Json::Number(number) => Err(undeliverable(function, &number)),
    }
}

enum Json<'a> {
    Value(Cow<'a, Value>),
    Marker,
    Number(String),
}

fn json_of(value: &Value) -> Json<'_> {
    if let Some(kind) = markers::kind(value) {
        return match kind {
            "number" => match value["value"].as_str() {
                Some("-0") => Json::Value(Cow::Owned(json!(-0.0))),
                Some(number @ ("NaN" | "Infinity" | "-Infinity")) => {
                    Json::Number(number.to_owned())
                }
                _ => Json::Marker,
            },
            "object" => object_json(&value["value"]),
            "object-entries" => object_entries_json(&value["value"]),
            "utf16" => markers::utf16_projection(value)
                .map_or(Json::Marker, |text| Json::Value(Cow::Borrowed(text))),
            _ => Json::Marker,
        };
    }
    match value {
        Value::Array(items) => {
            let mut kept = Vec::with_capacity(items.len());
            for item in items {
                let json = if markers::is_undefined(item) {
                    Json::Value(Cow::Borrowed(&Value::Null))
                } else {
                    json_of(item)
                };
                match json {
                    Json::Value(json) => kept.push(json.into_owned()),
                    other => return other,
                }
            }
            Json::Value(Cow::Owned(Value::Array(kept)))
        }
        Value::Object(_) => object_json(value),
        other => Json::Value(Cow::Borrowed(other)),
    }
}

fn object_entries_json(value: &Value) -> Json<'_> {
    let Some(entries) = value.as_array() else {
        return Json::Marker;
    };
    let mut kept = Map::new();
    for entry in entries {
        let Some([key, item]) = entry.as_array().map(Vec::as_slice) else {
            return Json::Marker;
        };
        let Some(key) = key
            .as_str()
            .or_else(|| markers::utf16_projection(key).and_then(Value::as_str))
        else {
            return Json::Marker;
        };
        if markers::is_undefined(item) {
            continue;
        }
        match json_of(item) {
            Json::Value(value) => {
                kept.insert(key.to_owned(), value.into_owned());
            }
            other => return other,
        }
    }
    Json::Value(Cow::Owned(Value::Object(kept)))
}

fn object_json(value: &Value) -> Json<'_> {
    let Some(entries) = value.as_object() else {
        return Json::Marker;
    };
    let mut kept = Map::new();
    for (key, item) in entries {
        if markers::is_undefined(item) {
            continue;
        }
        match json_of(item) {
            Json::Value(json) => {
                kept.insert(key.clone(), json.into_owned());
            }
            other => return other,
        }
    }
    Json::Value(Cow::Owned(Value::Object(kept)))
}

fn undeliverable(function: &str, number: &str) -> CaseError {
    CaseError::undeliverable(format!(
        "`{function}` received {number}, which JSON cannot carry. Read the argument with `javascript_number` if the port takes a number there, or record the module again with `--json {function}:<argument index>`, which keeps the recorder from making that trap."
    ))
}

pub fn unknown<'a>(
    function: &str,
    argument: Option<&'a Value>,
) -> Result<Cow<'a, Value>, CaseError> {
    Ok(round_tripped(function, argument)?.unwrap_or(Cow::Borrowed(&Value::Null)))
}

pub fn text<'a>(function: &str, argument: Option<&'a Value>) -> Result<Option<&'a str>, CaseError> {
    match round_tripped(function, argument)? {
        None => Ok(None),
        Some(Cow::Borrowed(Value::Null)) => Ok(None),
        Some(Cow::Borrowed(value)) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| CaseError::unhandled(function)),
        Some(Cow::Owned(_)) => Err(CaseError::unhandled(function)),
    }
}

pub fn javascript_number(function: &str, argument: Option<&Value>) -> Result<f64, CaseError> {
    let Some(value) = argument else {
        return Err(CaseError::unhandled(function));
    };
    if markers::kind(value) == Some("number") {
        return match value["value"].as_str() {
            Some("NaN") => Ok(f64::NAN),
            Some("Infinity") => Ok(f64::INFINITY),
            Some("-Infinity") => Ok(f64::NEG_INFINITY),
            Some("-0") => Ok(-0.0),
            _ => Err(CaseError::unhandled(function)),
        };
    }
    value.as_f64().ok_or_else(|| CaseError::unhandled(function))
}

pub fn bigint(function: &str, argument: Option<&Value>) -> Result<u64, CaseError> {
    let decimal = match argument {
        Some(value) if markers::kind(value) == Some("bigint") => value["value"].as_str(),
        _ => None,
    };
    decimal
        .and_then(|decimal| decimal.parse().ok())
        .ok_or_else(|| CaseError::unhandled(function))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn number(text: &str) -> Value {
        json!({ "$": "number", "value": text })
    }

    fn is_negative_zero(value: &Value) -> bool {
        value
            .as_f64()
            .is_some_and(|value| value == 0.0 && value.is_sign_negative())
    }

    #[test]
    fn an_undefined_argument_is_absent() {
        assert_eq!(round_tripped("f", None), Ok(None));
        assert_eq!(round_tripped("f", Some(&markers::undefined())), Ok(None));
        assert_eq!(
            round_tripped("f", Some(&Value::Null)),
            Ok(Some(Cow::Borrowed(&Value::Null)))
        );
    }

    #[test]
    fn an_undefined_property_is_absent_and_undefined_in_an_array_is_null() {
        let recorded = json!([
            { "kept": 1, "dropped": markers::undefined(), "nested": [markers::undefined(), null, "x"] },
            markers::undefined(),
            true
        ]);
        assert_eq!(
            round_tripped("f", Some(&recorded)),
            Ok(Some(Cow::Owned(json!([
                { "kept": 1, "nested": [null, null, "x"] },
                null,
                true
            ]))))
        );
        let plain = json!({ "a": [1, null, "s"] });
        assert_eq!(
            round_tripped("f", Some(&plain)),
            Ok(Some(Cow::Borrowed(&plain)))
        );
    }

    fn not_delivered(number: &str) -> CaseError {
        CaseError::undeliverable(format!(
            "`f` received {number}, which JSON cannot carry. Read the argument with `javascript_number` if the port takes a number there, or record the module again with `--json f:<argument index>`, which keeps the recorder from making that trap."
        ))
    }

    #[test]
    fn negative_zero_stays_negative_zero() {
        let argument = number("-0");
        let json = round_tripped("f", Some(&argument))
            .expect("a value")
            .expect("a value");
        assert!(is_negative_zero(&json));
        let nested = json!({ "a": [number("-0"), markers::undefined()] });
        let json = round_tripped("f", Some(&nested))
            .expect("a value")
            .expect("a value");
        assert!(is_negative_zero(&json["a"][0]));
        assert!(json["a"][1].is_null());
    }

    #[test]
    fn nan_and_the_infinities_fail_the_case_and_reach_no_port_as_something_else() {
        for recorded in ["NaN", "Infinity", "-Infinity"] {
            assert_eq!(
                round_tripped("f", Some(&number(recorded))),
                Err(not_delivered(recorded))
            );
            assert_eq!(
                unknown("f", Some(&number(recorded))),
                Err(not_delivered(recorded))
            );
            assert_eq!(
                text("f", Some(&number(recorded))),
                Err(not_delivered(recorded))
            );
            let nested = json!({ "a": [1, { "b": number(recorded) }] });
            assert_eq!(
                round_tripped("f", Some(&nested)),
                Err(not_delivered(recorded))
            );
            assert!(javascript_number("f", Some(&number(recorded))).is_ok());
        }
    }

    #[test]
    fn an_object_with_a_dollar_property_is_its_json() {
        let recorded =
            json!({ "$": "object", "value": { "$": "date", "when": markers::undefined() } });
        assert_eq!(
            round_tripped("f", Some(&recorded)),
            Ok(Some(Cow::Owned(json!({ "$": "date" }))))
        );
        let nested = json!({ "list": [{ "$": "object", "value": { "$": 5 } }] });
        assert_eq!(
            round_tripped("f", Some(&nested)),
            Ok(Some(Cow::Owned(json!({ "list": [{ "$": 5 }] }))))
        );
    }

    #[test]
    fn a_marker_json_cannot_hold_is_not_handled() {
        for recorded in [
            json!({ "$": "date", "value": "2026-11-27T00:00:00.000Z" }),
            json!({ "$": "map", "value": [["k", 1]] }),
            json!({ "$": "set", "value": [1] }),
            json!({ "$": "bigint", "value": "10" }),
            json!({ "$": "bytes", "value": "AQID" }),
            json!({ "$": "error", "name": "Error", "message": "x", "properties": {} }),
            json!({ "$": "unknown-kind" }),
            json!({ "a": { "$": "date", "value": "2026-11-27T00:00:00.000Z" } }),
            json!({ "a": { "$": "object", "value": { "$": "date", "x": { "$": "set", "value": [] } } } }),
            json!({ "$": "object", "value": "not an object" }),
        ] {
            assert_eq!(
                round_tripped("f", Some(&recorded)),
                Err(CaseError::unhandled("f")),
                "{recorded}"
            );
        }
    }

    #[test]
    fn unknown_reads_undefined_and_null_alike() {
        assert_eq!(unknown("f", None), Ok(Cow::Borrowed(&Value::Null)));
        assert_eq!(
            unknown("f", Some(&markers::undefined())),
            Ok(Cow::Borrowed(&Value::Null))
        );
        assert_eq!(
            unknown("f", Some(&Value::Null)),
            Ok(Cow::Borrowed(&Value::Null))
        );
        let value = json!({ "a": 1 });
        assert_eq!(unknown("f", Some(&value)), Ok(Cow::Borrowed(&value)));
    }

    #[test]
    fn text_is_a_string_and_none_for_undefined_or_null() {
        assert_eq!(text("f", Some(&json!("chat-1"))), Ok(Some("chat-1")));
        assert_eq!(text("f", Some(&json!(""))), Ok(Some("")));
        assert_eq!(text("f", None), Ok(None));
        assert_eq!(text("f", Some(&markers::undefined())), Ok(None));
        assert_eq!(text("f", Some(&Value::Null)), Ok(None));
        for not_text in [
            json!(1),
            json!(true),
            json!(number("-0")),
            json!(["a"]),
            json!({ "a": "b" }),
        ] {
            assert_eq!(
                text("f", Some(&not_text)),
                Err(CaseError::unhandled("f")),
                "{not_text}"
            );
        }
    }

    #[test]
    fn a_javascript_number_is_exact_and_keeps_what_json_cannot_hold() {
        let exact: [(Value, f64); 5] = [
            (json!(1), 1.0),
            (json!(1e21), 1e21),
            (json!(1e-7), 1e-7),
            (json!(9_007_199_254_740_992_u64), 9_007_199_254_740_992.0),
            (json!(-0.5), -0.5),
        ];
        for (recorded, expected) in exact {
            let read = javascript_number("f", Some(&recorded)).expect("a number");
            assert_eq!(read.to_bits(), expected.to_bits(), "{recorded}");
        }
        assert!(is_negative_zero(&json!(
            javascript_number("f", Some(&number("-0"))).expect("a number")
        )));
        assert!(
            javascript_number("f", Some(&number("NaN")))
                .expect("a number")
                .is_nan()
        );
        assert_eq!(
            javascript_number("f", Some(&number("Infinity"))).expect("a number"),
            f64::INFINITY
        );
        assert_eq!(
            javascript_number("f", Some(&number("-Infinity"))).expect("a number"),
            f64::NEG_INFINITY
        );
        for not_number in [json!("1"), json!(null), json!([1]), number("other")] {
            assert_eq!(
                javascript_number("f", Some(&not_number)),
                Err(CaseError::unhandled("f")),
                "{not_number}"
            );
        }
        assert_eq!(javascript_number("f", None), Err(CaseError::unhandled("f")));
    }

    #[test]
    fn a_bigint_is_read_from_its_digits() {
        let bigint = |digits: &str| json!({ "$": "bigint", "value": digits });
        assert_eq!(
            super::bigint("f", Some(&bigint("1783725900000123456"))),
            Ok(1_783_725_900_000_123_456)
        );
        for not_bigint in [
            bigint("-1"),
            bigint("18446744073709551616"),
            bigint("ten"),
            json!(10),
            json!("10"),
        ] {
            assert_eq!(
                super::bigint("f", Some(&not_bigint)),
                Err(CaseError::unhandled("f")),
                "{not_bigint}"
            );
        }
        assert_eq!(super::bigint("f", None), Err(CaseError::unhandled("f")));
    }
}
