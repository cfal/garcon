use std::io::{self, Write};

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
        serde_json::to_writer(JsonBudget(max_bytes), &result).map_err(|_| TOO_LARGE)?;
        Ok(result)
    }
}

struct JsonBudget(usize);

impl Write for JsonBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
