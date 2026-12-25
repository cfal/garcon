use garcon_agents_common::native_session::path_native_session::{
    PathNativeSessionCodec, PathNativeSessionValue,
};
use garcon_interface::transcript::AgentNativeSessionRef;
use serde_json::Value;

use std::{cell::Cell, path::Path};
use tokio_util::sync::CancellationToken;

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
async fn stores_a_reported_session_file_once_even_when_the_turn_ends_first() {
    let directory = tempfile::tempdir().unwrap();
    let derived = session_file(directory.path().join("derived"));
    let reported = session_file(directory.path());
    std::fs::write(&reported, "").unwrap();
    let fixture = fixture();
    let events = Events::default();
    let check_started = Rc::new(Cell::new(false));
    let release_check = CancellationToken::new();
    *fixture.runtime.transcript_location_check.borrow_mut() = {
        let check_started = check_started.clone();
        let release_check = release_check.clone();
        Rc::new(move |_| {
            let check_started = check_started.clone();
            let release_check = release_check.clone();
            Box::pin(async move {
                check_started.set(true);
                release_check.cancelled().await;
                true
            })
        })
    };
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("first"));
        request.execution.native_session = Some(native_session(&derived));
        let turn = start(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        assert_eq!(
            fixture.runtime.session(SESSION).unwrap().native_session(),
            Some(native_session(&derived))
        );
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
        until(|| check_started.get()).await;
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        assert!(events.sessions().is_empty());
        release_check.cancel();
        assert_eq!(stored_sessions(&events).await, 1);

        let mut request = resume_request(SESSION, events.operation("second"));
        request.execution.native_session = Some(native_session(&reported));
        let resumed = resume(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 2).await;
        for responses in 2..=3 {
            fixture
                .fake
                .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
            until(|| control_responses(&fixture.fake).len() == responses).await;
        }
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
async fn answers_odd_hook_callbacks_and_stores_only_a_later_valid_report() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let matching = session_file(root);
    std::fs::write(&matching, "").unwrap();
    let accepted = session_file(root.join("accepted"));
    std::fs::create_dir(accepted.parent().unwrap()).unwrap();
    std::fs::write(&accepted, "").unwrap();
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
    let fixture = fixture();
    let events = Events::default();
    let checks = Rc::new(Cell::new(0));
    *fixture.runtime.transcript_location_check.borrow_mut() = {
        let checks = checks.clone();
        Rc::new(move |_| {
            let checks = checks.clone();
            Box::pin(async move {
                checks.set(checks.get() + 1);
                true
            })
        })
    };
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("run"));
        request.execution.native_session = Some(native_session(session_file(root.join("derived"))));
        let turn = start(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        let callback_count = odd.len();
        for (index, (label, callback)) in odd.into_iter().enumerate() {
            fixture.fake.push(callback);
            until(|| control_responses(&fixture.fake).len() == index + 1).await;
            assert_eq!(
                control_responses(&fixture.fake)[index],
                success(),
                "{label}"
            );
        }
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&accepted)));
        until(|| control_responses(&fixture.fake).len() == callback_count + 1).await;
        assert_eq!(stored_sessions(&events).await, 1);
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        let sessions = events.sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session, Some(native_session(&accepted)));
        assert_eq!(checks.get(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn adopts_the_stored_session_file_on_a_cold_resume_without_republishing_it() {
    let directory = tempfile::tempdir().unwrap();
    let reported = session_file(directory.path());
    std::fs::write(&reported, "").unwrap();
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let mut request = resume_request(SESSION, events.operation("run"));
        request.execution.native_session = Some(native_session(&reported));
        let turn = resume(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        assert_eq!(
            fixture.runtime.session(SESSION).unwrap().native_session(),
            Some(native_session(&reported))
        );
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        until(|| control_responses(&fixture.fake).len() == 1).await;
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        assert!(events.sessions().is_empty());
        assert_eq!(
            fixture.runtime.session(SESSION).unwrap().native_session(),
            Some(native_session(&reported))
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn ignores_a_session_file_report_outside_a_turn() {
    let directory = tempfile::tempdir().unwrap();
    let derived = session_file(directory.path().join("derived"));
    let reported = session_file(directory.path());
    std::fs::write(&reported, "").unwrap();
    let fixture = fixture();
    let events = Events::default();
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("run"));
        request.execution.native_session = Some(native_session(&derived));
        let turn = start(&fixture.runtime, request);
        until(|| fixture.fake.user_messages().len() == 1).await;
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        fixture
            .fake
            .push(hook_callback(CALLBACK_ID, hook_input(&reported)));
        until(|| control_responses(&fixture.fake).len() == 1).await;
        assert!(events.sessions().is_empty());
        assert_eq!(
            fixture.runtime.session(SESSION).unwrap().native_session(),
            Some(native_session(&derived))
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn ignores_a_session_file_report_from_a_replaced_process() {
    let directory = tempfile::tempdir().unwrap();
    let derived = session_file(directory.path().join("derived"));
    let replaced = session_file(directory.path().join("replaced"));
    let accepted = session_file(directory.path().join("accepted"));
    std::fs::create_dir_all(replaced.parent().unwrap()).unwrap();
    std::fs::create_dir_all(accepted.parent().unwrap()).unwrap();
    std::fs::write(&replaced, "").unwrap();
    std::fs::write(&accepted, "").unwrap();
    let spawner = Spawner::shared();
    let first = FakeClaude::new();
    let second = FakeClaude::new();
    spawner.then(first.clone()).then(second.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    let events = Events::default();
    let checks = Rc::new(Cell::new(0));
    let finished_checks = Rc::new(Cell::new(0));
    let release_first = CancellationToken::new();
    *runtime.transcript_location_check.borrow_mut() = {
        let checks = checks.clone();
        let finished_checks = finished_checks.clone();
        let release_first = release_first.clone();
        Rc::new(move |_| {
            let checks = checks.clone();
            let finished_checks = finished_checks.clone();
            let release_first = release_first.clone();
            Box::pin(async move {
                let check = checks.get() + 1;
                checks.set(check);
                if check == 1 {
                    release_first.cancelled().await;
                }
                finished_checks.set(finished_checks.get() + 1);
                true
            })
        })
    };
    run(spawner.clone(), async {
        let mut request = start_request(SESSION, events.operation("first"));
        request.execution.native_session = Some(native_session(&derived));
        let first_turn = start(&runtime, request);
        until(|| first.user_messages().len() == 1).await;
        first.push(hook_callback(CALLBACK_ID, hook_input(&replaced)));
        until(|| control_responses(&first).len() == 1).await;
        until(|| checks.get() == 1).await;
        enqueue_result(&first).await;
        first_turn.await.unwrap().unwrap();
        let session = runtime.session(SESSION).unwrap();
        runtime.wait_for_session_retirement(&session).await.unwrap();

        let mut request = resume_request(SESSION, events.operation("second"));
        request.execution.native_session = Some(native_session(&derived));
        let second_turn = resume(&runtime, request);
        until(|| second.user_messages().len() == 1).await;
        second.push(hook_callback(CALLBACK_ID, hook_input(&accepted)));
        until(|| control_responses(&second).len() == 1).await;
        release_first.cancel();
        until(|| finished_checks.get() == 2).await;
        let sessions = events.sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].native_session, Some(native_session(&accepted)));
        assert_eq!(
            runtime.session(SESSION).unwrap().native_session(),
            Some(native_session(&accepted))
        );
        enqueue_result(&second).await;
        second_turn.await.unwrap().unwrap();
        runtime.shutdown().await.unwrap();
    })
    .await;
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
