use garcon_contract::chat_types::parse_chat_message;
use garcon_contract::chat_view::TranscriptReadPurpose;
use garcon_contract::strict_json::{self, StrictJsonError};
use garcon_contract::transcript_anchor_page::{
    TranscriptAnchorDirection, TranscriptAnchorRequest, is_transcript_anchor,
};
use serde_json::{Value, json};

const VIEW: &str = "synthetic-view";
const BACKWARD: &str = "backward";
const FORWARD: &str = "forward";

fn request_value() -> Value {
    json!({ "chatId": "synthetic-chat", "direction": BACKWARD, "anchorsRemaining": 1 })
}

fn with(base: &Value, fields: &[(&str, Value)]) -> Value {
    let mut object = base.as_object().cloned().unwrap();
    for (key, value) in fields {
        object.insert((*key).to_owned(), value.clone());
    }
    Value::Object(object)
}

fn parsed_request(value: &Value) -> TranscriptAnchorRequest {
    parse_request(value).unwrap_or_else(|error| panic!("{value}: {error}"))
}

fn parse_request(value: &Value) -> Result<TranscriptAnchorRequest, StrictJsonError> {
    strict_json::decode(value)
}

fn rule(reason: &str) -> String {
    format!("Invalid combined history request: {reason}")
}

fn json_of(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn accepts_fresh_view_qualified_cursors_and_zero_budget_continuations() {
    let base = request_value();
    assert_eq!(json_of(parsed_request(&base)), base);
    let fresh = with(
        &base,
        &[
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(3)),
        ],
    );
    assert_eq!(json_of(parsed_request(&fresh)), fresh);
    let next = with(
        &fresh,
        &[
            ("watermarkOrdinal", json!(4)),
            ("anchorsRemaining", json!(0)),
        ],
    );
    assert_eq!(json_of(parsed_request(&next)), next);
}

#[test]
fn rejects_malformed_requests() {
    let field = |fields: &[(&str, Value)]| with(&request_value(), fields);
    let mut unbudgeted = request_value();
    unbudgeted
        .as_object_mut()
        .unwrap()
        .remove("anchorsRemaining");
    let shapes = [
        (Value::Null, None),
        (json!([]), None),
        (json!({}), None),
        (unbudgeted, None),
        (field(&[("chatId", json!(""))]), Some("chatId")),
        (field(&[("direction", json!("later"))]), Some("direction")),
        (
            field(&[
                ("cursorOrdinal", json!(0.5)),
                ("transcriptViewId", json!("view")),
            ]),
            Some("cursorOrdinal"),
        ),
        (field(&[("purpose", json!("background"))]), Some("purpose")),
        (
            field(&[("anchorsRemaining", json!(-1))]),
            Some("anchorsRemaining"),
        ),
        (
            field(&[("anchorsRemaining", json!(0.5))]),
            Some("anchorsRemaining"),
        ),
        (
            field(&[("anchorsRemaining", Value::Null)]),
            Some("anchorsRemaining"),
        ),
        (
            field(&[("anchorsRemaining", json!("1"))]),
            Some("anchorsRemaining"),
        ),
    ];
    for (value, path) in shapes {
        let error = parse_request(&value)
            .err()
            .unwrap_or_else(|| panic!("accepted {value}"));
        assert_eq!(error.path(), path, "{value}: {error}");
        assert!(!error.to_string().contains("combined history"), "{error}");
    }
    let rules = [
        (
            field(&[("cursorOrdinal", json!(3))]),
            "cursor requires a view",
        ),
        (
            field(&[
                ("cursorOrdinal", json!(0)),
                ("transcriptViewId", json!("view")),
            ]),
            "backward cursor must be positive",
        ),
        (
            field(&[("watermarkOrdinal", json!(4))]),
            "watermark requires a view and cursor",
        ),
        (
            field(&[
                ("watermarkOrdinal", json!(4)),
                ("transcriptViewId", json!("view")),
            ]),
            "watermark requires a view and cursor",
        ),
        (
            field(&[
                ("watermarkOrdinal", json!(4)),
                ("cursorOrdinal", json!(6)),
                ("transcriptViewId", json!("view")),
            ]),
            "cursor exceeds watermark",
        ),
        (
            field(&[
                ("direction", json!(FORWARD)),
                ("watermarkOrdinal", json!(4)),
                ("cursorOrdinal", json!(5)),
                ("transcriptViewId", json!("view")),
            ]),
            "cursor exceeds watermark",
        ),
        (
            field(&[
                ("purpose", json!("activation")),
                ("direction", json!(FORWARD)),
            ]),
            "activation requires initial backward history",
        ),
        (
            field(&[
                ("purpose", json!("activation")),
                ("cursorOrdinal", json!(3)),
                ("transcriptViewId", json!("view")),
            ]),
            "activation requires initial backward history",
        ),
        (
            field(&[("anchorsRemaining", json!(0))]),
            "zero budget requires a continuation",
        ),
        (
            field(&[("anchorsRemaining", json!(201))]),
            "anchor budget exceeds maximum",
        ),
    ];
    for (value, reason) in rules {
        let error = parse_request(&value)
            .err()
            .unwrap_or_else(|| panic!("accepted {value}"));
        assert_eq!(
            (error.path(), error.to_string()),
            (None, rule(reason)),
            "{value}"
        );
    }
}

#[test]
fn keeps_the_recorded_request_outcomes() {
    let recorded = |fields: Value| {
        let mut request = json!({"chatId":"chat","direction":"backward","transcriptViewId":"view"});
        request
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        request
    };
    let accepted = recorded(json!({"anchorsRemaining":0,"cursorOrdinal":3,"watermarkOrdinal":4}));
    assert_eq!(json_of(parsed_request(&accepted)), accepted);
    for (fields, reason) in [
        (
            json!({"anchorsRemaining":1,"cursorOrdinal":0}),
            "backward cursor must be positive",
        ),
        (
            json!({"direction":"forward","anchorsRemaining":1,"purpose":"activation",
                "cursorOrdinal":5,"watermarkOrdinal":4}),
            "cursor exceeds watermark",
        ),
        (
            json!({"anchorsRemaining":1,"purpose":"activation","cursorOrdinal":5,
                "watermarkOrdinal":9_007_199_254_740_991_u64}),
            "watermark exceeds maximum",
        ),
    ] {
        let value = recorded(fields);
        assert_eq!(parse_request(&value).unwrap_err().to_string(), rule(reason));
    }
    let unbudgeted = json!({"chatId":"chat","direction":"backward","anchorsRemaining":null});
    assert_eq!(
        parse_request(&unbudgeted).unwrap_err().path(),
        Some("anchorsRemaining")
    );
}

#[test]
fn counts_user_assistant_and_assistant_progress_messages_as_anchors() {
    for (kind, anchor) in [
        ("user-message", true),
        ("assistant-message", true),
        ("assistant-progress", true),
        ("thinking", false),
        ("bash-tool-use", false),
    ] {
        let raw = json!({
            "type": kind, "timestamp": "t", "content": "text", "toolId": "tool-1",
            "command": "true",
        });
        let message = parse_chat_message(&raw).unwrap();
        assert_eq!(is_transcript_anchor(&message.unwrap()), anchor, "{kind}");
    }
}

#[test]
fn reads_browser_requests_without_rewriting_their_values() {
    let request =
        |direction, anchors_remaining, transcript_view_id: Option<&str>| TranscriptAnchorRequest {
            chat_id: "  synthetic-chat ".into(),
            direction,
            anchors_remaining,
            transcript_view_id: transcript_view_id.map(str::to_owned),
            cursor_ordinal: None,
            watermark_ordinal: None,
            purpose: None,
        };
    let padded = json!({"chatId":"  synthetic-chat ","direction":FORWARD,"anchorsRemaining":200.0,
        "transcriptViewId":" synthetic-view ","cursorOrdinal":-0.0,"unused":[null,{}]});
    assert_eq!(
        parsed_request(&padded),
        TranscriptAnchorRequest {
            cursor_ordinal: Some(0),
            ..request(
                TranscriptAnchorDirection::Forward,
                200,
                Some(" synthetic-view ")
            )
        }
    );
    let activation = json!({"chatId":"  synthetic-chat ","direction":BACKWARD,
        "anchorsRemaining":1,"purpose":"activation"});
    assert_eq!(
        parsed_request(&activation),
        TranscriptAnchorRequest {
            purpose: Some(TranscriptReadPurpose::Activation),
            ..request(TranscriptAnchorDirection::Backward, 1, None)
        }
    );
    let ceiling = with(
        &request_value(),
        &[
            ("anchorsRemaining", json!(0)),
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(9_007_199_254_740_991_u64)),
            ("watermarkOrdinal", json!(9_007_199_254_740_990_u64)),
        ],
    );
    assert_eq!(json_of(parsed_request(&ceiling)), ceiling);
}
