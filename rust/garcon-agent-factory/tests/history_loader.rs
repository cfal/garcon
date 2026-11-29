use std::{cell::RefCell, path::Path};

use garcon_agent_factory::{
    factory_paths::{get_factory_session_discovery_index_path, get_factory_sessions_root},
    history_loader::{
        find_factory_session_file_by_session_id, find_factory_session_file_by_session_id_strict,
        load_factory_chat_messages,
    },
};
use garcon_interface::{
    host::AgentLogger,
    native_message_source::{get_native_message_revision_source, get_native_message_source},
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::json;
use tokio::fs;

#[tokio::test]
async fn normalizes_persisted_factory_session_messages_into_visible_canonical_messages() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("session.jsonl");
    let text = |text| json!({"type":"text","text":text});
    let message = |role, content, visibility| {
        json!({
            "type":"message","timestamp":"2026-03-29T01:00:00.000Z",
            "message":{"role":role,"content":content,"visibility":visibility},
        })
    };
    let mut input = [
        json!({"type":"session_start","id":"synthetic"}),
        message("user", json!([text("<system-reminder>internal</system-reminder>"), text("hidden")]), "llm_only"),
        message("assistant", json!([
            {"type":"thinking","thinking":"Inspecting state"},
            {"type":"tool_use","id":"tool-1","name":"LS","input":{"path":"/workspace"}},
            text("hidden reasoning</think>Found the project files."),
        ]), "visible"),
        message("user", json!([
            {"type":"tool_result","tool_use_id":"tool-1","content":{"files":["package.json"]}},
            text("<system-reminder>ignore</system-reminder>"), text("Continue with the review."),
        ]), "visible"),
        message("assistant", json!([text("hidden reasoning</think>Done.")]), "visible"),
        message("assistant", json!([text("hidden only</think>")]), "visible"),
    ].iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
    input.push_str("\nnot-json\n");
    fs::write(&file, input).await.unwrap();
    let rows = load_factory_chat_messages(file.to_str().unwrap(), None, false)
        .await
        .unwrap();
    let messages: Vec<_> = rows
        .iter()
        .map(|row| serde_json::to_value(&row.value).unwrap())
        .collect();
    assert_eq!(
        messages
            .iter()
            .map(|row| row["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "thinking",
            "list-tool-use",
            "assistant-message",
            "tool-result",
            "user-message",
            "assistant-message"
        ]
    );
    assert_eq!(messages[0]["content"], "Inspecting state");
    assert_eq!(messages[1]["path"], "/workspace");
    assert_eq!(messages[2]["content"], "Found the project files.");
    assert_eq!(messages[3]["content"], json!({"files":["package.json"]}));
    assert_eq!(messages[4]["content"], "Continue with the review.");
    assert_eq!(messages[5]["content"], "Done.");
    assert_eq!(
        get_native_message_source(&rows[2])
            .unwrap()
            .line_number
            .unwrap()
            .0,
        3.0
    );
    assert_eq!(
        get_native_message_source(&rows[4])
            .unwrap()
            .line_number
            .unwrap()
            .0,
        4.0
    );
    assert_eq!(
        rows.iter()
            .map(|row| get_native_message_revision_source(row)
                .unwrap()
                .within_source_ordinal
                .unwrap())
            .collect::<Vec<_>>(),
        [0, 1, 2, 0, 1, 0]
    );
}

#[derive(Default)]
struct Diagnostics(RefCell<Vec<String>>);

impl Diagnostics {
    fn record(&self, text: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0.borrow_mut().push(format!(
            "{text} {}",
            serde_json::to_string(&fields).unwrap()
        ));
    }
}

impl AgentLogger for Diagnostics {
    fn debug(&self, text: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(text, fields);
    }
    fn info(&self, text: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(text, fields);
    }
    fn warn(&self, text: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(text, fields);
    }
    fn error(&self, text: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(text, fields);
    }
}

#[tokio::test]
async fn keeps_malformed_native_transcript_content_out_of_diagnostics() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("malformed.jsonl");
    let valid = json!({
        "type":"message","timestamp":"2026-03-29T01:00:00.000Z",
        "message":{"role":"assistant","content":[{"type":"text","text":"visible response"}]},
    });
    fs::write(&file, format!("{{SYNTHETIC_SENTINEL\n{valid}\n"))
        .await
        .unwrap();
    let diagnostics = Diagnostics::default();
    let rows = load_factory_chat_messages(file.to_str().unwrap(), Some(&diagnostics), false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        diagnostics
            .0
            .borrow()
            .iter()
            .all(|line| !line.contains("SYNTHETIC_SENTINEL"))
    );
}

#[tokio::test]
async fn names_a_record_that_is_not_json_without_echoing_it_when_loading_strictly() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.jsonl");
    fs::write(
        &path,
        "{\"type\":\"session_start\",\"id\":\"synthetic\"}\n{\"type\": SYNTHETIC_SENTINEL}\n",
    )
    .await
    .unwrap();
    let error = load_factory_chat_messages(path.to_str().unwrap(), None, true)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Factory transcript record 2 is not valid JSON"
    );
}

#[tokio::test]
async fn names_a_discovery_index_that_is_not_json_without_echoing_it() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().to_str().unwrap();
    let index = get_factory_session_discovery_index_path(Some(home)).unwrap();
    fs::create_dir_all(Path::new(&index).parent().unwrap())
        .await
        .unwrap();
    fs::write(index, "{\"entries\": SYNTHETIC_SENTINEL")
        .await
        .unwrap();
    let error = find_factory_session_file_by_session_id_strict("synthetic", Some(home), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Factory session discovery index is not valid JSON"
    );
}

#[tokio::test]
async fn finds_factory_session_files_under_factory_home_override() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().to_str().unwrap();
    let sessions = get_factory_sessions_root(Some(home)).unwrap();
    let path = Path::new(&sessions).join("-garcon").join("synthetic.jsonl");
    fs::create_dir_all(path.parent().unwrap()).await.unwrap();
    fs::write(&path, "{\"type\":\"session_start\",\"id\":\"synthetic\"}\n")
        .await
        .unwrap();
    let index = get_factory_session_discovery_index_path(Some(home)).unwrap();
    fs::create_dir_all(Path::new(&index).parent().unwrap())
        .await
        .unwrap();
    fs::write(
        &index,
        json!({"entries":{"synthetic":{"id":"synthetic","sessionPath":path}}}).to_string(),
    )
    .await
    .unwrap();
    let expected = path.to_str();
    assert_eq!(
        find_factory_session_file_by_session_id("synthetic", Some(home), None)
            .await
            .unwrap()
            .as_deref(),
        expected
    );
    fs::remove_file(index).await.unwrap();
    assert_eq!(
        find_factory_session_file_by_session_id("synthetic", Some(home), None)
            .await
            .unwrap()
            .as_deref(),
        expected
    );
}
