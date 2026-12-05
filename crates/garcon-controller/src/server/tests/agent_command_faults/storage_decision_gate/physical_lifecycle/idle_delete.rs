use garcon_execution::command_ledger::command_ledger_key;
use garcon_interface::{
    native_history::{
        AgentHistoryImportRequest, AgentNativeSessionAccess, AgentNativeSessionReleaseReason,
        AgentNativeSessionReleaseRequest,
    },
    resources::ExecutorResult,
    transcript::{AgentNativeSessionRef, AgentTranscriptSourceLocation},
};

use super::*;

const PRESSURE: &str = "1111111111111120";

#[derive(Default)]
struct Releases(std::cell::RefCell<Vec<AgentNativeSessionReleaseRequest>>);

#[async_trait::async_trait(?Send)]
impl AgentNativeSessionAccess for Releases {
    async fn resolve_native_session(
        &self,
        _: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        Ok(None)
    }

    async fn describe_source(
        &self,
        _: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        Ok(None)
    }

    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        self.0.borrow_mut().push(request);
        Ok(())
    }
}

#[tokio::test]
#[ignore = "shares the physical storage recorder with the lifecycle gate"]
async fn idle_evict_then_http_delete_joins_close_and_renames_once() {
    LocalSet::new().run_until(exercise(false)).await;
}

#[tokio::test]
#[ignore = "shares the physical storage recorder with the lifecycle gate"]
async fn idle_evict_then_http_delete_preserves_the_refused_close_and_provider_reference() {
    LocalSet::new().run_until(exercise(true)).await;
}

async fn exercise(refuse_close: bool) {
    let root = tempfile::tempdir().unwrap();
    let recorder = Recorder::shared();
    let _loop_marker = recorder.mark_controller_loop();
    let releases = Rc::new(Releases::default());
    let controller = start_managed(root.path(), 1, Logs::default(), |local| {
        local.with_native_sessions(releases.clone())
    })
    .await;
    let gate = serving_gate(&controller, root.path()).await;
    assert!(
        recorder.take_io().is_empty(),
        "a previous lifecycle fixture left a receipt"
    );
    let (healthy_key, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
    let healthy_pin = gate.store.pin_installed(&healthy_key).unwrap();
    let (key, view) = seed_writer(&gate, CHAT).await;
    let install = gate.store.pin_installed(&key).unwrap();
    let statement = refuse_close.then(|| gate.store.hold_writer_statement_for_test(CHAT).unwrap());
    drop(install);
    let database = gate.database(CHAT);
    let source = database.parent().unwrap().to_owned();
    let before = recorder.loop_io();
    let closes = off_loop_close_count(recorder);
    let close = gate.store.hold_next_physical_close_for_test(CHAT).unwrap();
    let (checked, check) = oneshot::channel();
    let (entered, driver) = witness_lifecycle_hold_with_followup(
        &gate,
        &healthy,
        format!("idle-delete-close-{refuse_close}"),
        close,
        async move {
            let _ = check.await;
        },
        move || garcon_ledger::storage_gate::hold_io_for_test(IoKind::TrashRename, source),
    )
    .await;

    // Unpinning this writer crosses the real idle limit and makes A the oldest idle writer.
    seed_writer(&gate, PRESSURE).await;
    let entered = timeout(WAIT, entered).await.unwrap().unwrap();
    let pressure = gate.store.capture_chat_key(PRESSURE).unwrap();
    let pressure_pin = gate.store.pin_installed(&pressure).unwrap();
    assert_eq!(gate.store.capture_chat_key(CHAT).unwrap(), key);
    assert!(matches!(gate.store.pin_installed(&key), Err(error)
        if error.downcast_ref() == Some(&LedgerAdmissionError::CheckoutBusy)));

    let client = gate.client.clone();
    let mut deleting = Box::pin(client.exchange("DELETE", "chats", json!({"chatId": CHAT})));
    let escaped = tokio::select! {
        biased;
        result = &mut deleting => Some(result),
        () = wait_for_retirement(&gate) => None,
    };
    let fenced_at_close = gate.store.capture_chat_key(CHAT);
    assert_registry_flushed(&gate).await;
    assert_prepared_reference(&gate).await;
    assert!(database.is_file());
    assert!(releases.0.borrow().is_empty());
    assert!(
        recorder.take_io().is_empty(),
        "physical close returned before its release"
    );

    checked.send(()).unwrap();
    let witness = driver.await.unwrap();
    assert_eq!(witness.entered, entered);
    assert!(
        witness.entered.elapsed()
            >= witness
                .auth
                .max(witness.pong)
                .max(witness.durable_row_and_fanout)
    );
    let mut rename = witness.followup;
    if let Some((status, body)) = escaped {
        assert_success(status, &body);
        observed_physical_close(recorder, !refuse_close).await;
        assert!(
            matches!(fenced_at_close, Err(ref error)
            if error.downcast_ref() == Some(&LedgerAdmissionError::Retired)),
            "IdleEvictThenHTTPDelete: HTTP 200 after registry flush left the old key live: {fenced_at_close:?}"
        );
        panic!("IdleEvictThenHTTPDelete: HTTP 200 arrived before the held idle close settled");
    }

    if refuse_close {
        let (status, body) = tokio::select! {
            result = &mut deleting => result,
            _ = wait_for_io_entry(&mut rename) => panic!("delete renamed after inheriting a refused close"),
        };
        assert_success(status, &body);
        let [close]: [_; 1] = recorder
            .take_io()
            .try_into()
            .ok()
            .expect("only the refused close may complete");
        assert_close(&close, false);
        assert_eq!(off_loop_close_count(recorder), closes + 1);
        assert_registry_flushed(&gate).await;
        assert_prepared_reference(&gate).await;
        gate.controller
            .chats()
            .ownership
            .wait_for_provider_cleanup()
            .await;
        assert!(releases.0.borrow().is_empty());
        assert_old_key_fenced(&gate, &key).await;
        assert_duplicate_delete_refused(&gate).await;
        assert_http_start_refused(&gate).await;
        assert!(database.is_file());
        drop(rename);
    } else {
        tokio::select! {
            result = &mut deleting => panic!("delete returned before rename settlement: {result:?}"),
            _ = wait_for_io_entry(&mut rename) => {}
        }
        let [close]: [_; 1] = recorder
            .take_io()
            .try_into()
            .ok()
            .expect("close must finish before rename entry");
        assert_close(&close, true);
        assert_eq!(off_loop_close_count(recorder), closes + 1);
        assert_registry_flushed(&gate).await;
        assert_prepared_reference(&gate).await;
        assert!(releases.0.borrow().is_empty());
        assert_old_key_fenced(&gate, &key).await;
        assert_duplicate_delete_refused(&gate).await;
        assert!(database.is_file());
        assert!(
            recorder.take_io().is_empty(),
            "a rename returned while the first rename was held"
        );
        #[cfg(windows)]
        assert_sqlite_handle_released(&database);
        rename.release();
        let (status, body) = timeout(WAIT, deleting).await.unwrap();
        assert_success(status, &body);
        let [renamed]: [_; 1] = recorder
            .take_io()
            .try_into()
            .ok()
            .expect("one rename after the joined close");
        assert_eq!(renamed.kind, IoKind::TrashRename);
        assert!(renamed.success && !renamed.entered_on_loop);
        assert!(close.completed_us <= renamed.entered_us);
        gate.controller
            .chats()
            .ownership
            .wait_for_provider_cleanup()
            .await;
        assert!(!gate.controller.chats().ownership.has_pending(CHAT));
        assert_eq!(off_loop_close_count(recorder), closes + 1);
        {
            let requests = releases.0.borrow();
            let [release] = requests.as_slice() else {
                panic!("expected one native-session release: {requests:?}")
            };
            assert_eq!(release.reason, AgentNativeSessionReleaseReason::Deleted);
            assert_eq!(release.request.chat.chat_id, CHAT);
            assert_eq!(
                release.request.chat.native_session,
                session().native_session
            );
        }
        assert!(!database.exists());
        let (successor, replacement) = seed_writer(&gate, CHAT).await;
        assert_ne!(successor, key);
        assert_ne!(replacement, view);
        assert!(
            matches!(gate.store.probe_existing_pinned(&key).await, Err(error)
            if error.downcast_ref() == Some(&LedgerAdmissionError::Retired))
        );
        let pin = gate
            .store
            .probe_existing_pinned(&successor)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(gate.store.high_watermark(CHAT).unwrap().ordinal, 1);
        drop(pin);
    }

    let after = recorder.loop_io();
    assert_eq!(
        after.lifecycle_sqlite_on_loop,
        before.lifecycle_sqlite_on_loop
    );
    assert_eq!(after.closes_on_loop, before.closes_on_loop);
    assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
    drop(statement);
    drop(pressure_pin);
    drop(healthy_pin);
    drop(gate);
    controller.shutdown().await.unwrap();
}

fn off_loop_close_count(recorder: &Recorder) -> u64 {
    serde_json::to_value(recorder.sqlite_threads()).unwrap()["closeHandle"]["offLoop"]
        .as_u64()
        .unwrap_or(0)
}

fn assert_close(receipt: &garcon_ledger::storage_gate::IoReceipt, success: bool) {
    assert_eq!(receipt.kind, IoKind::PhysicalClose);
    assert_eq!(receipt.success, success);
    assert!(!receipt.entered_on_loop);
}

fn assert_success(status: u16, body: &Value) {
    assert_eq!(status, 200, "{body}");
    assert_eq!(*body, json!({"success": true}));
}

async fn wait_for_retirement(gate: &Gate<'_>) {
    timeout(WAIT, async {
        while gate.store.capture_chat_key(CHAT).is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("DELETE neither fenced the key nor returned an HTTP result");
}

async fn assert_registry_flushed(gate: &Gate<'_>) {
    assert!(!gate.controller.chats().registry().has_chat(CHAT));
    let durable = ChatRegistry::open(&gate.root.join("workspace"))
        .await
        .unwrap();
    assert!(durable.loaded_from_disk());
    assert!(durable.has_chat(HEALTHY_CHAT));
    assert!(!durable.has_chat(CHAT));
}

async fn assert_prepared_reference(gate: &Gate<'_>) {
    let file = tokio::fs::read(gate.root.join("workspace/agent-ownership-journal.json"))
        .await
        .unwrap();
    let journal: Value = garcon_js::json::from_slice(&file).unwrap();
    let Some([intent]) = journal["ownershipIntents"].as_array().map(Vec::as_slice) else {
        panic!("expected exactly one prepared delete: {journal}")
    };
    assert_eq!(intent["chatId"], CHAT);
    assert_eq!(intent["phase"], "prepared");
    let Some([reference]) = intent["releaseReferences"].as_array().map(Vec::as_slice) else {
        panic!("lost the native-session reference: {intent}")
    };
    assert_eq!(reference["chatId"], CHAT);
    assert_eq!(reference["nativeSession"], json!(session().native_session));
    assert!(gate.controller.chats().ownership.has_pending(CHAT));
}

async fn assert_old_key_fenced(gate: &Gate<'_>, key: &LedgerKey) {
    assert!(
        matches!(gate.store.probe_existing_pinned(key).await, Err(error)
        if error.downcast_ref() == Some(&LedgerAdmissionError::Retired))
    );
    assert!(gate.store.reserve_prospective_chat(CHAT).await.is_err());
    assert!(gate.store.register_chat_key(CHAT).is_err());
}

async fn assert_http_start_refused(gate: &Gate<'_>) {
    let request = "idle-delete-same-id";
    let (status, body) = gate.client.exchange("POST", "chats/start", json!({
        "origin": "interactive", "clientRequestId": request, "clientMessageId": "idle-delete-message",
        "chatId": CHAT, "agentId": AGENT, "model": MODEL, "projectPath": gate.root,
        "agentSettings": settings(), "command": "Synthetic start during idle deletion",
    })).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
    assert!(
        gate.controller
            .chats()
            .execution
            .start_commands
            .ledger
            .get_record(&command_ledger_key("chat-start", CHAT, request))
            .await
            .is_none()
    );
}

async fn assert_duplicate_delete_refused(gate: &Gate<'_>) {
    let (status, body) = timeout(
        WAIT,
        gate.client
            .exchange("DELETE", "chats", json!({"chatId": CHAT})),
    )
    .await
    .expect("duplicate DELETE waited on the held rename after durable registry removal");
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
}
