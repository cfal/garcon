use garcon_contract::script::script_fits_encoded;
use garcon_contract::workflows::{WorkflowDelivery, WorkflowTurnResult, WorkflowTurnStatus};
use serde_json::{Value, json};

pub fn completed_chat_result(
    chat_id: String,
    turn_id: String,
    text: String,
    checkpoint: Option<String>,
) -> WorkflowTurnResult {
    WorkflowTurnResult::Chat {
        chat_id,
        turn_id,
        delivery: WorkflowDelivery::Started,
        status: WorkflowTurnStatus::Completed,
        error: None,
        text: Some(text),
        checkpoint,
    }
}

pub fn bounded_agent_result(
    text: &str,
    chat_id: &str,
    turn_id: Option<&str>,
    max_bytes: usize,
) -> Result<Value, &'static str> {
    const TOO_LARGE: &str = "The completed output exceeds the workflow result limit.";
    if text.len() > max_bytes {
        return Err(TOO_LARGE);
    }
    let mut result = json!({ "text": text, "chat_id": chat_id });
    if let Some(turn_id) = turn_id {
        result["turn_id"] = turn_id.into();
    }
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
            bounded_agent_result(text, "c", None, max_bytes),
            Ok(json!({ "text": text,"chat_id":"c" }))
        );
        assert_eq!(
            bounded_agent_result(text, "c", None, max_bytes - 1),
            Err("The completed output exceeds the workflow result limit.")
        );
    }
}
