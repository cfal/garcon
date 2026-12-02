use super::*;
use super::{http_queue::start_held_run, http_runs::request};

#[tokio::test]
async fn tlv5_a08_redelivers_an_unanswered_input_after_dispatch_failure_and_restart() {
    LocalSet::new()
        .run_until(timeout(WAIT, redelivers_after_restart()))
        .await
        .unwrap();
}

async fn redelivers_after_restart() {
    let fixture = Fixture::open(true).await;
    let (_, release) = start_held_run(&fixture).await;
    assert_eq!(
        *fixture.provider.resumed.borrow(),
        ["Synthetic setup prompt"]
    );
    let (status, _, stopped) = fixture
        .http(
            "POST",
            "stop",
            json!({
                "chatId": CHAT, "clientRequestId": "stop-setup",
            }),
        )
        .await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(stopped["outcome"], "interrupt-requested");
    release.send(()).unwrap();
    fixture.ledger.drain_commit_notifications().await;

    fixture
        .provider
        .file_mention_failure
        .set(Some("Synthetic file resolution failed"));
    let (status, _, reply) = fixture.http("POST", "run", json!({
        "chatId": CHAT, "transcriptViewId": fixture.view.as_str(), "clientRequestId": "failed-request",
        "clientMessageId": "direct-message", "command": "Synthetic failed input",
    })).await;
    assert_eq!(status, 202, "{reply}");
    fixture.execution().wait_for_dispatches().await.unwrap();
    assert_eq!(
        *fixture.provider.resumed.borrow(),
        ["Synthetic setup prompt"]
    );
    let prior_view = fixture.view.clone();
    let durable = fixture
        .store
        .find_submission_row(CHAT, &prior_view, "setup-message")
        .unwrap()
        .unwrap();
    let ordinals: Vec<_> = fixture
        .store
        .resend_candidates(CHAT)
        .unwrap()
        .into_iter()
        .map(|row| row.ordinal)
        .collect();
    assert_eq!(ordinals, [durable.ordinal, durable.ordinal + 2]);

    let Fixture {
        controller,
        _root: root,
        ..
    } = fixture;
    controller.shutdown().await.unwrap();
    let mut config = config(root.path());
    config.auth_disabled = true;
    config.project_base_path = root.path().to_string_lossy().into_owned();
    let provider = Rc::new(Provider::default());
    let controller = Controller::start(
        config,
        Rc::new(Local::new(
            root.path().to_string_lossy().into_owned(),
            &provider,
        )),
    )
    .await
    .unwrap();
    let store = &controller.chats().execution.start_commands.transcript_store;
    assert_eq!(
        store
            .find_submission_row(CHAT, &prior_view, "setup-message")
            .unwrap(),
        Some(durable)
    );
    let (entered, wait) = oneshot::channel();
    let (release, held) = oneshot::channel();
    provider.resume_barrier.set(Some((entered, held)));
    let (status, _, reply) = request(&controller, "POST", "run", json!({
        "chatId": CHAT, "transcriptViewId": prior_view.as_str(), "clientRequestId": "after-restart",
        "clientMessageId": "after-restart-message", "command": "Synthetic following input",
    })).await;
    assert_eq!(status, 202, "{reply}");
    wait.await.unwrap();
    assert_eq!(
        *provider.resumed.borrow(),
        ["Synthetic setup prompt\n\nSynthetic failed input\n\nSynthetic following input"]
    );
    let inputs: Vec<_> = store
        .current_rows(CHAT)
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.data {
            LedgerRowData::UserInput { detail } => detail.client_message_id,
            _ => None,
        })
        .collect();
    assert_eq!(
        inputs,
        ["setup-message", "direct-message", "after-restart-message"]
    );
    release.send(()).unwrap();
    controller.shutdown().await.unwrap();
}
