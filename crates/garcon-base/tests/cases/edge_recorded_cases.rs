use bytes::Bytes;
use garcon_base::errors::{ErrorInput, NamedError};
use garcon_base::{errors, http_body};
use garcon_cases::{CaseError, markers, replay, round_tripped, text, unknown};
use http::{Request, header};
use http_body_util::Full;
use serde_json::{Value, json};

fn required_text<'a>(function: &str, value: Option<&'a Value>) -> Result<&'a str, CaseError> {
    text(function, value)?.ok_or_else(|| CaseError::unhandled(function))
}

fn duplicate_header_values(
    function: &str,
    argument: Option<&Value>,
) -> Result<Vec<String>, CaseError> {
    let raw = unknown(function, argument)?;
    serde_json::from_value(raw.into_owned()).map_err(|_| CaseError::unhandled(function))
}

#[test]
fn errors_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/errors"
        ),
        |function, args| {
            let named;
            let value;
            let input = if let Some(error) = args
                .first()
                .filter(|value| markers::kind(value) == Some("error"))
            {
                named = NamedError {
                    name: required_text(function, error.get("name"))?.to_owned(),
                    message: required_text(function, error.get("message"))?.to_owned(),
                    code: error["properties"]["code"].as_str().map(str::to_owned),
                };
                ErrorInput::Error(&named)
            } else {
                value = round_tripped(function, args.first())?;
                value
                    .as_deref()
                    .map_or(ErrorInput::Undefined, ErrorInput::Json)
            };
            match function {
                "errorMessage" => Ok(json!(errors::error_message(
                    input,
                    text(function, args.get(1))?
                ))),
                "hasNodeErrorCode" => Ok(json!(errors::has_node_error_code(
                    input,
                    required_text(function, args.get(1))?
                ))),
                "diagnosticErrorCode" => Ok(json!(errors::diagnostic_error_code(input))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn edge_parity_cases_match() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/edge-parity"
        ),
        |function, args| match function {
            "jsonBodyFixture" => {
                let content_type = text(function, args.first())?;
                let body = text(function, args.get(1))?.unwrap_or_default();
                http_body::parse_json_text_body(content_type, body)
                    .map_err(|error| CaseError::new("MalformedJsonError", error.to_string()))
            }
            "jsonBytesBodyFixture" => {
                let content_type = required_text(function, args.first())?;
                let body = required_text(function, args.get(1))?;
                let request = Request::builder()
                    .header(header::CONTENT_TYPE, content_type)
                    .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
                    .map_err(|error| CaseError::new("Error", error.to_string()))?;
                runtime
                    .block_on(http_body::parse_json_body(request))
                    .map_err(|error| match error {
                        http_body::JsonBodyError::Malformed(error) => {
                            CaseError::new("MalformedJsonError", error.to_string())
                        }
                        http_body::JsonBodyError::Read(never) => match never {},
                    })
            }
            "bearerFixture" => {
                let mut request = Request::builder();
                if let Some(authorization) = text(function, args.first())? {
                    request = request.header(header::AUTHORIZATION, authorization);
                }
                let request = request
                    .body(())
                    .map_err(|error| CaseError::new("Error", error.to_string()))?;
                Ok(json!(http_body::get_token_from_request(&request)))
            }
            "duplicateJsonBodyFixture" => {
                let mut builder = Request::builder();
                for header in duplicate_header_values(function, args.first())? {
                    builder = builder.header(header::CONTENT_TYPE, header);
                }
                let bytes =
                    Bytes::copy_from_slice(required_text(function, args.get(1))?.as_bytes());
                let request = builder
                    .body(Full::new(bytes))
                    .map_err(|error| CaseError::new("Error", error.to_string()))?;
                runtime
                    .block_on(http_body::parse_json_body(request))
                    .map_err(|error| match error {
                        http_body::JsonBodyError::Malformed(error) => {
                            CaseError::new("MalformedJsonError", error.to_string())
                        }
                        http_body::JsonBodyError::Read(never) => match never {},
                    })
            }
            "duplicateBearerFixture" => {
                let mut builder = Request::builder();
                for header in duplicate_header_values(function, args.first())? {
                    builder = builder.header(header::AUTHORIZATION, header);
                }
                let request = builder
                    .body(())
                    .map_err(|error| CaseError::new("Error", error.to_string()))?;
                Ok(json!(http_body::get_token_from_request(&request)))
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
    assert_eq!(stats.total, 23);
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}
