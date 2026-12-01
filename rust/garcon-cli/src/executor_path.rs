use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

static DRIVE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: Constant pattern.
    Regex::new(r"(?i)^[a-z]:[\\/]").expect("valid drive path pattern")
});
static UNC_PATH: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: Constant pattern.
    Regex::new(r"^\\\\[^\\]+\\[^\\]+(?:\\|$)").expect("valid UNC path pattern")
});

pub fn is_absolute_executor_path(value: &Value) -> bool {
    value.as_str().is_some_and(|value| {
        !value.contains('\0')
            && (value.starts_with('/') || DRIVE_PATH.is_match(value) || UNC_PATH.is_match(value))
    })
}
