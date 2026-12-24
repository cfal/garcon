use super::transcript_publication::Browser;
use super::*;

async fn with_pause(check: impl AsyncFnOnce(&Fixture, String, &Value)) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let (first, paused) = pause_with_queue(&f).await;
            check(&f, first, &paused).await;
            f.close().await;
        })
        .await;
}

fn hold_provider(f: &Fixture) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    let (entered, wait) = oneshot::channel();
    let (release, held) = oneshot::channel();
    f.provider.resume_barrier.set(Some((entered, held)));
    (wait, release)
}

pub(super) async fn pause_with_queue(f: &Fixture) -> (String, Value) {
    let (_, release) = start_held_run(f).await;
    let first = enqueue(f, "first").await;
    let (status, _, pause) = f.http("POST", "queue/pause", json!({"chatId":CHAT})).await;
    assert_eq!(status, 200, "{pause}");
    assert_eq!(
        pause["control"]["queue"]["pause"]["kind"], "manual",
        "{pause}"
    );
    let (idle, drained) = oneshot::channel();
    let _listener = idle_once(f.execution(), idle);
    release.send(()).unwrap();
    timeout(WAIT, drained).await.unwrap().unwrap();
    (first, pause["control"].clone())
}

pub(super) async fn start_held_run(f: &Fixture) -> (String, oneshot::Sender<()>) {
    let (wait, release) = hold_provider(f);
    let (status, _, body) = f.http("POST","run",json!({"chatId":CHAT,"transcriptViewId":f.view.as_str(),
        "clientRequestId":"setup-run","clientMessageId":"setup-message","command":"Synthetic setup prompt",
    })).await;
    assert_eq!(status, 202, "{body}");
    timeout(WAIT, wait).await.unwrap().unwrap();
    (body["turnId"].as_str().unwrap().to_owned(), release)
}

pub(super) async fn enqueue(f: &Fixture, key: &str) -> String {
    let (status, _, body) = f.http("POST", "queue/entries", json!({
        "clientRequestId":format!("request-{key}"), "clientMessageId":format!("message-{key}"),
        "chatId":CHAT, "transcriptViewId":f.view.as_str(), "content":format!("Synthetic {key}"),
    })).await;
    assert_eq!(status, 202, "{body}");
    body["entryId"].as_str().unwrap().into()
}

pub(super) async fn control(f: &Fixture) -> Value {
    let (status, _, body) = f
        .http("GET", &format!("queue?chatId={CHAT}"), Value::Null)
        .await;
    assert_eq!(status, 200, "{body}");
    body["control"].clone()
}

#[tokio::test]
async fn tlv5_l06_05_commits_the_prior_terminal_before_dispatching_a_queued_successor() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            timeout(WAIT, async {
                let mut browser = Browser::connect(&f.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"queue-attach","sentAt":0}))
                    .await;
                assert_eq!(
                    browser.next_matching(&["ws-pong"]).await["clientRequestId"],
                    "queue-attach"
                );
                let (prior, release) = start_held_run(&f).await;
                enqueue(&f, "successor").await;
                let prior_input = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(
                    prior_input["messages"][0]["message"]["content"],
                    "Synthetic setup prompt"
                );

                let (reached_successor, at_dispatch) = oneshot::channel();
                let store = f.store.clone();
                f.provider.before_resume.set(Some(Box::new(move |request| {
                    reached_successor
                        .send((
                            request.context.run_id.clone(),
                            fixture_rows(&store, CHAT).unwrap(),
                        ))
                        .unwrap();
                })));
                release.send(()).unwrap();
                let (successor, rows) = at_dispatch.await.unwrap();
                assert_ne!(prior, successor);
                let [session, input, terminal, queued] = rows.as_slice() else {
                    panic!("unexpected ledger at successor dispatch: {rows:?}");
                };
                assert!(matches!(&session.data, LedgerRowData::Session { .. }));
                assert!(matches!(&input.data, LedgerRowData::UserInput { detail }
                if detail.message.content == "Synthetic setup prompt"));
                assert!(matches!(
                    &terminal.data,
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Finished,
                        ..
                    }
                ));
                assert!(matches!(&queued.data, LedgerRowData::UserInput { detail }
                if detail.message.content == "Synthetic successor"));

                let prior_terminal = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(prior_terminal["turnId"], prior);
                assert_eq!(prior_terminal["lastOrdinal"], terminal.ordinal);
                let queued_input = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(queued_input["lastOrdinal"], queued.ordinal);
                assert_eq!(
                    queued_input["messages"][0]["message"]["content"],
                    "Synthetic successor"
                );
                let next_terminal = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(next_terminal["turnId"], successor);
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

fn move_input(source: &str, target: &str, key: &str) -> Value {
    json!({"chatId":CHAT,"clientRequestId":key,"entryId":source,"targetEntryId":target,
        "placement":"before","expectedReorderRevision":0,"expectedSourceRevision":1,"expectedTargetRevision":1})
}

#[tokio::test]
async fn put_queue_entries_move_sends_explicit_order_and_entry_revisions() {
    with_pause(async |f, target, _| {
        let source = enqueue(f, "second").await;
        let (status, _, replacement) = f
            .http(
                "PUT",
                "queue/entries",
                json!({
                    "chatId":CHAT,"clientRequestId":"update-target","entryId":target,
                    "content":"Synthetic revised target","expectedRevision":1,
                }),
            )
            .await;
        assert_eq!(status, 200, "{replacement}");
        let before = control(f).await;
        for (field, revision, key) in [
            ("expectedSourceRevision", 2, "stale-source"),
            ("expectedTargetRevision", 1, "stale-target"),
        ] {
            let mut input = move_input(&source, &target, key);
            input["expectedTargetRevision"] = json!(2);
            input[field] = json!(revision);
            let (status, _, body) = f.http("PUT", "queue/entries/move", input).await;
            assert_eq!(status, 409, "{body}");
            assert_eq!(body["errorCode"], "QUEUE_ENTRY_REVISION_CONFLICT");
            assert_eq!(body["control"], before);
        }
        let mut input = move_input(&source, &target, "move-current");
        input["expectedTargetRevision"] = json!(2);
        let (status, _, body) = f.http("PUT", "queue/entries/move", input).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["commandType"], "queue-entry-move");
        assert_eq!(body["entryId"], source);
        assert_eq!(body["control"]["queue"]["reorderRevision"], 1);
        assert_eq!(body["control"]["queue"]["entries"][0]["id"], source);
        assert_eq!(body["control"], control(f).await);
    })
    .await;
}

#[tokio::test]
async fn returns_the_latest_queue_snapshot_with_revision_conflicts() {
    with_pause(async |f, entry, _| {
        let update = |key, content, expected_revision| {
            json!({
                "chatId":CHAT, "clientRequestId":key, "entryId":entry,
                "content":content,"expectedRevision":expected_revision,
            })
        };
        assert_eq!(
            f.http(
                "PUT",
                "queue/entries",
                update("edit", "Synthetic remote edit", 1)
            )
            .await
            .0,
            200
        );
        let (status, _, body) = f
            .http(
                "PUT",
                "queue/entries",
                update("stale-edit", "Synthetic stale edit", 1),
            )
            .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["errorCode"], "QUEUE_ENTRY_REVISION_CONFLICT");
        assert_eq!(body["control"], control(f).await);
        let entry_state = &body["control"]["queue"]["entries"][0];
        assert_eq!(entry_state["id"], entry);
        assert_eq!(entry_state["revision"], 2);
        assert_eq!(entry_state["content"], "Synthetic remote edit");
        assert!(entry_state.get("status").is_none());
    })
    .await;
}

#[tokio::test]
async fn returns_the_latest_queue_snapshot_with_reorder_conflicts() {
    with_pause(async |f, first, _| {
        let second = enqueue(f, "second").await;
        assert_eq!(
            f.http(
                "PUT",
                "queue/entries/move",
                move_input(&second, &first, "move")
            )
            .await
            .0,
            200
        );
        let (status, _, body) = f
            .http(
                "PUT",
                "queue/entries/move",
                move_input(&first, &second, "stale-move"),
            )
            .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["errorCode"], "QUEUE_ENTRY_REORDER_CONFLICT");
        assert_eq!(body["control"], control(f).await);
        assert_eq!(body["control"]["queue"]["reorderRevision"], 1);
        assert_eq!(body["control"]["queue"]["entries"][0]["id"], second);
    })
    .await;
}

#[tokio::test]
async fn queue_mutations_return_normalized_authoritative_state() {
    with_pause(async |f, first, paused| {
        assert_eq!(paused, &control(f).await);
        let (wait, release) = hold_provider(f);
        let (status, _, reply) = f
            .http(
                "POST",
                "queue/resume",
                json!({"chatId":CHAT,
                    "pauseId":paused["queue"]["pause"]["id"],
                }),
            )
            .await;
        assert_eq!(status, 200, "{reply}");
        let resumed = &reply["control"];
        assert_eq!(resumed["version"], paused["version"].as_u64().unwrap() + 1);
        assert!(resumed["queue"]["pause"].is_null());
        assert_eq!(resumed["queue"]["entries"][0]["id"], first);
        timeout(WAIT, wait).await.unwrap().unwrap();
        let current = control(f).await;
        assert_eq!(current["queue"]["entries"], json!([]));
        assert_eq!(current["queue"]["recentlyDispatched"][0]["entryId"], first);
        assert_eq!(f.provider.resumed.borrow().len(), 2);
        release.send(()).unwrap();
    })
    .await;
}

#[tokio::test]
async fn tlv5_l04_03_queue_removal_publishes_only_after_the_input_commits() {
    with_pause(async |f, entry, paused| {
        const MESSAGE: &str = "message-first";
        assert!(f.submission(&f.view, MESSAGE).unwrap().is_none());
        let dequeued = Rc::new(Cell::new(false));
        let _dequeue = f.execution().on_execution_control_updated({
            let store = f.store.clone();
            let view = f.view.clone();
            let dequeued = dequeued.clone();
            let entry = entry.clone();
            move |chat, event| {
                if chat == CHAT
                    && event
                        .recently_dispatched
                        .iter()
                        .any(|receipt| receipt.entry_id == entry)
                {
                    assert!(event.entries.iter().all(|candidate| candidate.id != entry));
                    let _pin = fixture_writer(&store, CHAT)?;
                    assert!(store.find_submission_row(CHAT, &view, MESSAGE)?.is_some());
                    dequeued.set(true);
                }
                Ok(())
            }
        });
        f.provider.before_resume.set(Some(Box::new({
            let dequeued = dequeued.clone();
            move |request| {
                assert!(
                    dequeued.get(),
                    "provider launch preceded dequeue publication"
                );
                assert_eq!(request.prompt, "Synthetic first");
            }
        })));
        let (invoked, release) = hold_provider(f);
        let (status, _, body) = f
            .http(
                "POST",
                "queue/resume",
                json!({
                    "chatId": CHAT, "pauseId": paused["queue"]["pause"]["id"],
                }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        timeout(WAIT, invoked).await.unwrap().unwrap();
        let current = control(f).await;
        assert_eq!(current["queue"]["entries"], json!([]));
        assert_eq!(current["queue"]["recentlyDispatched"][0]["entryId"], entry);
        release.send(()).unwrap();
    })
    .await;
}

#[tokio::test]
async fn put_queue_entries_move_rejects_a_source_that_started_processing() {
    with_pause(async |f, source, paused| {
        let target = enqueue(f, "second").await;
        let (wait, release) = hold_provider(f);
        assert_eq!(
            f.http(
                "POST",
                "queue/resume",
                json!({"chatId":CHAT,
                    "pauseId":paused["queue"]["pause"]["id"],
                })
            )
            .await
            .0,
            200
        );
        timeout(WAIT, wait).await.unwrap().unwrap();
        let (status, _, body) = f
            .http(
                "PUT",
                "queue/entries/move",
                move_input(&source, &target, "move-sent"),
            )
            .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["errorCode"], "QUEUE_ENTRY_ALREADY_SENT");
        assert_eq!(body["control"], control(f).await);
        assert!(
            body["control"]["queue"]["recentlyDispatched"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["entryId"] == source)
        );
        assert_eq!(body["control"]["queue"]["entries"][0]["id"], target);
        release.send(()).unwrap();
        f.execution().wait_for_dispatches().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn verified_settings_refresh_wakes_a_queue_blocked_on_recovery() {
    with_pause(async |f, first, paused| {
        let registry = f.controller.chats().registry();
        let entry = registry.get_chat(CHAT).unwrap();
        let recovery = f
            .controller
            .chats()
            .execution
            .runtime
            .registry
            .settings_recovery()
            .clone();
        recovery.require_permission_refresh(CHAT, &registry, &entry, entry.permission_mode);
        f.execution()
            .resume_chat_queue(CHAT, paused["queue"]["pause"]["id"].as_str().unwrap())
            .await
            .unwrap();
        f.execution().trigger_drain(CHAT).await.unwrap();
        assert_eq!(control(f).await["queue"]["entries"][0]["id"], first);
        assert!(!f.execution().owns_execution(CHAT));

        let (entered, release) = hold_provider(f);
        let (status, _, reply) = f
            .http(
                "PATCH",
                "execution-settings",
                json!({
                    "chatId":CHAT, "permissionMode":entry.permission_mode,
                    "expectedAgentOwnershipEpoch":entry.agent_ownership_epoch,
                }),
            )
            .await;
        assert_eq!(status, 200, "{reply}");
        timeout(WAIT, entered).await.unwrap().unwrap();
        assert_eq!(control(f).await["queue"]["entries"], json!([]));
        let (idle, drained) = oneshot::channel();
        let _listener = idle_once(f.execution(), idle);
        release.send(()).unwrap();
        timeout(WAIT, drained).await.unwrap().unwrap();
    })
    .await;
}
