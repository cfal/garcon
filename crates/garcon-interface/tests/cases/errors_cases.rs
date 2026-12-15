use garcon_base::errors::{ErrorInput, NamedError};
use garcon_cases::{CaseError, markers, replay, round_tripped, text};
use garcon_interface::diagnostics::diagnostic_error_code;
use serde_json::{Value, json};

fn required_text<'a>(function: &str, value: Option<&'a Value>) -> Result<&'a str, CaseError> {
    text(function, value)?.ok_or_else(|| CaseError::unhandled(function))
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
                "diagnosticErrorCode" => Ok(json!(diagnostic_error_code(input))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.total, 61);
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}
