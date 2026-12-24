use garcon_js::{trim, utf16};
use serde::{Deserialize, Serialize};

use crate::trimmed_string::NonEmptyTrimmedString;

pub const CHAT_TITLE_MAX_BYTES: usize = 4 * 1024;

pub fn is_chat_title_within_limit(title: &str) -> bool {
    utf16::len(title) <= CHAT_TITLE_MAX_BYTES && title.len() <= CHAT_TITLE_MAX_BYTES
}

pub fn fit_derived_chat_title(title: &str, suffix: &str) -> String {
    let available = CHAT_TITLE_MAX_BYTES.saturating_sub(suffix.len());
    let prefix_end = title.floor_char_boundary(available);
    let mut result = String::with_capacity(prefix_end + suffix.len());
    result.push_str(&title[..prefix_end]);
    result.push_str(suffix);
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "UpdateChatTitleBody")]
pub struct UpdateChatTitleRequest {
    pub chat_id: String,
    pub title: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateChatTitleBody {
    chat_id: NonEmptyTrimmedString,
    title: BoundedTitle,
}

#[derive(Deserialize)]
#[serde(try_from = "NonEmptyTrimmedString")]
struct BoundedTitle(NonEmptyTrimmedString);

const TITLE_TOO_LONG: &str = "expected a title within the 4096-byte limit";

impl TryFrom<NonEmptyTrimmedString> for BoundedTitle {
    type Error = &'static str;

    fn try_from(title: NonEmptyTrimmedString) -> Result<Self, Self::Error> {
        if is_chat_title_within_limit(title.as_str()) {
            Ok(Self(title))
        } else {
            Err(TITLE_TOO_LONG)
        }
    }
}

impl From<UpdateChatTitleBody> for UpdateChatTitleRequest {
    fn from(body: UpdateChatTitleBody) -> Self {
        Self {
            chat_id: body.chat_id.into_string(),
            title: body.title.0.into_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateChatTitleResponse {
    pub success: bool,
    pub chat_id: String,
    pub title: String,
    pub changed: bool,
}

impl UpdateChatTitleResponse {
    pub fn is_confirmation(&self) -> bool {
        self.success && is_canonical(&self.chat_id) && is_canonical(&self.title)
    }
}

fn is_canonical(text: &str) -> bool {
    !text.is_empty() && trim(text) == text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn derived_titles_reserve_suffix_bytes_without_splitting_unicode_characters() {
        let title = fit_derived_chat_title(&"\u{1f600}".repeat(CHAT_TITLE_MAX_BYTES), " (123)");
        assert!(title.ends_with(" (123)"));
        assert!(title.len() <= CHAT_TITLE_MAX_BYTES);
        assert_eq!(
            title,
            format!(
                "{} (123)",
                "\u{1f600}".repeat((CHAT_TITLE_MAX_BYTES - 6) / 4)
            )
        );
    }

    #[test]
    fn validates_canonical_title_responses() {
        let response =
            json!({"success":true,"chatId":"chat-a","title":"New title","changed":false});
        let decoded: UpdateChatTitleResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(json!(decoded), response);
    }
}
