use super::*;
use super::{http_queue::start_held_run, http_runs::request};
use crate::test_support::with_watchdog;

#[tokio::test]
async fn tlv5_a08_redelivers_an_unanswered_input_after_dispatch_failure_and_restart() {
    LocalSet::new()
        .run_until(with_watchdog(
            "resend after restart",
            WAIT,
            "start fixture controller",
            redelivers_after_restart,
        ))
        .await;
}

async fn redelivers_after_restart(phases: &mut WatchdogPhases) {
    let fixture = Fixture::open_in(
        tempfile::tempdir().unwrap(),
        true,
        Rc::new(Provider::default()),
        None,
        Some(phases),
    )
    .await;
    phases.enter("start setup run and wait for provider entry");
    let (_, release) = start_held_run(&fixture).await;
    assert_eq!(
        *fixture.provider.resumed.borrow(),
        ["Synthetic setup prompt"]
    );
    phases.enter("stop setup run and drain ledger notifications");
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

    phases.enter("submit failing input and drain dispatches");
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
    phases.enter("read durable submission and resend candidates");
    let prior_view = fixture.view.clone();
    let durable = fixture
        .submission(&prior_view, "setup-message")
        .unwrap()
        .unwrap();
    let ordinals: Vec<_> = fixture
        .with_writer(CHAT, || {
            fixture.store.resend_candidates(CHAT).map_err(Into::into)
        })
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
    phases.enter("shut down first controller");
    controller.shutdown().await.unwrap();
    phases.enter("restart controller");
    let mut config = config(root.path());
    config.auth_disabled = true;
    config.project_base_path = root.path().to_string_lossy().into_owned();
    let provider = Rc::new(Provider::default());
    let controller = Controller::start_with_test_local(
        config,
        Rc::new(Local::new(
            root.path().to_string_lossy().into_owned(),
            &provider,
        )),
    )
    .await
    .unwrap();
    phases.enter("read original submission from reopened ledger");
    let store = &controller.chats().execution.start_commands.transcript_store;
    {
        let _pin = probe_fixture_writer(store, CHAT).await;
        assert_eq!(
            store
                .find_submission_row(CHAT, &prior_view, "setup-message")
                .unwrap(),
            Some(durable)
        );
    }
    phases.enter("submit following input after restart");
    let (entered, wait) = oneshot::channel();
    let (release, held) = oneshot::channel();
    provider.resume_barrier.set(Some((entered, held)));
    let (status, _, reply) = request(&controller, "POST", "run", json!({
        "chatId": CHAT, "transcriptViewId": prior_view.as_str(), "clientRequestId": "after-restart",
        "clientMessageId": "after-restart-message", "command": "Synthetic following input",
    })).await;
    assert_eq!(status, 202, "{reply}");
    phases.enter("wait for provider to receive redelivered input");
    wait.await.unwrap();
    assert_eq!(
        *provider.resumed.borrow(),
        ["Synthetic setup prompt\n\nSynthetic failed input\n\nSynthetic following input"]
    );
    phases.enter("read redelivered input rows");
    let inputs: Vec<_> = fixture_rows(store, CHAT)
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
    phases.enter("release provider and shut down restarted controller");
    release.send(()).unwrap();
    controller.shutdown().await.unwrap();
}
