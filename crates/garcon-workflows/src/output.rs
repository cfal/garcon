use garcon_contract::script::script_fits_encoded;
use serde_json::{Value, json};

pub fn bounded_agent_result(
    text: &str,
    chat_id: &str,
    max_bytes: usize,
) -> Result<Value, &'static str> {
    const TOO_LARGE: &str = "The completed output exceeds the workflow result limit.";
    if text.len() > max_bytes {
        return Err(TOO_LARGE);
    }
    if text.trim().is_empty() {
        return Err("The settled turn has no required answer text.");
    }
    let result = json!({ "text": text, "chat_id": chat_id });
    if !script_fits_encoded(&result, max_bytes) {
        return Err(TOO_LARGE);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_budget_includes_utf8_escaping_and_record_overhead() {
        let text = "\u{e9}\n";
        let max_bytes = "{\"chat_id\":\"c\",\"text\":\"\u{e9}\\n\"}".len();
        assert_eq!(
            bounded_agent_result(text, "c", max_bytes),
            Ok(json!({ "text": text,"chat_id":"c" }))
        );
        assert_eq!(
            bounded_agent_result(text, "c", max_bytes - 1),
            Err("The completed output exceeds the workflow result limit.")
        );
    }
}
