use garcon_js::{trim, utf16};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;

use crate::{
    chat_id::{ChatId, parse_chat_id},
    scheduled_prompts::SCHEDULED_PROMPT_MAX_LENGTH,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderScheduledPromptRequest {
    pub chat_id: ChatId,
    #[serde(deserialize_with = "scheduled_prompt_text")]
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderScheduledPromptResponse {
    pub success: bool,
    pub chat_id: ChatId,
    pub expanded_text: String,
}

fn scheduled_prompt_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let prompt = String::deserialize(deserializer)?;
    if is_valid_prompt(&prompt) {
        Ok(prompt)
    } else {
        Err(D::Error::custom(
            "expected a prompt that is not blank and within the length limit",
        ))
    }
}

fn is_valid_prompt(text: &str) -> bool {
    !trim(text).is_empty() && utf16::len(text) <= SCHEDULED_PROMPT_MAX_LENGTH
}

fn valid_prompt(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| is_valid_prompt(text))
}

pub fn parse_render_scheduled_prompt_response(
    value: &Value,
) -> Option<RenderScheduledPromptResponse> {
    let raw = value.as_object()?;
    if raw.get("success")?.as_bool() != Some(true) {
        return None;
    }
    let expanded_text = valid_prompt(raw.get("expandedText")?)?.to_owned();
    let chat_id = parse_chat_id(raw.get("chatId")?).ok()?;
    Some(RenderScheduledPromptResponse {
        success: true,
        chat_id,
        expanded_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_literal_whitespace_and_the_prospective_chat_id() {
        let request = json!({"chatId":"1783725900000200","prompt":"  literal \n"});
        let read: RenderScheduledPromptRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(json!(read), request);
        for invalid in [
            json!({"chatId":"invalid","prompt":"text"}),
            json!({"chatId":"1783725900000200","prompt":" \n "}),
            json!({"chatId":"1783725900000200","prompt":"x".repeat(SCHEDULED_PROMPT_MAX_LENGTH + 1)}),
            json!({"chatId":"1783725900000200","prompt":7}),
        ] {
            assert!(
                serde_json::from_value::<RenderScheduledPromptRequest>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
    }
}
