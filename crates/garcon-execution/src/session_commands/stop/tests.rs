use super::*;

#[test]
fn stop_receipt_preserves_chat_id_text_and_omits_absent_agent() {
    let chat_id = ChatId::parse_str("1795810498301001").unwrap();
    for (agent_id, expected) in [
        (None, r#"{"chatId":"1795810498301001"}"#),
        (
            Some("fixture"),
            r#"{"chatId":"1795810498301001","agentId":"fixture"}"#,
        ),
    ] {
        let payload = StopCommandPayload {
            chat_id: &chat_id,
            agent_id,
        };
        assert_eq!(serde_json::to_string(&payload).unwrap(), expected);
    }
}
