use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

static GARCON_AGENT_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$").expect("valid agent reference pattern")
});

pub fn is_agent_reference(value: &str) -> bool {
    GARCON_AGENT_REF.is_match(value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GarconAgentRequestOptions {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(rename = "async")]
    pub asynchronous: bool,
}

#[cfg(test)]
mod tests {
    use super::is_agent_reference;

    #[test]
    fn references_require_an_ascii_alphanumeric_start_and_at_most_64_characters() {
        assert!(is_agent_reference(&format!("a{}", "._-".repeat(21))));
        for value in ["", "_sample", &"x".repeat(65), "sample\n", "a\u{e9}"] {
            assert!(!is_agent_reference(value));
        }
    }
}
