use super::*;
use crate::execution_coordinator::{Ports, fixture, identity, session_commands::commands};
use garcon_chats::store::ChatRemovalReason;
use garcon_contract::{
    chat_command_contracts::{AgentStopCommandRequest, QueueEntrySteerCommandRequest},
    chat_stop::ChatStopOutcome,
};
use garcon_execution::{
    command_ledger::command_ledger_key, session_commands::SessionCommands,
    types::DirectTurnReservation,
};

struct QueuedSteer {
    queue: Rc<ChatExecutionCoordinator>,
    ports: Rc<Ports>,
    session: Rc<SessionCommands>,
    steers: Rc<SteerCommands>,
    reservation: DirectTurnReservation,
    request: QueueEntrySteerCommandRequest,
    _root: tempfile::TempDir,
}

impl QueuedSteer {
    async fn new() -> Self {
        Self::with_scenario("held-queued-steer").await
    }

    async fn with_scenario(scenario: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (queue, ports) = fixture(scenario);
        let session = commands(root.path(), queue.clone()).await;
        let steers = SteerCommands::new(SteerCommandOptions {
            ownership_transfer_pending: session.ownership_transfer_pending.clone(),
            support: session.support.clone(),
            queue: queue.clone(),
            ledger: session.ledger.clone(),
            directory: session.directory.clone(),
            transcripts: session.transcripts.clone(),
            new_id: session.new_id.clone(),
            file_mentions: Rc::new(Mentions),
            logger: Rc::new(garcon_base::log::create_logger("test")),
        });
        let reservation = queue
            .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("active"))
            .unwrap();
        let added = queue
            .create_chat_queue_entry(CHAT, "queued head".into(), None)
            .await
            .unwrap();
        let request: QueueEntrySteerCommandRequest = serde_json::from_value(json!({
            "chatId": CHAT, "transcriptViewId": "view-1", "clientRequestId": "steer-head",
            "entryId": added.value.entry_id, "expectedRevision": added.control.entries[0].revision,
            "expectedReorderRevision": added.control.reorder_revision,
        }))
        .unwrap();
        Self {
            queue,
            ports,
            session,
            steers,
            reservation,
            request,
            _root: root,
        }
    }

    async fn hold_delivery(&self) -> tokio::task::JoinHandle<Value> {
        let steers = self.steers.clone();
        let request = self.request.clone();
        let mut task = tokio::task::spawn_local(async move {
            json!(steers.submit_queue_entry(request).await.unwrap())
        });
        tokio::select! {
            () = self.ports.steer_entered.notified() => task,
            result = &mut task => panic!("steer completed before provider acknowledgment: {result:?}"),
        }
    }

    fn provider_events(&self) -> Vec<Value> {
        self.ports
            .effects
            .borrow()
            .iter()
            .filter(|row| matches!(row[0].as_str(), Some("steer" | "acknowledged" | "abort")))
            .cloned()
            .collect()
    }
}

#[tokio::test]
async fn delivered_queue_entry_replays_after_chat_removal_without_delivering_again() {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(10), async {
            let mut f = QueuedSteer::new().await;
            let tail = f
                .queue
                .create_chat_queue_entry(CHAT, "next turn".into(), None)
                .await
                .unwrap();
            f.request.expected_reorder_revision = tail.control.reorder_revision;
            let mut stale = f.request.clone();
            stale.client_request_id = "stale-steer".into();
            stale.expected_revision += 1;
            let refused = f.steers.submit_queue_entry(stale).await.unwrap_err();
            assert_eq!(
                error_response(refused.as_ref())["error"]["code"],
                "QUEUE_ENTRY_REVISION_CONFLICT"
            );
            assert!(f.provider_events().is_empty());
            let unchanged = f.queue.read_chat_execution_control(CHAT).await.unwrap();
            assert_eq!(unchanged, tail.control);
            let first = f.hold_delivery().await;
            f.ports.steer_released.notify_one();
            let accepted = first.await.unwrap();
            assert_eq!(accepted["status"], "accepted");
            assert_eq!(accepted["steerAcknowledgement"], "confirmed");
            assert_eq!(accepted["chatId"], CHAT);
            assert_eq!(accepted["turnId"], "active");
            assert_eq!(accepted["serverInstanceId"], "server");
            let entries = accepted["control"]["queue"]["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0]["id"], tail.value.entry_id);
            assert_eq!(
                accepted["control"]["queue"]["recentlyDispatched"],
                json!([{
                    "entryId": f.request.entry_id, "revision": f.request.expected_revision,
                    "dispatchedAt": crate::execution_coordinator::TIME, "steerOutcome": "confirmed",
                }])
            );
            let replay = json!(
                f.steers
                    .submit_queue_entry(f.request.clone())
                    .await
                    .unwrap()
            );
            let mut expected = accepted.clone();
            expected["status"] = json!("duplicate");
            assert_eq!(replay, expected);

            let mut changed = f.request.clone();
            changed.expected_revision += 1;
            let error = f.steers.submit_queue_entry(changed).await.unwrap_err();
            let error = error_response(error.as_ref());
            assert_eq!(error["error"]["code"], "IDEMPOTENCY_CONFLICT");
            assert_eq!(error["error"]["status"], 409);

            f.ports.ready.set(false);
            f.queue.release_direct_turn(&f.reservation).await.unwrap();
            assert!(
                f.session
                    .support
                    .chats
                    .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            f.ports.exists.set(false);
            let deleted = json!(
                f.steers
                    .submit_queue_entry(f.request.clone())
                    .await
                    .unwrap()
            );
            expected.as_object_mut().unwrap().remove("control").unwrap();
            assert_eq!(deleted, expected);
            assert_eq!(
                f.provider_events(),
                [
                    json!(["steer", "resolved: queued head"]),
                    json!(["acknowledged"])
                ]
            );
            f.session.support.chats.flush().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_refused_queue_entry_steer_reports_not_sent_in_every_receipt() {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(10), async {
            let f = QueuedSteer::with_scenario("manual-steer-refused").await;
            f.ports.steerable.set(true);
            let refused = f
                .steers
                .submit_queue_entry(f.request.clone())
                .await
                .unwrap_err();
            let error = error_response(refused.as_ref());
            assert_eq!(error["error"]["code"], "STEER_TURN_NOT_STEERABLE");
            assert_eq!(error["error"]["deliveryOutcome"], "not-sent");
            let receipt = json!([{
                "entryId": f.request.entry_id, "revision": f.request.expected_revision,
                "dispatchedAt": crate::execution_coordinator::TIME, "steerOutcome": "not-sent",
            }]);
            let returned = &error["error"]["control"]["queue"];
            assert_eq!(returned["entries"], json!([]));
            assert_eq!(returned["recentlyDispatched"], receipt);
            let control = f.queue.read_chat_execution_control(CHAT).await.unwrap();
            let published = json!(to_client_chat_execution_control_state(&control));
            assert_eq!(published["queue"]["entries"], json!([]));
            assert_eq!(published["queue"]["recentlyDispatched"], receipt);
            assert_eq!(f.provider_events(), [json!(["steer"])]);
            f.session.support.chats.flush().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn stop_waits_for_the_held_queue_entry_acknowledgment() {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(10), async {
            let f = QueuedSteer::new().await;
            let steer = f.hold_delivery().await;
            let input: AgentStopCommandRequest =
                serde_json::from_value(json!({"chatId": CHAT, "clientRequestId": "stop"})).unwrap();
            let mut stop = std::pin::pin!(f.session.submit_stop(input, &|_| {}));
            assert!(futures::poll!(&mut stop).is_pending());
            assert!(
                f.session
                    .ledger
                    .get_record(&command_ledger_key("agent-stop", CHAT, "stop"))
                    .await
                    .is_none()
            );
            assert_eq!(
                f.provider_events(),
                [json!(["steer", "resolved: queued head"])]
            );
            f.ports.steer_released.notify_one();
            let (ack, stopped) = tokio::join!(steer, stop);
            assert_eq!(ack.unwrap()["status"], "accepted");
            assert_eq!(
                stopped.unwrap().outcome,
                ChatStopOutcome::InterruptRequested
            );
            let retry = json!(
                f.steers
                    .submit_queue_entry(f.request.clone())
                    .await
                    .unwrap()
            );
            assert_eq!(retry["status"], "duplicate");
            assert_eq!(
                f.provider_events(),
                [
                    json!(["steer", "resolved: queued head"]),
                    json!(["acknowledged"]),
                    json!(["abort"])
                ]
            );
            f.session.support.chats.flush().await.unwrap();
        }))
        .await
        .unwrap();
}
