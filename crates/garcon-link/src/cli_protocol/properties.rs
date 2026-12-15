use garcon_contract::error_codes::ErrorCode;
use garcon_js::json::{parse, stringify};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

use super::{
    CLI_ENVELOPE_BYTES, CLI_REPLY_BYTES, cli_request_bytes, parse_cli_http_response,
    parse_controller_cli_request,
};
use crate::rpc_lane::RpcLane;

fn request_outcome(envelope: &Value) -> Result<(), (ErrorCode, u16)> {
    parse_controller_cli_request(envelope)
        .map(|_| ())
        .map_err(|error| (error.code, error.status))
}

fn validation_failed() -> Result<(), (ErrorCode, u16)> {
    Err((ErrorCode::VALIDATION_FAILED, 400))
}

fn envelope(instance_id: &str, query: &[[String; 2]], operation: &str, body: Value) -> Value {
    json!({
        "expectedServerInstanceId": instance_id,
        "http": { "operation": operation, "query": query, "body": body },
    })
}

fn text_of_units(units: usize, astral: &[bool]) -> String {
    let mut text = String::new();
    let mut length = 0;
    let mut choices = astral.iter().cycle();
    while length < units {
        if units - length >= 2 && choices.next().copied().unwrap_or(false) {
            text.push('\u{1f600}');
            length += 2;
        } else {
            text.push('\u{e9}');
            length += 1;
        }
    }
    text
}

fn check_instance_id(units: usize, astral: &[bool]) -> Result<(), TestCaseError> {
    let id = text_of_units(units, astral);
    let expected = if (1..=128).contains(&units) {
        Ok(())
    } else {
        validation_failed()
    };
    let request = envelope(&id, &[], "GET /api/v1/preambles", Value::Null);
    prop_assert_eq!(request_outcome(&request), expected, "{} units", units);
    Ok(())
}

fn check_query_pairs(pairs: usize) -> Result<(), TestCaseError> {
    let query = vec![["name".to_owned(), "value".to_owned()]; pairs];
    let expected = if pairs <= 128 {
        Ok(())
    } else {
        validation_failed()
    };
    let request = envelope("instance", &query, "GET /api/v1/preambles", Value::Null);
    prop_assert_eq!(request_outcome(&request), expected, "{} pairs", pairs);
    Ok(())
}

fn check_query_string(
    name_units: usize,
    value_units: usize,
    astral: &[bool],
) -> Result<(), TestCaseError> {
    let query = [[
        text_of_units(name_units, astral),
        text_of_units(value_units, astral),
    ]];
    let within = name_units <= 8192 && value_units <= 8192;
    let expected = if within { Ok(()) } else { validation_failed() };
    let request = envelope("instance", &query, "GET /api/v1/preambles", Value::Null);
    prop_assert_eq!(
        request_outcome(&request),
        expected,
        "{} and {} units",
        name_units,
        value_units
    );
    Ok(())
}

fn check_reply(
    status: f64,
    body: Value,
    retry_after: Option<String>,
    extra: Vec<(String, Value)>,
    reply_order: &[usize],
) -> Result<(), TestCaseError> {
    let mut reply = Map::new();
    for (key, value) in extra {
        if !matches!(key.as_str(), "status" | "body" | "retryAfter") {
            reply.insert(key, value);
        }
    }
    reply.insert("status".into(), json!(status));
    reply.insert("body".into(), body);
    if let Some(retry_after) = &retry_after {
        reply.insert("retryAfter".into(), json!(retry_after));
    }
    let reply = parse(&stringify(&reordered(reply, reply_order))).unwrap();
    let status_ok = status.fract() == 0.0
        && ((200.0..=299.0).contains(&status) || (400.0..=599.0).contains(&status));
    let retry_ok = retry_after.as_deref().is_none_or(|hint| {
        (1..=5).contains(&hint.len()) && hint.bytes().all(|byte| byte.is_ascii_digit())
    });
    match parse_cli_http_response(&reply) {
        Ok(admitted) => {
            prop_assert!(status_ok && retry_ok, "{}", stringify(&reply));
            prop_assert_eq!(f64::from(admitted.status), status);
            prop_assert_eq!(serde_json::to_string(&admitted).unwrap(), stringify(&reply));
        }
        Err(error) => {
            prop_assert!(!(status_ok && retry_ok), "{}", stringify(&reply));
            prop_assert_eq!(
                (error.code, error.status),
                (ErrorCode::CLI_OUTCOME_UNKNOWN, 503)
            );
        }
    }
    Ok(())
}

fn short_text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z0-9]{0,6}",
        prop::collection::vec(any::<char>(), 0..4).prop_map(String::from_iter),
    ]
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<f64>()
            .prop_filter("finite", |number| number.is_finite())
            .prop_map(Value::from),
        short_text().prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 16, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Value::Array),
            prop::collection::vec((key(), inner), 0..3)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn key() -> impl Strategy<Value = String> {
    prop_oneof![short_text(), (0..4_u32).prop_map(|index| index.to_string())]
}

fn json_object() -> impl Strategy<Value = Value> {
    prop::collection::vec((key(), json_value()), 0..4)
        .prop_map(|entries| Value::Object(entries.into_iter().collect()))
}

fn reordered(object: Map<String, Value>, order: &[usize]) -> Value {
    let mut entries: Vec<(String, Value)> = object.into_iter().collect();
    let mut reordered = Map::new();
    for &index in order {
        if !entries.is_empty() {
            let (key, value) = entries.remove(index % entries.len());
            reordered.insert(key, value);
        }
    }
    reordered.extend(entries);
    Value::Object(reordered)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn the_instance_id_is_admitted_up_to_128_utf16_units(
        units in prop_oneof![0..=4_usize, 124..=132_usize],
        astral in prop::collection::vec(any::<bool>(), 1..8),
    ) {
        check_instance_id(units, &astral)?;
    }

    #[test]
    fn the_query_is_admitted_up_to_128_pairs(pairs in prop_oneof![0..=4_usize, 126..=130_usize]) {
        check_query_pairs(pairs)?;
    }

    #[test]
    fn a_query_string_is_admitted_up_to_8192_utf16_units(
        name_units in prop_oneof![0..=2_usize, 8189..=8195_usize],
        value_units in prop_oneof![0..=2_usize, 8189..=8195_usize],
        astral in prop::collection::vec(any::<bool>(), 1..8),
    ) {
        check_query_string(name_units, value_units, &astral)?;
    }
}

#[test]
fn the_instance_id_bound_holds_at_its_edges() -> Result<(), TestCaseError> {
    for units in [0, 1, 127, 128, 129] {
        for astral in [false, true] {
            check_instance_id(units, &[astral])?;
        }
    }
    Ok(())
}

#[test]
fn the_query_pair_bound_holds_at_its_edges() -> Result<(), TestCaseError> {
    [0, 1, 127, 128, 129]
        .into_iter()
        .try_for_each(check_query_pairs)
}

#[test]
fn the_query_string_bound_holds_at_the_edges_of_each_side_and_both() -> Result<(), TestCaseError> {
    let edges = [0, 1, 8191, 8192, 8193];
    for name_units in edges {
        for value_units in edges {
            for astral in [false, true] {
                check_query_string(name_units, value_units, &[astral])?;
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn a_request_is_admitted_while_its_text_and_envelope_fit_the_lane(prefix in short_text()) {
        for (operation, lane) in [
            ("POST /api/v1/chats/search", RpcLane::Bulk),
            ("POST /api/v1/chats/stop", RpcLane::Primary),
        ] {
            let limit = cli_request_bytes(lane);
            let padded = |fill: usize| {
                let padding = format!("{prefix}{}", "x".repeat(fill));
                envelope("instance", &[], operation, json!({ "padding": padding }))
            };
            let base = stringify(&padded(0)).len();
            for overshoot in -1..=1_isize {
                let fill = (limit - CLI_ENVELOPE_BYTES - base).saturating_add_signed(overshoot);
                let request = padded(fill);
                prop_assert_eq!(stringify(&request).len(), base + fill);
                let expected = if overshoot <= 0 {
                    Ok(())
                } else {
                    Err((ErrorCode::CLI_REQUEST_TOO_LARGE, 413))
                };
                prop_assert_eq!(request_outcome(&request), expected, "{} {}", operation, overshoot);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn an_admitted_request_is_forwarded_as_the_text_it_arrived_as(
        (operation, executor_id, body) in prop_oneof![
            prop::sample::select(vec!["GET /api/v1/preambles", "GET /api/v1/chats/snapshot"])
                .prop_map(|operation| (operation, None::<String>, Value::Null)),
            (
                prop::sample::select(vec!["POST /api/v1/chats/search", "PUT /api/v1/chats/pin"]),
                json_object(),
            )
                .prop_map(|(operation, body)| (operation, None::<String>, body)),
            "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}".prop_map(|id| {
                ("GET /api/v1/executors/:executorId/connection", Some(id), Value::Null)
            }),
        ],
        query in prop::collection::vec((short_text(), short_text()), 0..4),
        http_order in prop::collection::vec(any::<usize>(), 4),
        http_first in any::<bool>(),
    ) {
        let query: Vec<[String; 2]> = if executor_id.is_some() {
            Vec::new()
        } else {
            query.into_iter().map(|(name, value)| [name, value]).collect()
        };
        let mut http = Map::new();
        http.insert("operation".into(), json!(operation));
        if let Some(executor_id) = executor_id {
            http.insert("executorId".into(), json!(executor_id));
        }
        http.insert("query".into(), json!(query));
        http.insert("body".into(), body);
        let http = reordered(http, &http_order);
        let mut request = Map::new();
        if http_first {
            request.insert("http".into(), http.clone());
        }
        request.insert("expectedServerInstanceId".into(), json!("instance"));
        request.insert("http".into(), http);
        let request = parse(&stringify(&Value::Object(request))).unwrap();
        let admitted = parse_controller_cli_request(&request)
            .map_err(|error| TestCaseError::fail(error.message))?;
        prop_assert_eq!(serde_json::to_string(&admitted).unwrap(), stringify(&request));
    }

    #[test]
    fn a_reply_is_admitted_for_a_success_or_error_status_and_a_short_retry_hint(
        status in prop_oneof![
            3 => prop::sample::select(vec![199.0, 200.0, 299.0, 300.0, 399.0, 400.0, 599.0, 600.0]),
            1 => (100..=700_u32).prop_map(f64::from),
            1 => any::<f64>().prop_filter("finite", |status| status.is_finite()),
            1 => (100..=700_u32).prop_map(|status| f64::from(status) + 0.5),
        ],
        body in json_value(),
        retry_after in prop::option::of(prop_oneof!["[0-9]{0,7}", "[0-9 a.-]{1,4}"]),
        extra in prop::collection::vec((key(), json_value()), 0..3),
        reply_order in prop::collection::vec(any::<usize>(), 6),
    ) {
        check_reply(status, body, retry_after, extra, &reply_order)?;
    }
}

#[test]
fn the_reply_status_and_retry_hint_bounds_hold_at_their_edges() -> Result<(), TestCaseError> {
    for status in [
        199.0, 200.0, 200.5, 299.0, 300.0, 399.0, 400.0, 599.0, 600.0,
    ] {
        for retry_after in [
            None,
            Some(""),
            Some("0"),
            Some("99999"),
            Some("100000"),
            Some("1 2"),
        ] {
            check_reply(
                status,
                Value::Null,
                retry_after.map(str::to_owned),
                Vec::new(),
                &[],
            )?;
        }
    }
    Ok(())
}

#[test]
fn a_reply_is_admitted_while_its_text_and_envelope_fit_8_mib() {
    let base = stringify(&json!({ "status": 200, "body": "" }));
    let room = CLI_REPLY_BYTES - CLI_ENVELOPE_BYTES - base.len();
    for overshoot in -2..=2_isize {
        let fill = room.saturating_add_signed(overshoot);
        let reply = json!({ "status": 200, "body": "x".repeat(fill) });
        assert_eq!(stringify(&reply).len(), base.len() + fill);
        let outcome = parse_cli_http_response(&reply)
            .map(|_| ())
            .map_err(|error| (error.code, error.status));
        let expected = if overshoot <= 0 {
            Ok(())
        } else {
            Err((ErrorCode::CLI_OUTCOME_UNKNOWN, 503))
        };
        assert_eq!(outcome, expected, "overshoot {overshoot}");
    }
}
