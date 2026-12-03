use std::{cell::RefCell, collections::VecDeque, rc::Rc, task::Poll};

use async_trait::async_trait;
use garcon_agents_common::execution::runtime_events::AgentRuntimeOperation;
use garcon_contract::file_mention_context::FILE_CONTEXT_SEPARATOR;
use garcon_interface::native_message_source::get_native_message_revision_source;
use garcon_js::ManualClock;
use indexmap::IndexMap;
use tokio::sync::oneshot;

use super::{
    super::{
        event_converter::convert_open_code_event_to_chat_messages, sdk_client::OpenCodeEnvelopes,
        sdk_result::OpenCodeSdkResult, sse_events::SseEvent,
        turn_events::create_open_code_turn_context,
    },
    *,
};

mod long;

struct Silent;

impl AgentLogger for Silent {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

struct Responses {
    requests: RefCell<Vec<(OpenCodeRequest, Map<String, Value>)>>,
    results: RefCell<VecDeque<ExecutorResult<OpenCodeSdkResult>>>,
    pending: RefCell<Option<oneshot::Receiver<ExecutorResult<OpenCodeSdkResult>>>>,
}

impl Responses {
    fn new(results: impl IntoIterator<Item = OpenCodeSdkResult>) -> Self {
        Self::with_outcomes(results.into_iter().map(Ok))
    }

    fn with_outcomes(results: impl IntoIterator<Item = ExecutorResult<OpenCodeSdkResult>>) -> Self {
        Self {
            requests: RefCell::default(),
            results: RefCell::new(results.into_iter().collect()),
            pending: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl OpenCodeClient for Responses {
    async fn request(
        &self,
        request: OpenCodeRequest,
        params: Map<String, Value>,
        _: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        self.requests.borrow_mut().push((request, params));
        let pending = self.pending.take();
        if let Some(pending) = pending {
            return pending.await.expect("fixture settles the pending request");
        }
        self.results
            .borrow_mut()
            .pop_front()
            .expect("fixture response")
    }

    async fn global_events(&self, _: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        unreachable!()
    }
    fn supports_config_providers(&self) -> bool {
        false
    }
    fn supports_move_session(&self) -> bool {
        false
    }
}

fn options(signal: &AbortSignal) -> HistoryLoadOptions<'_> {
    HistoryLoadOptions {
        directory: Some("/repo/a"),
        signal,
        throw_on_error: true,
        logger: &Silent,
        limit: None,
    }
}

#[tokio::test]
async fn validates_the_directory_before_reading_native_messages() {
    let signal = AbortSignal::new();
    let client = Responses::new([OpenCodeSdkResult::success(
        json!({"directory": "/repo/b"}),
        200,
    )]);
    let failure = load_required_open_code_chat_messages(
        Some("session"),
        &client,
        &options(&signal),
        ManualClock::new(0),
    )
    .await
    .unwrap_err();
    assert!(failure.is::<OpenCodeTranscriptNotFoundError>());
    assert_eq!(
        *client.requests.borrow(),
        [(
            OpenCodeRequest::SessionGet,
            Map::from_iter([
                ("sessionID".to_owned(), json!("session")),
                ("directory".to_owned(), json!("/repo/a"))
            ]),
        )]
    );
}

async fn import_rejects_invalid_parts_before_retry(legacy: bool) {
    let signal = AbortSignal::new();
    let session = OpenCodeSdkResult::success(json!({"directory": "/repo/a/."}), 200);
    let invalid = [
        ("user", json!({})),
        ("user", json!({"type": "text"})),
        ("user", json!({"type": "text", "text": 17})),
        ("assistant", json!({"type": "text"})),
        ("assistant", json!({"type": "text", "text": 17})),
        ("assistant", json!({"type": "reasoning"})),
        (
            "assistant",
            json!({"type": "reasoning", "reasoning": false}),
        ),
        ("assistant", json!({"type": "reasoning", "text": 17})),
        (
            "assistant",
            json!({"type": "reasoning", "reasoning": false, "text": 17}),
        ),
    ];
    let entries = invalid
        .iter()
        .map(|(role, part)| json!([stored("invalid", role, 0, json!([part]))]))
        .chain([
            json!([
                stored(
                    "empty-user",
                    "user",
                    0,
                    json!([{"type": "text", "text": ""}])
                ),
                stored(
                    "empty-assistant",
                    "assistant",
                    1,
                    json!([
                        {"type": "text", "text": ""},
                        {"type": "reasoning", "reasoning": ""},
                        {"type": "reasoning", "text": ""},
                        {"type": "reasoning", "reasoning": false, "text": ""},
                        {"type": "reasoning", "reasoning": "", "text": 17},
                        {"type": "step-start"},
                    ])
                ),
            ]),
            json!([]),
            json!([stored(
                "repaired",
                "user",
                0,
                json!([{"type": "text", "text": "prompt"}])
            )]),
        ]);
    let client = Responses::new(
        entries.flat_map(|messages| [session.clone(), OpenCodeSdkResult::success(messages, 200)]),
    );
    let reload = || async {
        let options = options(&signal);
        let clock = ManualClock::new(0);
        if legacy {
            load_legacy_open_code_chat_messages(Some("session"), &client, &options, clock).await
        } else {
            load_required_open_code_chat_messages(Some("session"), &client, &options, clock).await
        }
    };
    for (role, part) in &invalid {
        assert_eq!(
            reload().await.unwrap_err().to_string(),
            "OpenCode stored transcript part is invalid",
            "{role} {part}"
        );
    }
    assert!(reload().await.unwrap().is_empty());
    assert!(reload().await.unwrap().is_empty());
    assert!(
        matches!(reload().await.unwrap().as_slice(), [row] if matches!(&row.value, ChatMessage::User(user) if user.content == "prompt"))
    );
    let requests = client.requests.borrow();
    assert_eq!(requests.len(), (invalid.len() + 3) * 2);
    for pair in requests.as_chunks::<2>().0 {
        assert_eq!(pair[0].0, OpenCodeRequest::SessionGet);
        assert_eq!(pair[1].0, OpenCodeRequest::SessionMessages);
        assert!(
            pair.iter().all(
                |(_, params)| params.get("directory").and_then(Value::as_str) == Some("/repo/a")
            )
        );
    }
}

#[tokio::test]
async fn rejects_invalid_stored_parts_and_recognized_content_payloads_before_retry() {
    import_rejects_invalid_parts_before_retry(true).await;
}

#[tokio::test]
async fn rejects_invalid_selected_parts_and_recognized_content_payloads_before_retry() {
    import_rejects_invalid_parts_before_retry(false).await;
}

async fn scoped_get_cancellation(response: ExecutorResult<OpenCodeSdkResult>) {
    let signal = AbortSignal::new();
    let client = Responses::new([]);
    let (settle, pending) = oneshot::channel();
    client.pending.replace(Some(pending));
    let options = options(&signal);
    let clock = ManualClock::new(0);
    let mut load = std::pin::pin!(load_required_open_code_chat_messages(
        Some("session-1"),
        &client,
        &options,
        clock,
    ));
    assert!(matches!(futures::poll!(load.as_mut()), Poll::Pending));
    signal.abort(crate::errors::shared_error(
        "Error",
        "fork admission cancelled",
    ));
    settle.send(response).unwrap();
    assert_eq!(
        load.await.unwrap_err().to_string(),
        "fork admission cancelled"
    );
    assert_eq!(
        *client.requests.borrow(),
        [(OpenCodeRequest::SessionGet, scoped_parameters())]
    );
}

#[tokio::test]
async fn preserves_cancellation_when_the_scoped_session_request_rejects() {
    scoped_get_cancellation(Err(error("Error", "session transport failed"))).await;
}

#[tokio::test]
async fn preserves_cancellation_when_the_scoped_session_request_resolves_with_an_error() {
    scoped_get_cancellation(Ok(OpenCodeSdkResult::failure(
        json!({"message": "session unavailable"}),
        500,
    )))
    .await;
}

fn scoped_parameters() -> Map<String, Value> {
    Map::from_iter([
        ("sessionID".to_owned(), json!("session-1")),
        ("directory".to_owned(), json!("/repo/a")),
    ])
}

fn stored(id: &str, role: &str, created: u64, parts: Value) -> Value {
    json!({"info": {"id": id, "role": role, "time": {"created": created}}, "parts": parts})
}

async fn best_effort_load(
    client: &Responses,
    id: Option<&str>,
    directory: Option<&str>,
) -> Vec<NativeSourced<ChatMessage>> {
    let signal = AbortSignal::new();
    let raw = fetch_open_code_stored_messages(
        id,
        client,
        &HistoryLoadOptions {
            directory,
            throw_on_error: false,
            ..options(&signal)
        },
    )
    .await
    .unwrap();
    convert_open_code_stored_messages(
        &raw,
        &mut EventLoopSteps::new("opencode-history-conversion"),
        &ManualClock::new(0),
    )
    .await
}

async fn load_messages(messages: Value) -> Vec<NativeSourced<ChatMessage>> {
    best_effort_load(
        &Responses::new([OpenCodeSdkResult::success(messages, 200)]),
        Some("session-1"),
        None,
    )
    .await
}

#[tokio::test]
async fn carries_stable_part_and_message_identities_identically_for_stored_and_live_rows() {
    let tool = json!({"id": "prt_tool", "type": "tool", "tool": "bash", "callID": "tool-1",
        "state": {"status": "completed", "input": {"command": "pwd"}, "output": "ok"}});
    let rows = load_messages(json!([
        stored(
            "msg_user",
            "user",
            0,
            json!([{"id": "prt_u1", "type": "text", "text": "prompt"}])
        ),
        stored(
            "msg_a",
            "assistant",
            1,
            json!([
                {"id": "prt_think", "type": "reasoning", "reasoning": "why"},
                tool,
                {"id": "prt_text", "type": "text", "text": "done"},
            ])
        ),
    ]))
    .await;
    let revisions = |rows: &[NativeSourced<ChatMessage>]| {
        rows.iter()
            .map(|row| {
                let source = get_native_message_revision_source(row).unwrap();
                (
                    source.entry_id.unwrap(),
                    source.within_source_ordinal.unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let stored_revisions = revisions(&rows);
    assert_eq!(
        stored_revisions,
        [
            ("msg_user".into(), 0),
            ("prt_think".into(), 0),
            ("prt_tool".into(), 0),
            ("prt_tool".into(), 1),
            ("prt_text".into(), 0),
        ]
    );
    let turn = create_open_code_turn_context(
        AgentRuntimeOperation {
            run_id: "run".into(),
            publish: Rc::new(|_| {}),
        },
        false,
        &|| "prompt-part".into(),
    );
    let clock = ManualClock::new(0);
    let live = [
        json!({"id": "prt_think", "type": "reasoning", "text": "why"}),
        tool,
        json!({"id": "prt_text", "type": "text", "text": "done"}),
    ]
    .into_iter()
    .flat_map(|mut part| {
        part["messageID"] = json!("msg_a");
        part["role"] = json!("assistant");
        convert_open_code_event_to_chat_messages(
            &SseEvent {
                id: None,
                kind: "message.part.updated".into(),
                properties: Some(Map::from_iter([("part".into(), part)])),
            },
            &turn,
            &Silent,
            &clock,
        )
        .unwrap()
    })
    .collect::<Vec<_>>();
    assert_eq!(revisions(&live), stored_revisions[1..]);
}

#[tokio::test]
async fn hides_synthetic_continuation_prompts_but_keeps_real_text_from_mixed_user_messages() {
    let rows = load_messages(json!([
        stored(
            "synthetic",
            "user",
            0,
            json!([
                {"type": "text", "text": "internal continuation", "synthetic": true},
            ])
        ),
        stored(
            "mixed",
            "user",
            1,
            json!([
                {"type": "text", "text": "real prompt"},
                {"type": "text", "text": "internal context", "synthetic": true},
            ])
        ),
    ]))
    .await;
    assert!(matches!(rows.as_slice(), [row] if
        matches!(&row.value, ChatMessage::User(user) if user.content == "real prompt")));
}

#[tokio::test]
async fn omits_pending_and_running_tools_from_native_history() {
    let rows = load_messages(json!([stored("tools", "assistant", 0, json!([
        {"type": "tool", "tool": "bash", "callID": "pending-tool",
            "state": {"status": "pending", "input": {"command": "pending command"}}},
        {"type": "tool", "tool": "bash", "callID": "running-tool",
            "state": {"status": "running", "input": {"command": "running command"}}},
        {"type": "tool", "tool": "bash", "callID": "completed-tool",
            "state": {"status": "completed", "input": {"command": "completed command"}, "output": "completed output"}},
    ]))])).await;
    let actual = serde_json::to_value(rows).unwrap();
    assert_eq!(actual.as_array().unwrap().len(), 2);
    assert_eq!(actual[0]["type"], "bash-tool-use");
    assert_eq!(actual[0]["toolId"], "completed-tool");
    assert_eq!(actual[1]["type"], "tool-result");
    assert_eq!(actual[1]["toolId"], "completed-tool");
}

#[tokio::test]
async fn reloads_an_aborted_automatic_compaction_summary_as_nothing() {
    let rows = load_messages(json!([
        stored("before", "user", 0, json!([{"type": "text", "text": "before compaction"}])),
        stored("control", "user", 1, json!([{"type": "compaction", "auto": true}])),
        {"info": {"id": "summary", "role": "assistant", "summary": true, "mode": "compaction",
            "error": {"name": "MessageAbortedError"}, "time": {"created": 2, "completed": 3}}, "parts": []},
        stored("after", "user", 4, json!([{"type": "text", "text": "after abort"}])),
    ])).await;
    let actual = serde_json::to_value(rows).unwrap();
    assert_eq!(actual.as_array().unwrap().len(), 2);
    assert_eq!(actual[0]["type"], "user-message");
    assert_eq!(actual[0]["content"], "before compaction");
    assert_eq!(actual[1]["type"], "user-message");
    assert_eq!(actual[1]["content"], "after abort");
}

#[tokio::test]
async fn reloads_a_finish_error_summary_without_an_error_object_as_a_provider_failure() {
    let rows = load_messages(json!([
        stored("control", "user", 0, json!([{"type": "compaction", "auto": false}])),
        {"info": {"id": "msg_summary", "role": "assistant", "summary": true, "mode": "compaction",
            "finish": "error", "time": {"created": 1, "completed": 2}}, "parts": []},
    ]))
    .await;
    assert!(matches!(rows.as_slice(), [row] if
        matches!(&row.value, ChatMessage::Error(error) if error.content == "OpenCode session failed")));
}

#[tokio::test]
async fn reloads_an_incomplete_summary_as_no_boundary() {
    let rows = load_messages(json!([
        stored("control", "user", 0, json!([{"type": "compaction", "auto": false}])),
        {"info": {"id": "msg_summary", "role": "assistant", "summary": true, "mode": "compaction",
            "time": {"created": 1}}, "parts": []},
    ]))
    .await;
    assert!(rows.is_empty());
}

#[tokio::test]
async fn returns_an_empty_transcript_when_the_session_id_is_missing() {
    let client = Responses::new([]);
    assert!(best_effort_load(&client, Some(""), None).await.is_empty());
    assert!(client.requests.borrow().is_empty());
}

#[tokio::test]
async fn returns_an_empty_transcript_on_sdk_failures() {
    let client = Responses::with_outcomes([Err(error("Error", "SDK failed"))]);
    assert!(
        best_effort_load(&client, Some("session-1"), None)
            .await
            .is_empty()
    );
    assert_eq!(
        client.requests.borrow()[0].0,
        OpenCodeRequest::SessionMessages
    );
}

#[tokio::test]
async fn fails_legacy_import_for_a_recorded_session_the_provider_cannot_return() {
    let client = Responses::new([
        OpenCodeSdkResult::failure(json!({"name": "NotFoundError"}), 404),
        OpenCodeSdkResult::success(json!({"directory": "/repo/a/elsewhere"}), 200),
    ]);
    let signal = AbortSignal::new();
    let options = options(&signal);
    let load = |id| load_legacy_open_code_chat_messages(id, &client, &options, ManualClock::new(0));
    for _ in 0..2 {
        assert!(
            load(Some("session-1"))
                .await
                .unwrap_err()
                .is::<OpenCodeTranscriptNotFoundError>()
        );
    }
    assert!(load(None).await.unwrap().is_empty());
    assert!(load(Some("")).await.unwrap().is_empty());
    assert_eq!(
        *client.requests.borrow(),
        [
            (OpenCodeRequest::SessionGet, scoped_parameters()),
            (OpenCodeRequest::SessionGet, scoped_parameters()),
        ]
    );
}

#[tokio::test]
async fn passes_directory_when_loading_transcript_messages() {
    let client = Responses::new([OpenCodeSdkResult::success(json!([]), 200)]);
    assert!(
        best_effort_load(&client, Some("session-1"), Some("/repo/a"))
            .await
            .is_empty()
    );
    assert_eq!(
        *client.requests.borrow(),
        [(OpenCodeRequest::SessionMessages, scoped_parameters())]
    );
}

fn types_and_contents(rows: &[NativeSourced<ChatMessage>]) -> Vec<(Value, Value)> {
    rows.iter()
        .map(|row| {
            let value = serde_json::to_value(&row.value).unwrap();
            (value["type"].clone(), value["content"].clone())
        })
        .collect()
}

fn text_message(id: &str, role: &str, time: u64, text: &str) -> Value {
    stored(id, role, time, json!([{"type": "text", "text": text}]))
}

#[tokio::test]
async fn loads_user_assistant_thinking_tool_use_and_tool_result_messages() {
    let private = format!("hello{FILE_CONTEXT_SEPARATOR}secret file context");
    let rows = load_messages(json!([
        text_message("user", "user", 0, &private),
        stored(
            "assistant",
            "assistant",
            1,
            json!([
                {"type": "reasoning", "reasoning": "thinking"},
                {"type": "text", "text": "world"},
                {"type": "tool", "tool": "bash", "callID": "tool-1",
                    "state": {"status": "completed", "input": {"command": "pwd"}, "output": "ok"}},
                {"type": "tool", "tool": "bash", "callID": "tool-2",
                    "state": {"status": "error", "input": {"command": "false"}, "error": "failed"}},
            ])
        ),
    ]))
    .await;
    assert_eq!(rows.len(), 7);
    assert_eq!(
        types_and_contents(&rows[..3]),
        [
            (json!("user-message"), json!("hello")),
            (json!("thinking"), json!("thinking")),
            (json!("assistant-message"), json!("world")),
        ]
    );
    let rows = serde_json::to_value(&rows[3..]).unwrap();
    for (index, id, failed) in [(0, "tool-1", false), (2, "tool-2", true)] {
        assert_eq!(rows[index]["type"], "bash-tool-use");
        assert_eq!(rows[index]["toolId"], id);
        assert_eq!(rows[index + 1]["type"], "tool-result");
        assert_eq!(rows[index + 1]["toolId"], id);
        assert_eq!(rows[index + 1]["isError"], failed);
    }
}

fn overflow_control(created: u64) -> Value {
    stored(
        "control",
        "user",
        created,
        json!([{"type": "compaction", "auto": true, "overflow": true}]),
    )
}

fn incomplete_summary(created: u64) -> Value {
    json!({"info": {"id": "summary", "role": "assistant", "summary": true, "mode": "compaction",
        "time": {"created": created}}, "parts": [{"type": "text", "text": "internal summary"}]})
}

#[tokio::test]
async fn hides_provider_owned_compaction_messages_and_an_overflow_replay() {
    let rows = load_messages(json!([
        text_message("prompt", "user", 0, "original prompt"),
        stored("assistant", "assistant", 1, json!([])),
        overflow_control(2),
        incomplete_summary(3),
        text_message("replay", "user", 4, "original prompt"),
        text_message("answer", "assistant", 5, "recovered reply"),
        text_message("repeated", "user", 6, "original prompt"),
    ]))
    .await;
    assert_eq!(
        types_and_contents(&rows),
        [
            (json!("user-message"), json!("original prompt")),
            (json!("assistant-message"), json!("recovered reply")),
            (json!("user-message"), json!("original prompt")),
        ]
    );
}

#[tokio::test]
async fn keeps_a_different_prompt_when_overflow_compaction_finishes_without_replaying_the_original()
{
    let rows = load_messages(json!([
        text_message("prompt", "user", 0, "original prompt"),
        overflow_control(1),
        incomplete_summary(2),
        text_message("follow-up", "user", 3, "different follow-up"),
    ]))
    .await;
    assert_eq!(
        types_and_contents(&rows),
        [
            (json!("user-message"), json!("original prompt")),
            (json!("user-message"), json!("different follow-up")),
        ]
    );
}

#[tokio::test]
async fn restores_terminal_tools_from_aborted_assistants_without_turning_an_abort_into_an_error_row()
 {
    let rows = load_messages(json!([
        {"info": {"role": "assistant", "error": {"name": "ProviderAuthError", "data": {"message": "invalid key"}},
            "time": {"created": 0}}, "parts": [{"type": "text", "text": "partial reply"}]},
        {"info": {"role": "assistant", "error": {"name": "MessageAbortedError", "data": {"message": "aborted"}},
            "time": {"created": 1}}, "parts": [{"type": "tool", "tool": "bash", "callID": "interrupted-tool",
                "state": {"status": "completed", "input": {"command": "sleep 30"},
                    "output": "(no output)\n\n<shell_metadata>\nUser aborted the command\n</shell_metadata>"}}]},
    ])).await;
    assert_eq!(rows.len(), 4);
    assert_eq!(
        types_and_contents(&rows[..2]),
        [
            (json!("assistant-message"), json!("partial reply")),
            (json!("error"), json!("invalid key")),
        ]
    );
    let tools = serde_json::to_value(&rows[2..]).unwrap();
    assert_eq!(tools[0]["type"], "bash-tool-use");
    assert_eq!(tools[0]["command"], "sleep 30");
    assert_eq!(tools[1]["type"], "tool-result");
    assert_eq!(tools[1]["toolId"], "interrupted-tool");
    assert!(
        tools[1]["content"]
            .to_string()
            .contains("User aborted the command")
    );
}

#[tokio::test]
async fn restores_a_failed_compaction_error_without_exposing_its_internal_summary() {
    let mut summary = incomplete_summary(1);
    summary["info"]["error"] =
        json!({"name": "ContextOverflowError", "data": {"message": "cannot compact"}});
    let rows = load_messages(json!([
        overflow_control(0),
        summary,
        text_message("prompt", "user", 2, "next real prompt"),
    ]))
    .await;
    assert_eq!(
        types_and_contents(&rows),
        [
            (json!("error"), json!("cannot compact")),
            (json!("user-message"), json!("next real prompt")),
        ]
    );
}

async fn reload_manual_compaction(summary: Value, after: &str) -> Vec<NativeSourced<ChatMessage>> {
    load_messages(json!([
        text_message("before", "user", 0, "before compaction"),
        stored(
            "control",
            "user",
            1,
            json!([{"type": "compaction", "auto": false}])
        ),
        summary,
        text_message("after", "user", 4, after),
    ]))
    .await
}

#[tokio::test]
async fn restores_a_manual_compaction_boundary_anchored_to_the_successful_summary() {
    let mut summary = incomplete_summary(2);
    summary["info"]["time"]["completed"] = json!(3);
    summary["info"]["finish"] = json!("stop");
    let rows = reload_manual_compaction(summary, "after compaction").await;
    assert!(matches!(
        rows.as_slice(),
        [before, middle, after]
        if matches!(before.value, ChatMessage::User(_))
            && matches!(&middle.value, ChatMessage::Compaction(message)
                if message.trigger == CompactionTrigger::Manual && message.summary.is_empty())
            && matches!(after.value, ChatMessage::User(_))
    ));
    assert_eq!(
        get_native_message_revision_source(&rows[1])
            .unwrap()
            .entry_id
            .as_deref(),
        Some("summary")
    );
}

#[tokio::test]
async fn reloads_an_aborted_manual_compaction_as_no_boundary_at_all() {
    let mut summary = incomplete_summary(2);
    summary["info"]["time"]["completed"] = json!(3);
    summary["info"]["error"] = json!({"name": "MessageAbortedError"});
    let rows = reload_manual_compaction(summary, "after abort").await;
    assert_eq!(
        types_and_contents(&rows),
        [
            (json!("user-message"), json!("before compaction")),
            (json!("user-message"), json!("after abort")),
        ]
    );
}

#[tokio::test]
async fn restores_submitted_images_from_stored_user_file_parts() {
    let rows = load_messages(json!([
        stored("img", "user", 0, json!([
            {"type": "text", "text": "describe this"},
            {"type": "file", "mime": "image/png", "filename": "screenshot.png", "url": "data:image/png;base64,aGVsbG8="},
            {"type": "file", "mime": "application/pdf", "url": "data:application/pdf;base64,ZG9j"},
        ])),
        stored("img-only", "user", 1, json!([
            {"type": "file", "mime": "image/jpeg", "url": "data:image/jpeg;base64,d29ybGQ="},
        ])),
    ])).await;
    let rows = serde_json::to_value(rows).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["type"], "user-message");
    assert_eq!(rows[0]["content"], "describe this");
    assert_eq!(
        rows[0]["images"],
        json!([{
            "data": "data:image/png;base64,aGVsbG8=", "name": "screenshot.png", "mimeType": "image/png",
        }])
    );
    assert_eq!(rows[1]["type"], "user-message");
    assert_eq!(rows[1]["content"], "");
    assert_eq!(
        rows[1]["images"],
        json!([{
            "data": "data:image/jpeg;base64,d29ybGQ=", "name": "image", "mimeType": "image/jpeg",
        }])
    );
}

#[tokio::test]
async fn normalizes_stored_glob_and_grep_results_to_structured_counts() {
    let rows = load_messages(json!([stored("assistant", "assistant", 0, json!([
        {"type": "tool", "tool": "glob", "callID": "tool-glob", "state": {
            "status": "completed", "input": {"pattern": "**/*.ts"}, "output": "/repo/src/a.ts\n/repo/src/b.ts",
            "metadata": {"count": 2, "truncated": false},
        }},
        {"type": "tool", "tool": "grep", "callID": "tool-grep", "state": {
            "status": "completed", "input": {"pattern": "updated"},
            "output": "Found 2 matches\n/repo/src/a.ts:\n  Line 1: updated\n/repo/src/b.ts:\n  Line 4: updated",
            "metadata": {"matches": 2, "truncated": false},
        }},
    ]))])).await;
    let result = |id| {
        rows.iter()
            .find_map(|row| match &row.value {
                ChatMessage::ToolResult(result) if result.tool_id == id => {
                    Some(serde_json::to_string(&result.content).unwrap())
                }
                _ => None,
            })
            .unwrap()
    };
    let filenames = ["/repo/src/a.ts", "/repo/src/b.ts"];
    assert_eq!(
        result("tool-glob"),
        json!({"filenames": filenames, "numFiles": 2}).to_string()
    );
    assert_eq!(
        result("tool-grep"),
        json!({"filenames": filenames, "numFiles": 2, "totalMatches": 2}).to_string()
    );
}
