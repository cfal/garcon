use garcon_agents_common::native_session::path_native_session::{
    PathNativeSessionCodec, PathNativeSessionValue,
};
use garcon_interface::transcript::AgentNativeSessionRef;
use serde_json::Value;

use std::path::Path;

use super::*;

const CALLBACK_ID: &str = "garcon-transcript-path";

fn control_responses(fake: &FakeClaude) -> Vec<Value> {
    fake.writes()
        .into_iter()
        .filter(|message| message["type"] == "control_response")
        .map(|message| message["response"].clone())
        .collect()
}

fn hook_callback(callback_id: &str, input: Value) -> Value {
    json!({
        "type": "control_request",
        "request_id": "hook",
        "request": {
            "subtype": "hook_callback",
            "callback_id": callback_id,
            "input": input,
        },
    })
}

fn hook_input(path: impl AsRef<Path>) -> Value {
    json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": SESSION,
        "transcript_path": path.as_ref().to_string_lossy(),
        "prompt": "hello",
    })
}

fn session_file(directory: impl AsRef<Path>) -> std::path::PathBuf {
    directory.as_ref().join(format!("{SESSION}.jsonl"))
}

fn native_session(path: impl AsRef<Path>) -> AgentNativeSessionRef {
    PathNativeSessionCodec::new("claude")
        .encode(PathNativeSessionValue {
            path: Some(path.as_ref().to_string_lossy().into_owned()),
            agent_session_id: Some(SESSION.into()),
            model_endpoint_id: Some("synthetic-endpoint".into()),
        })
        .unwrap()
}

fn success() -> Value {
    json!({"request_id": "hook", "subtype": "success", "response": {}})
}

async fn answer_one_hook(fake: &Rc<FakeClaude>, callback: Value) {
    until(|| fake.user_messages().len() == 1).await;
    fake.push(callback);
    until(|| control_responses(fake).len() == 1).await;
    assert_eq!(control_responses(fake), [success()]);
}

async fn stored_sessions(events: &Events) -> usize {
    for _ in 0..400 {
        if !events.sessions().is_empty() {
            break;
        }
        tokio::task::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_millis(5)))
            .await
            .unwrap();
    }
    events.sessions().len()
}

#[tokio::test(start_paused = true)]
async fn stores_a_reported_session_file_once_and_answers_every_callback() {
    let directory = tempfile::tempdir().unwrap();
    let derived = session_file(directory.path().join("derived"));
    let reported = session_file(directory.path());
    std::fs::write(&reported, "").unwrap();
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("first"));
        request.execution.native_session = Some(native_session(&derived));
        let turn = start(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        assert_eq!(
            fixture.fake.writes()[0]["request"],
            json!({
                "subtype": "initialize",
                "hooks": {"UserPromptSubmit": [{"hookCallbackIds": [CALLBACK_ID]}]},
            })
        );
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        until(|| control_responses(&fixture.fake).len() == 1).await;
        assert_eq!(control_responses(&fixture.fake), [success()]);
        assert_eq!(stored_sessions(&events).await, 1);
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        until(|| control_responses(&fixture.fake).len() == 2).await;
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();

        let mut request = resume_request(SESSION, events.operation("second"));
        request.execution.native_session = Some(native_session(&reported));
        let resumed = resume(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 2).await;
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        until(|| control_responses(&fixture.fake).len() == 3).await;
        enqueue_result(&fixture.fake).await;
        resumed.await.unwrap().unwrap();

        let sessions = events.sessions();
        let [session] = &sessions[..] else {
            panic!("expected one session publication, got {:?}", events.types());
        };
        assert_eq!(session.agent_session_id, SESSION);
        assert_eq!(session.native_seed_receipt, None);
        assert_eq!(session.native_session, Some(native_session(&reported)));
        assert_eq!(
            fixture.runtime.session(SESSION).unwrap().native_session(),
            Some(native_session(&reported))
        );
        assert_logged(
            &fixture.logger,
            "info",
            "Claude CLI reported its session file",
            json!({
                "chatId": CHAT_ID,
                "runId": "first",
                "sessionId": "expected",
                "nativePath": reported.to_string_lossy(),
            }),
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn answers_odd_hook_callbacks_without_storing_anything() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let matching = session_file(root);
    std::fs::write(&matching, "").unwrap();
    let odd = [
        (
            "another session",
            hook_callback(
                CALLBACK_ID,
                json!({"session_id": "another-session", "transcript_path": matching}),
            ),
        ),
        (
            "a missing session",
            hook_callback(CALLBACK_ID, json!({"transcript_path": matching})),
        ),
        (
            "a relative path",
            hook_callback(
                CALLBACK_ID,
                json!({"session_id": SESSION, "transcript_path": format!("{SESSION}.jsonl")}),
            ),
        ),
        (
            "another file name",
            hook_callback(
                CALLBACK_ID,
                json!({"session_id": SESSION, "transcript_path": root.join("another.jsonl")}),
            ),
        ),
        (
            "a missing path",
            hook_callback(CALLBACK_ID, json!({"session_id": SESSION})),
        ),
        (
            "a foreign callback",
            hook_callback("another-callback", hook_input(&matching)),
        ),
    ];
    for (label, callback) in odd {
        let fixture = fixture();
        let events = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = start(
                &fixture.runtime,
                start_request(SESSION, events.operation("run")),
            );
            answer_one_hook(&fixture.fake, callback).await;
            enqueue_result(&fixture.fake).await;
            turn.await.unwrap().unwrap();
            assert_eq!(
                events.types(),
                ["steerable", "rows", "run-ended"],
                "{label}"
            );
            assert!(
                fixture
                    .runtime
                    .session(SESSION)
                    .unwrap()
                    .native_session()
                    .is_none(),
                "{label}"
            );
            fixture.runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn stores_the_path_of_a_session_file_the_cli_has_not_written_yet() {
    let directory = tempfile::tempdir().unwrap();
    let derived = session_file(directory.path().join("derived"));
    let reported = session_file(directory.path());
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("run"));
        request.execution.native_session = Some(native_session(&derived));
        let turn = start(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        assert_eq!(stored_sessions(&events).await, 1);
        assert_eq!(
            events.sessions()[0].native_session,
            Some(native_session(&reported))
        );
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn accepts_a_link_to_a_regular_session_file_like_the_native_path_checks() {
    let directory = tempfile::tempdir().unwrap();
    let stored = session_file(directory.path().join("stored"));
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    std::fs::write(&stored, "").unwrap();
    let reported = session_file(directory.path().join("linked"));
    std::fs::create_dir_all(reported.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&stored, &reported).unwrap();
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("run"));
        request.execution.native_session = Some(native_session(&stored));
        let turn = start(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        assert_eq!(stored_sessions(&events).await, 1);
        assert_eq!(
            events.sessions()[0].native_session,
            Some(native_session(&reported))
        );
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}
