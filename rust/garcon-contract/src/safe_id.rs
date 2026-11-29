use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

static SAFE_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: this fixed ASCII identifier pattern is valid.
    Regex::new(r"^[a-z][a-z0-9_-]{1,63}$").expect("safe ID pattern compiles")
});

pub(crate) fn is_safe_id(value: &Value) -> bool {
    value.as_str().is_some_and(|id| SAFE_ID_RE.is_match(id))
}
