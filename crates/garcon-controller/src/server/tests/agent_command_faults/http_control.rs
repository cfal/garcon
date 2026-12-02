use super::{
    http_queue::{control, enqueue, start_held_run},
    *,
};

#[tokio::test]
async fn tlv5_l06_04_idle_interrupt_does_not_commit_and_a_delayed_terminal_cannot_stop_the_successor()
 {
    use garcon_base::subscription::Subscription;
    use garcon_interface::producer::{AgentProducerNotificationEvent, AgentProducers};

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            timeout(WAIT, async {
                let idle_rows = f.store.current_rows(CHAT).unwrap();
                let (status, _, idle) = f
                    .http(
                        "POST",
                        "interrupt-and-send",
                        json!({"chatId":CHAT,"clientRequestId":"idle"}),
                    )
                    .await;
                assert_eq!(status, 200, "{idle}");
                assert_eq!(idle["outcome"], "already-idle");
                assert_eq!(f.store.current_rows(CHAT).unwrap(), idle_rows);
                assert_eq!(f.provider.abort_count.get(), 0);

                let (prior, release_prior) = start_held_run(&f).await;
                let before_interrupt = f.store.current_rows(CHAT).unwrap().len();
                let (status, _, interrupted) = f
                    .http(
                        "POST",
                        "interrupt-and-send",
                        json!({"chatId":CHAT,"clientRequestId":"interrupt"}),
                    )
                    .await;
                assert_eq!(status, 200, "{interrupted}");
                assert_eq!(interrupted["outcome"], "interrupt-requested");
                assert_eq!(f.provider.abort_count.get(), 1);
                let interrupted_rows = f.store.current_rows(CHAT).unwrap();
                assert_eq!(interrupted_rows.len(), before_interrupt + 1);
                assert!(matches!(
                    &interrupted_rows.last().unwrap().data,
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Interrupted,
                        ..
                    }
                ));

                let (entered, successor_active) = oneshot::channel();
                let (release_successor, held) = oneshot::channel();
                f.provider.resume_barrier.set(Some((entered, held)));
                let (status, _, successor) = f
                    .http(
                        "POST",
                        "run",
                        json!({
                            "chatId":CHAT,"transcriptViewId":f.view.as_str(),
                            "clientRequestId":"successor-run","clientMessageId":"successor-input",
                            "command":"Synthetic successor prompt",
                        }),
                    )
                    .await;
                assert_eq!(status, 202, "{successor}");
                let successor = successor["turnId"].as_str().unwrap();
                successor_active.await.unwrap();
                assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(successor));
                let before_late = f.store.current_rows(CHAT).unwrap();
                let (seen, late_delivered) = oneshot::channel();
                let seen = Cell::new(Some(seen));
                let _observed =
                    Subscription::new(f.provider.subscribe(Rc::new(move |notification| {
                        let AgentProducerNotificationEvent::Provider(
                            AgentProducerEvent::RunEnded { run_id, .. },
                        ) = notification.event
                        else {
                            return Ok(());
                        };
                        if run_id == prior
                            && let Some(seen) = seen.take()
                        {
                            seen.send(()).unwrap();
                        }
                        Ok(())
                    })));
                release_prior.send(()).unwrap();
                late_delivered.await.unwrap();
                assert_eq!(f.store.current_rows(CHAT).unwrap(), before_late);
                assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(successor));
                assert!(f.execution().owns_execution(CHAT));

                let (idle, settled) = oneshot::channel();
                let _idle = idle_once(f.execution(), idle);
                release_successor.send(()).unwrap();
                settled.await.unwrap();
                let rows = f.store.current_rows(CHAT).unwrap();
                assert!(matches!(
                    rows.last().unwrap().data,
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Finished,
                        ..
                    }
                ));
                assert_eq!(rows.len(), before_late.len() + 1);
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_stop_deduplicates_pause_and_stop_requests() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let (_, held) = start_held_run(&f).await;
            let queued = enqueue(&f, "next").await;
            let request = json!({"chatId":CHAT,"clientRequestId":"stop-active","agentId":AGENT});
            let (status, _, first) = f.http("POST", "stop", request.clone()).await;
            assert_eq!(status, 200, "{first}");
            assert_eq!(first["status"], "accepted");
            assert_eq!(first["outcome"], "interrupt-requested");
            assert_eq!(first["control"]["queue"]["pause"]["kind"], "manual");
            assert_eq!(first["control"]["queue"]["entries"][0]["id"], queued);
            let (status, _, duplicate) = f.http("POST", "stop", request).await;
            assert_eq!(status, 200, "{duplicate}");
            assert_eq!(duplicate["status"], "duplicate");
            assert_eq!(duplicate["outcome"], first["outcome"]);
            assert_eq!(duplicate["control"], first["control"]);
            assert_eq!(f.provider.abort_count.get(), 1);
            held.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_interrupt_and_send_uses_the_distinct_interrupt_command() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let (_, held) = start_held_run(&f).await;
            let queued = enqueue(&f, "next").await;
            let (entered, wait) = oneshot::channel();
            let (release, next) = oneshot::channel();
            f.provider.resume_barrier.set(Some((entered, next)));
            let request =
                json!({"chatId":CHAT,"clientRequestId":"interrupt-active","agentId":AGENT});
            let (status, _, reply) = f.http("POST", "interrupt-and-send", request).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["commandType"], "agent-interrupt-and-send");
            assert_eq!(reply["outcome"], "interrupt-requested");
            assert!(reply["control"]["queue"]["pause"].is_null());
            assert_eq!(f.provider.abort_count.get(), 1);
            held.send(()).unwrap();
            timeout(WAIT, wait).await.unwrap().unwrap();
            assert_eq!(
                control(&f).await["queue"]["recentlyDispatched"][0]["entryId"],
                queued
            );
            assert_eq!(f.provider.resumed.borrow().len(), 2);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_permissions_decision_deduplicates_identical_decisions_and_rejects_conflicts() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.provider.request_permission.set(true);
            let (turn, release) = start_held_run(&f).await;
            let occurrence = "synthetic-permission";
            let instance = control(&f).await["serverInstanceId"].clone();
            let mut request = json!({"clientRequestId":"permission-request","chatId":CHAT,
                "permissionOccurrenceId":occurrence,"allow":true,"alwaysAllow":false,
                "control":{"serverInstanceId":instance,"chatId":CHAT,"runId":turn,
                    "permissionOccurrenceId":occurrence},
            });
            for expected in ["accepted", "duplicate"] {
                let (status, _, reply) = f
                    .http("POST", "permissions/decision", request.clone())
                    .await;
                assert_eq!(status, 200, "{reply}");
                assert_eq!(reply["status"], expected);
            }
            request["allow"] = json!(false);
            let (status, _, reply) = f.http("POST", "permissions/decision", request).await;
            assert_eq!(status, 409, "{reply}");
            assert_eq!(reply["errorCode"], "IDEMPOTENCY_CONFLICT");
            {
                let decisions = f.provider.decisions.borrow();
                assert_eq!(decisions.len(), 1);
                let decision = serde_json::to_value(&decisions[0].decision).unwrap();
                assert_eq!(decision["allow"], true);
                assert_eq!(decision["alwaysAllow"], false);
            }
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}
