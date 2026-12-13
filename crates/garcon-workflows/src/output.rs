use garcon_contract::script::script_fits_encoded;
use serde_json::{Value, json};

pub enum SuccessfulOutput<'a> {
    Agent(&'a str),
    AgentWithChat { text: &'a str, chat_id: &'a str },
    Shell(&'a str),
}

impl SuccessfulOutput<'_> {
    pub fn bounded_result(self, max_bytes: usize) -> Result<Value, &'static str> {
        const TOO_LARGE: &str = "The completed output exceeds the workflow result limit.";
        let text = match self {
            Self::Agent(text) | Self::AgentWithChat { text, .. } | Self::Shell(text) => text,
        };
        if text.len() > max_bytes {
            return Err(TOO_LARGE);
        }
        let result = match self {
            Self::Agent(text) | Self::AgentWithChat { text, .. } if text.trim().is_empty() => {
                return Err("The settled turn has no required answer text.");
            }
            Self::Agent(text) => json!({ "text": text }),
            Self::AgentWithChat { text, chat_id } => json!({ "text": text, "chat_id": chat_id }),
            Self::Shell(output) => json!({ "exit_code": 0, "output": output, "complete": true }),
        };
        if !script_fits_encoded(&result, max_bytes) {
            return Err(TOO_LARGE);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_budget_includes_utf8_escaping_and_record_overhead() {
        let text = "\u{e9}\n";
        let max_bytes = "{\"text\":\"\u{e9}\\n\"}".len();
        assert_eq!(
            SuccessfulOutput::Agent(text).bounded_result(max_bytes),
            Ok(json!({ "text": text }))
        );
        assert_eq!(
            SuccessfulOutput::Agent(text).bounded_result(max_bytes - 1),
            Err("The completed output exceeds the workflow result limit.")
        );
    }
}
