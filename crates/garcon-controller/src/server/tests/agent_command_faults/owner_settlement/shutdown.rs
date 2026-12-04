use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::turn_identity::TurnIdentity;
use garcon_interface::execution::AgentExecutionAdmission;

use super::*;

#[tokio::test]
async fn shutdown_cancels_the_preparing_turn_only_at_the_marker_with_its_original_reason() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(WAIT, check_shutdown_marker(f)).await.unwrap();
        })
        .await;
}

async fn check_shutdown_marker(mut f: Fixture) {
    const RUN: &str = "synthetic-preparing-shutdown";
    let surface = f.controller.resources.chats.take().unwrap();
    let coordinator = surface.execution.runtime.coordinator.clone();
    let owners = surface.execution.runtime.chat_owners.clone();
    let lease = surface
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(CHAT)
        .unwrap();
    let chat = ChatId::parse_str(CHAT).unwrap();
    let reservation = coordinator
        .reserve_direct_turn(
            CHAT,
            &TurnIdentity {
                turn_id: Some(RUN.into()),
                client_request_id: Some("shutdown-marker-request".into()),
            },
        )
        .unwrap();
    let admission = reservation.execution_admission;
    let request = input(CHAT, &f.view, "shutdown-marker-older-row");
    let signal = CancellationToken::new();
    let workflow = surface.chat_rows_for_test().clone();
    let mut row = workflow.add_row(request.clone(), &signal);
    assert!(poll!(&mut row).is_pending());
    assert_eq!(workflow.pending_for_test(&chat), (1, 1));
    assert!(disk_rows(&f.db).is_empty());

    let (done, stopped) = oneshot::channel();
    let done = Cell::new(Some(done));
    let hook = f.ledger.subscribe_session_committed(Rc::new({
        let admission = admission.clone();
        let chat = chat.clone();
        let coordinator = coordinator.clone();
        move |_| {
            let done = done.take().expect("unexpected extra session callback");
            let coordinator = coordinator.clone();
            let mut abort = Box::pin(async move { coordinator.abort_for_shutdown(CHAT).await });
            assert!(abort.as_mut().now_or_never().is_none());
            let marker = owners
                .queued_stop_for_test(&chat)
                .expect("the shutdown marker may not settle in a re-entrant callback");
            assert_eq!(marker.run_id, RUN);
            assert!(marker.admission_closed);
            assert_eq!(marker.disposed, marker.through);
            assert!(
                !admission.signal().is_cancelled(),
                "shutdown cancelled admission before the queued marker settled"
            );
            assert!(admission.abort_reason().is_none());
            tokio::task::spawn_local(async move {
                let _ = done.send(abort.await);
            });
            Ok(())
        }
    }));

    let quiesced = surface.quiesce_execution();
    assert!(
        !admission.signal().is_cancelled(),
        "shutdown cancelled admission before the marker was offered"
    );
    lease
        .sink()
        .publish(AgentProducerEvent::Session { session: session() })
        .unwrap();
    assert!(stopped.await.unwrap().unwrap());
    assert!(admission.signal().is_cancelled());
    assert_eq!(
        admission.abort_reason().unwrap().to_string(),
        "Turn interrupted because the server is shutting down",
        "shutdown lost its original admission reason"
    );
    assert!(f.ledger.active_run_id(CHAT).is_none());
    assert_eq!(f.provider.start_count.get(), 0);
    let receipt = row.await.unwrap();
    let rows = disk_rows(&f.db);
    check_receipt(&request, &receipt, &rows);
    assert_eq!(receipt.ordinal, 1);
    assert!(matches!(
        decode_ledger_row(&rows[1]).unwrap().data,
        LedgerRowData::Session { .. }
    ));
    drop(hook);
    surface.dispose(quiesced).await.unwrap();
    f.controller.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_distinguishes_precharge_paid_ingress_and_a_registered_terminal_return() {
    for timed_out in [false, true] {
        timeout(
            3 * WAIT,
            LocalSet::new().run_until(shutdown_orders(timed_out)),
        )
        .await
        .unwrap_or_else(|_| panic!("shutdown case timed out (timed background: {timed_out})"));
    }
}

async fn shutdown_orders(timed_out: bool) {
    let ingress = Rc::new(provider::RawIngress::default());
    let provider = Rc::new(Provider::default());
    provider.raw_ingress.replace(Some(ingress.clone()));
    let mut f = Fixture::open_using(true, provider).await;
    let owner_tasks = LocalSet::new();
    let old_lease = {
        let _entered = owner_tasks.enter();
        f.controller
            .chats()
            .execution
            .runtime
            .registry
            .runtime_sessions()
            .producer(CHAT)
            .unwrap()
    };
    let (observe, held) = oneshot::channel();
    f.provider.held_terminal.set(Some(observe));
    let (status, _, started) = owner_tasks.run_until(f.http("POST", "run", json!({
        "chatId": CHAT, "transcriptViewId": f.view.as_str(), "clientRequestId": "shutdown-return",
        "clientMessageId": "shutdown-return-input", "command": "Synthetic shutdown return",
    }))).await;
    assert_eq!(status, 202, "{started}");
    let run = timeout(WAIT, held).await.unwrap().unwrap();
    let run_id = run.run_id().to_owned();
    let ledger = f.ledger.clone();
    let observe_prefix = || ledger.capture_after_commit_dispatch(CHAT, || ());
    owner_tasks.run_until(observe_prefix()).await;
    let baseline = disk_rows(&f.db).len();
    let mut browsers = [
        Browser::connect(&f.controller).await,
        Browser::connect(&f.controller).await,
    ];
    for browser in &mut browsers {
        subscribe(browser, CHAT, &f.view, baseline).await;
    }
    let mut browsers = browsers.map(SocketHistory::new);
    let (entered, holding) = oneshot::channel();
    let (release_q2, held_q2) = oneshot::channel();
    let wiring = f.controller.chats().wiring_for_test().clone();
    wiring.schedule_chat_task_for_test(CHAT, async move {
        entered.send(()).unwrap();
        held_q2.await.unwrap();
        Ok(())
    });
    holding.await.unwrap();

    let offer = |body| {
        run.notification(AgentProducerEvent::Rows {
            rows: vec![AgentProducedRow {
                message: message("assistant-message", AT, body),
                provider_meta: None,
            }],
        })
    };
    old_lease
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: run_id.clone(),
            outcome: AgentRunOutcome::Finished {
                final_response: None,
            },
            working_directory: None,
        })
        .unwrap();
    observe_prefix().await;
    let mut fanout = wiring.capture_commit_fanout(CHAT);
    assert!(poll!(&mut fanout).is_pending());
    assert!(
        f.execution().owns_execution(CHAT),
        "the real external terminal return was not held"
    );
    let settled = disk_rows(&f.db);
    assert_eq!(settled.len(), baseline + 1);
    assert!(matches!(
        decode_ledger_row(&settled[baseline]).unwrap().data,
        LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            ..
        }
    ));
    let paid = ingress
        .offer(offer("Synthetic already paid output"), None)
        .unwrap();
    assert_eq!(disk_rows(&f.db).len(), baseline + 1);

    let (unlock, holder) = hold_workflow(&f).await;
    let surface = f.controller.resources.chats.take().unwrap();
    let owners = surface.execution.runtime.chat_owners.clone();
    let coordinator = surface.execution.runtime.coordinator.clone();
    assert!(owners.remote_credit_bytes_for_test() > 0);
    let workflow = surface.chat_rows_for_test().clone();
    let unadmitted = input(CHAT, &f.view, "shutdown-precharged");
    let chat = unadmitted.chat_id.clone();
    let cancel = CancellationToken::new();
    let mut precharge = workflow.add_row(unadmitted.clone(), &cancel);
    while workflow.pending_for_test(&chat).0 == 0 {
        assert!(poll!(&mut precharge).is_pending());
        tokio::task::yield_now().await;
    }
    assert_eq!(workflow.pending_for_test(&chat), (1, 0));
    let quiesced = surface.quiesce_execution();
    let refusal = precharge.await.unwrap_err();
    assert_eq!(
        refusal.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::SERVER_SHUTTING_DOWN
    );
    assert_eq!(workflow.pending_for_test(&chat), (0, 0));
    assert!(
        disk_rows(&f.db)
            .iter()
            .all(|row| row.client_message_id.as_deref() != Some(&unadmitted.client_message_id))
    );
    let new_offer = workflow
        .add_row(input(CHAT, &f.view, "after-external-seal"), &cancel)
        .await
        .unwrap_err();
    let new_offer = new_offer.downcast_ref::<DomainError>().unwrap();
    assert_eq!(
        (new_offer.status, new_offer.code),
        (503, ErrorCode::SERVER_SHUTTING_DOWN)
    );
    unlock.send(()).unwrap();
    holder.await.unwrap();
    let mut release_q2 = Some(release_q2);
    let mut flushes = Vec::new();
    let mut dispose = Box::pin(surface.dispose_with_flushes(quiesced, &mut flushes, WAIT));
    assert!(poll!(&mut dispose).is_pending());
    if timed_out {
        tokio::time::pause();
        tokio::time::advance(WAIT + std::time::Duration::from_millis(1)).await;
        assert!(poll!(&mut dispose).is_pending());
        tokio::time::resume();
    } else {
        release_q2.take().unwrap().send(()).unwrap();
    }

    timeout(WAIT, async {
        while !owners.producer_ingress_sealed_for_test() {
            assert!(poll!(&mut dispose).is_pending());
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("shutdown never sealed producer ingress");
    assert!(
        f.store.high_watermark(CHAT).is_ok(),
        "ledger closed before owner drain"
    );
    let (at_fence, disposed) = timeout(
        WAIT,
        owner_tasks.run_until(async {
            let disposition = async {
                let rows = disk_rows(&f.db);
                assert_eq!(rows.len(), baseline + 2);
                assert!(
                    rows.last()
                        .unwrap()
                        .payload_json
                        .contains("Synthetic already paid output")
                );
                assert!(matches!(
                    ingress.offer(offer("Synthetic refused after ingress fence"), None),
                    Err(RemoteProducerOfferRefusal::Closed)
                ));
                assert!(
                    old_lease
                        .sink()
                        .publish(AgentProducerEvent::Rows {
                            rows: vec![AgentProducedRow {
                                message: message(
                                    "assistant-message",
                                    AT,
                                    "Synthetic old local send"
                                ),
                                provider_meta: None
                            }],
                        })
                        .is_err()
                );
                assert_eq!(
                    paid.await.unwrap().disposition,
                    RemoteProducerDisposition::Registered
                );
                assert_eq!(owners.remote_credit_bytes_for_test(), 0);
                assert!(!coordinator.owns_execution(CHAT));
                if let Some(release) = release_q2.take() {
                    assert!(poll!(&mut fanout).is_pending());
                    assert!(
                        f.store.high_watermark(CHAT).is_ok(),
                        "ledger closed before Q2 drained"
                    );
                    release.send(()).unwrap();
                }
                fanout.await;
                for (index, browser) in browsers.iter_mut().enumerate() {
                    loop {
                        let event = browser.next_matching(&["chat-messages"]).await;
                        if event["chatId"] == CHAT && event["lastOrdinal"] == baseline + 2 {
                            break;
                        }
                    }
                    let frames = browser
                        .frames
                        .iter()
                        .filter(|event| event["type"] == "chat-messages" && event["chatId"] == CHAT)
                        .collect::<Vec<_>>();
                    assert_eq!(frames.len(), 2);
                    check_frame(frames[0], &f.view, &rows[baseline]);
                    check_frame(frames[1], &f.view, &rows[baseline + 1]);
                    let finish = browser
                        .frames
                        .iter()
                        .enumerate()
                        .filter(|(_, event)| {
                            event["chatId"] == CHAT && event["type"] == "agent-run-finished"
                        })
                        .collect::<Vec<_>>();
                    let [(position, finished)] = finish.as_slice() else {
                        panic!("expected one public finish, got {finish:?}");
                    };
                    assert_eq!(finished["clientRequestId"], "shutdown-return");
                    assert_eq!(finished["turnId"], run_id);
                    assert!(
                        browser.frames[..*position]
                            .iter()
                            .any(|frame| frame == frames[0]),
                        "public finish overtook the durable terminal"
                    );
                    eprintln!(
                        "shutdown return timed_out={timed_out} socket={}: {}",
                        index + 1,
                        json!(browser.frames)
                    );
                }
                rows.len()
            };
            tokio::join!(disposition, dispose)
        }),
    )
    .await
    .expect("combined shutdown failed to drain");
    if timed_out {
        assert_eq!(
            disposed.unwrap_err().to_string(),
            "server: shutdown background phases timed out"
        );
    } else {
        disposed.unwrap();
    }
    assert!(f.store.high_watermark(CHAT).is_err());
    assert_eq!(disk_rows(&f.db).len(), at_fence);
    assert_eq!(owners.active_slots_for_test(), 0);
    assert_eq!(owners.tracked_owner_tasks_for_test(), 0);
    assert_eq!(workflow.pending_for_test(&chat), (0, 0));
    for flush in flushes {
        flush.await.unwrap().unwrap();
    }
    f.controller.shutdown().await.unwrap();
}
