use std::sync::OnceLock;

use crate::history_loader::load_pi_chat_messages;

use super::*;

fn sdk_cases() -> &'static Value {
    static CASES: OnceLock<Value> = OnceLock::new();
    CASES.get_or_init(|| {
        garcon_js::json::from_str(include_str!("../../tests/cases/session-projection.json"))
            .unwrap()
    })
}

#[tokio::test]
async fn matches_the_pinned_sdk_projection() {
    let cases = sdk_cases()["samples"].as_array().unwrap();
    assert_eq!(cases.len(), 15);
    for case in cases {
        let entries = case["entries"].as_array().unwrap();
        let expected = case["projection"].as_array().unwrap();
        let actual = project_pi_history(entries, &mut EventLoopSteps::new("pi-projection-parity"))
            .await
            .unwrap();
        assert_eq!(actual.len(), expected.len(), "{}", case["name"]);
        for (actual, expected) in actual.iter().zip(expected) {
            let source = usize::try_from(expected["source"].as_u64().unwrap()).unwrap();
            assert!(
                std::ptr::eq(actual.source_entry, &entries[source]),
                "{}",
                case["name"]
            );
            assert_eq!(
                actual.messages,
                *expected["messages"].as_array().unwrap(),
                "{}",
                case["name"]
            );
        }
    }
}

#[tokio::test]
async fn imports_the_complete_edited_transcript_when_native_keys_are_not_strings() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.jsonl");
    let case = &sdk_cases()["history"];
    let lines = case["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| serde_json::to_string(row).unwrap())
        .collect::<Vec<_>>();
    tokio::fs::write(&path, lines.join("\n")).await.unwrap();
    let messages = load_pi_chat_messages(path.to_str().unwrap()).await.unwrap();
    let actual = messages
        .iter()
        .map(|message| {
            let value = serde_json::to_value(&message.value).unwrap();
            json!({ "type": value["type"], "content": value["content"] })
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            json!({"type":"user-message","content":"edited"}),
            json!({"type":"assistant-message","content":"reply"})
        ]
    );
    assert_eq!(actual, *case["messages"].as_array().unwrap());
}

#[tokio::test]
async fn rejects_a_message_container_before_compaction() {
    let cases = sdk_cases()["malformed"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        assert_eq!(case["rejected"], true, "{}", case["name"]);
        let entries = case["entries"].as_array().unwrap();
        let actual =
            project_pi_history(entries, &mut EventLoopSteps::new("pi-projection-malformed")).await;
        assert!(actual.is_err(), "{}", case["name"]);
    }
}
