use super::{
    http_queue::{control, enqueue, start_held_run},
    *,
};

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
