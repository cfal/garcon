use garcon_agent_amp::history_loader::load_amp_chat_messages;
use garcon_interface::native_message_source::get_native_message_revision_source;
use garcon_js::ManualClock;
use serde_json::json;

#[tokio::test]
async fn normalizes_amp_export_messages_into_chat_messages() {
    let thread = json!({
        "id":"T-synthetic",
        "created":1773796295774_i64,
        "title":"Synthetic thread",
        "messages":[
            {"role":"user","messageId":0,"content":[{"type":"text","text":"first prompt"}],
                "meta":{"sentAt":1773796295804_i64}},
            {"role":"assistant","messageId":1,"content":[
                {"type":"thinking","thinking":"thinking text","provider":"anthropic"},
                {"type":"text","text":"assistant reply"},
                {"type":"tool_use","id":"tool-1","name":"Read","input":{"path":"/workspace/example.ts"},"complete":true}
            ],"usage":{"timestamp":"2026-03-18T01:11:57.391Z"},"state":{"type":"complete","stopReason":"tool_use"}},
            {"role":"user","messageId":2,"content":[{"type":"tool_result","toolUseID":"tool-1",
                "run":{"status":"done","result":{"absolutePath":"/workspace/example.ts","content":"const value = 1;"}}}]},
            {"role":"assistant","messageId":3,"content":[
                {"type":"tool_use","id":"status","name":"shell_command_status","input":{"pid":1234},"complete":true}]},
            {"role":"user","messageId":4,"content":[
                {"type":"tool_result","toolUseID":"status","run":{"status":"done","result":{"running":false}}}]},
            {"role":"assistant","messageId":5,"content":[{"type":"text","text":"final assistant message"}],
                "usage":{"timestamp":"2026-03-18T01:12:00.000Z"},"state":{"type":"complete","stopReason":"end_turn"}},
        ],
    });
    let rows = load_amp_chat_messages(&thread, &ManualClock::new(0))
        .await
        .unwrap();
    let messages: Vec<_> = rows
        .iter()
        .map(|row| serde_json::to_value(&row.value).unwrap())
        .collect();
    assert_eq!(
        messages
            .iter()
            .map(|message| message["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "user-message",
            "thinking",
            "assistant-message",
            "read-tool-use",
            "tool-result",
            "assistant-message"
        ]
    );
    assert_eq!(messages[0]["content"], "first prompt");
    assert_eq!(messages[1]["content"], "thinking text");
    assert_eq!(messages[2]["content"], "assistant reply");
    assert_eq!(messages[3]["filePath"], "/workspace/example.ts");
    assert_eq!(messages[4]["toolId"], "tool-1");
    assert_eq!(
        messages[4]["content"],
        json!({"absolutePath":"/workspace/example.ts","content":"const value = 1;"})
    );
    assert_eq!(messages[5]["content"], "final assistant message");
    let sources: Vec<_> = rows
        .iter()
        .map(|row| serde_json::to_value(get_native_message_revision_source(row)).unwrap())
        .collect();
    assert_eq!(sources, [(0,0), (1,0), (1,1), (1,2), (2,0), (5,0)].map(
        |(id, ordinal)| json!({"entryId":format!("amp-message:{id}"), "withinSourceOrdinal":ordinal})
    ));
}
