use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::strict_json;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub(crate) type Dispatcher = fn(&str, &[Value]) -> Result<Value, CaseError>;

pub(crate) fn recorded_cases(directory: &str, module: &str, dispatch: Dispatcher) {
    let stats = replay(directory, dispatch);
    assert_eq!(
        stats.with_wildcards, 0,
        "{module}: the recording has wildcards"
    );
    assert_eq!(stats.passed, stats.total, "{module}: recorded cases differ");
}

pub(crate) fn optional<T>(value: Option<T>, to_json: impl FnOnce(T) -> Value) -> Value {
    value.map_or(Value::Null, to_json)
}

pub(crate) fn plain<T: serde::Serialize>(value: Option<T>) -> Value {
    value.map_or(Value::Null, |value| serde_json::to_value(&value).unwrap())
}

pub(crate) fn typed<T>(
    function: &str,
    args: &[Value],
    parse: fn(&Value) -> Option<T>,
) -> Result<T, CaseError> {
    let value = unknown(function, args.first())?;
    parse(&value).ok_or_else(|| CaseError::unhandled(function))
}

pub(crate) fn decode_response<T: DeserializeOwned>(
    _function: &str,
    value: &Value,
) -> Result<T, CaseError> {
    strict_json::decode(value)
        .map_err(|_| CaseError::new("Error", "the typed response does not decode"))
}

pub(crate) fn confirmed_response<T: DeserializeOwned + Serialize>(
    function: &str,
    value: &Value,
    is_confirmation: fn(&T) -> bool,
) -> Result<Value, CaseError> {
    Ok(plain(
        decode_response::<T>(function, value)
            .ok()
            .filter(is_confirmation),
    ))
}
