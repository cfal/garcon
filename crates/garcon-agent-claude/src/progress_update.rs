use garcon_js::trim;
use serde_json::Value;

const UPDATES_DISPLAY: &str = "updates";
const ANTHROPIC_REQUEST_ID_PREFIX: &str = "req_";
const CLAUDE_MODEL_PREFIX: &str = "claude-";

pub(crate) fn thinking_text(part: &Value) -> Option<&str> {
    part["thinking"].as_str().filter(|text| !text.is_empty())
}

fn nonblank(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !trim(text).is_empty())
}

pub(crate) fn is_progress_update(
    display: &Value,
    request_id: &Value,
    model: &Value,
    part: &Value,
) -> bool {
    display == UPDATES_DISPLAY
        && request_id
            .as_str()
            .is_some_and(|id| id.starts_with(ANTHROPIC_REQUEST_ID_PREFIX))
        && model
            .as_str()
            .is_some_and(|model| model.starts_with(CLAUDE_MODEL_PREFIX))
        && nonblank(&part["signature"])
        && nonblank(&part["thinking"])
}
