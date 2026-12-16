use std::collections::BTreeMap;

use garcon_base::http_body::MalformedJsonError;
use http::Request;
use serde::Deserialize;

use super::*;
use crate::json_route::InvalidRequestBody;
use crate::listener::RequestBody;

const CODE: &str = "WORKFLOW_VALIDATION_FAILED";

#[test]
fn declared_bytes_allow_the_limit_and_preserve_numeric_header_coercion() {
    for value in [" 008 ", "8.0", "8, 9", "NaN", "-1"] {
        assert!(!exceeds_byte_limit(value, 8), "{value}");
    }
    for value in ["9", "8.1", "9e0", "18446744073709551616"] {
        assert!(exceeds_byte_limit(value, 8), "{value}");
    }
}

fn too_large(limit: usize) -> DomainError {
    DomainError::new(
        garcon_contract::error_codes::ErrorCode::WORKFLOW_REQUEST_TOO_LARGE,
        format!("over {limit}"),
        413,
        false,
    )
}

fn busy() -> DomainError {
    DomainError::new(
        garcon_contract::error_codes::ErrorCode::WORKFLOW_EVALUATION_BUSY,
        "busy",
        503,
        true,
    )
}

fn limit(bytes: usize) -> ByteLimit {
    ByteLimit {
        bytes,
        exceeded: too_large,
    }
}

fn budget(bytes: usize) -> BodyBudget {
    BodyBudget {
        buffered: Box::leak(Box::new(Semaphore::new(bytes))),
        exhausted: busy,
    }
}

fn request(body: &[u8], content_type: Option<&str>, declared: Option<usize>) -> HttpRequest {
    let mut builder = Request::post("http://localhost/api/v1/workflows/validate");
    if let Some(content_type) = content_type {
        builder = builder.header(CONTENT_TYPE, content_type);
    }
    if let Some(declared) = declared {
        builder = builder.header(CONTENT_LENGTH, declared.to_string());
    }
    builder
        .body(RequestBody::new(
            http_body_util::Full::new(Bytes::copy_from_slice(body)),
            CancellationToken::new(),
        ))
        .expect("a valid request")
}

fn status(error: &(dyn Error + 'static)) -> u16 {
    error
        .downcast_ref::<DomainError>()
        .map(|error| error.status)
        .unwrap_or_default()
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Probe {
    name: String,
    #[serde(default)]
    values: Vec<u32>,
}

#[tokio::test]
async fn refuses_declared_and_streamed_bodies_over_the_route_limit() {
    let declared = read_bounded_body(
        request(b"{}", Some(JSON_MEDIA), Some(65)),
        limit(64),
        budget(1 << 20),
    )
    .await
    .expect_err("the declared length is over the limit");
    assert_eq!(status(declared.as_ref()), 413);
    let streamed = read_bounded_body(
        request(&[b' '; 65], Some(JSON_MEDIA), None),
        limit(64),
        budget(1 << 20),
    )
    .await
    .expect_err("the streamed body is over the limit");
    assert_eq!(status(streamed.as_ref()), 413);
    let exact = read_bounded_body(
        request(&[b' '; 64], Some(JSON_MEDIA), None),
        limit(64),
        budget(1 << 20),
    )
    .await
    .expect("a body at the limit is accepted");
    assert_eq!(exact.len(), 64);
}

#[tokio::test]
async fn holds_undecoded_bytes_against_a_shared_budget_until_decoded() {
    let shared = budget(100);
    let body = br#"{"name":"first","values":[1,2,3]}"#;
    let first = read_bounded_body(
        request(body, Some(JSON_MEDIA), None),
        limit(1 << 20),
        shared,
    )
    .await
    .expect("the first body fits the budget");
    let second = read_bounded_body(
        request(&[b' '; 80], Some(JSON_MEDIA), None),
        limit(1 << 20),
        shared,
    )
    .await
    .expect_err("the budget is held by the first body");
    assert_eq!(status(second.as_ref()), 503);
    let probe: Probe = decode_json_body(&first, CODE).expect("the first body decodes");
    assert_eq!(probe.name, "first");
    drop(first);
    read_bounded_body(
        request(&[b' '; 80], Some(JSON_MEDIA), None),
        limit(1 << 20),
        shared,
    )
    .await
    .expect("the budget is released when the first body is dropped");
}

#[tokio::test]
async fn decodes_with_the_request_reader_semantics() {
    let read = |bytes: &[u8], media: Option<&str>| {
        let body = request(bytes, media, None);
        async move {
            read_bounded_body(body, limit(1 << 20), budget(1 << 20))
                .await
                .expect("the body is read")
        }
    };
    let bom = read(b"\xef\xbb\xbf{\"name\":\"bom\"}", Some(JSON_MEDIA)).await;
    assert_eq!(
        decode_json_body::<Probe>(&bom, CODE).expect("a byte order mark is skipped"),
        Probe {
            name: "bom".into(),
            values: Vec::new()
        }
    );
    let surrogate = read(br#"{"name":"\ud800"}"#, Some(JSON_MEDIA)).await;
    let error =
        decode_json_body::<Probe>(&surrogate, CODE).expect_err("lone surrogates are refused");
    assert!(error.is::<MalformedJsonError>());
    let mistyped = read(br#"{"name":3}"#, Some(JSON_MEDIA)).await;
    let error = decode_json_body::<Probe>(&mistyped, CODE).expect_err("the field type is wrong");
    assert!(error.is::<InvalidRequestBody>());
    let untyped = read(br#"{"name":"ignored"}"#, Some("text/plain")).await;
    assert!(untyped.is_empty());
    let empty: BTreeMap<String, Value> =
        decode_json_body(&untyped, CODE).expect("a non-JSON body reads as {}");
    assert!(empty.is_empty());
}

#[test]
fn bounds_the_actual_encoded_bytes_including_escapes() {
    let control = "\u{1}".repeat(1000);
    assert!(control.len() < 1500);
    let error = encode_json_bounded(&control, 1500).expect_err("escaping expands the output");
    assert!(matches!(
        error,
        EncodeError::TooLarge {
            encoded: 6002,
            limit: 1500
        }
    ));
    let encoded = encode_json_bounded(&control, 6002).expect("the exact size fits");
    assert_eq!(encoded.bytes().len(), 6002);
}

#[tokio::test]
async fn the_codec_decodes_and_encodes_off_the_calling_thread() {
    let codec = JsonCodec::new();
    let signal = CancellationToken::new();
    let body = JsonBody::json(Bytes::from_static(br#"{"name":"codec","values":[7]}"#));
    let probe: Probe = codec
        .decode(body, CODE, &signal)
        .await
        .expect("the codec decodes");
    assert_eq!(probe.values, [7]);
    let encoded = codec
        .encode(vec!["x".repeat(10)], limit(64), &signal)
        .await
        .expect("a small reply encodes");
    assert_eq!(encoded.bytes().as_ref(), br#"["xxxxxxxxxx"]"#);
    let error = codec
        .encode("\u{1}".repeat(100), limit(64), &signal)
        .await
        .expect_err("the encoded reply is over its limit");
    assert_eq!(status(error.as_ref()), 413);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let error = codec
        .encode("late".to_owned(), limit(64), &cancelled)
        .await
        .expect_err("a cancelled caller does not encode");
    assert!(garcon_interface::diagnostics::is_abort_error(
        error.as_ref()
    ));
    codec.close_and_join().await;
    for error in [
        codec
            .encode("closed".to_owned(), limit(64), &signal)
            .await
            .expect_err("a closed codec encodes nothing"),
        codec
            .decode::<Probe>(JsonBody::json(b"{}".as_slice()), CODE, &signal)
            .await
            .expect_err("a closed codec decodes nothing"),
    ] {
        let error = error
            .downcast_ref::<DomainError>()
            .expect("a shutdown error");
        assert_eq!(
            (error.status, error.code),
            (
                503,
                garcon_contract::error_codes::ErrorCode::SERVER_SHUTTING_DOWN
            )
        );
    }
}
