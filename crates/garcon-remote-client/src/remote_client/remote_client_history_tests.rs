use std::{rc::Rc, time::Duration};

use futures::StreamExt;
use garcon_contract::agent_integration::AgentSettingsEnvelope;
use garcon_interface::{
    native_history::{AgentHistoryImport, AgentHistoryImportRequest},
    resources::{AgentInstanceCallOptions, AgentResourceScope},
    transcript::AgentChatReference,
};
use garcon_js::json::Opaque;
use garcon_link::{rpc_lane::RpcLane, rpc_protocol::RpcMethod};
use serde_json::{Value, json};
use tokio::{task::LocalSet, time};
use tokio_util::sync::CancellationToken;

use super::{
    remote_client_worker_fixture::{Answer, EXECUTOR, Worker},
    remote_history::{HistorySource, RemoteHistory},
};

fn reader() -> Value {
    json!({
        "executorId": EXECUTOR,
        "instanceId": "worker",
        "integrationId": "fixture",
        "kind": "history-reader",
        "id": "reader",
    })
}

fn pages(next: Value) -> Answer {
    Rc::new(move |method, _, _| {
        let reply = match method {
            "history.open" => Some(reader()),
            "history.next" => Some(next.clone()),
            _ => None,
        };
        Box::pin(async move { Ok(reply.map(Opaque::from_value)) })
    })
}

fn history(worker: &Worker) -> RemoteHistory {
    RemoteHistory {
        sessions: worker.sessions.clone(),
        integration_id: "fixture".into(),
        source: HistorySource::NativeHistoryImport,
    }
}

fn request() -> AgentHistoryImportRequest {
    AgentHistoryImportRequest {
        chat: AgentChatReference {
            chat_id: "1783725900000000".into(),
            project_path: "/fixture".into(),
            agent_session_id: Some("session".into()),
            native_session: None,
            agent_id: "fixture".into(),
            model: "fixture".into(),
            carry_over_revision: "0".into(),
            native_seed_receipt: None,
            settings: AgentSettingsEnvelope {
                owner_id: "fixture".into(),
                schema_version: 1,
                values: Opaque::from_value(json!({})),
            },
        },
        signal: CancellationToken::new(),
    }
}

fn expecting(instance_id: &str) -> Option<AgentInstanceCallOptions> {
    Some(AgentInstanceCallOptions {
        expected_scope: AgentResourceScope {
            executor_id: EXECUTOR.into(),
            instance_id: instance_id.into(),
            integration_id: "fixture".into(),
        },
    })
}

async fn settle() {
    time::sleep(Duration::from_millis(10)).await;
}

#[tokio::test(start_paused = true)]
async fn a_reader_for_another_worker_instance_is_never_opened() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(pages(json!({"done": true})));
            let history = history(&worker);
            let first = history
                .load(request(), expecting("restarted-worker"))
                .next()
                .await
                .unwrap();
            assert!(first.is_err());
            assert!(worker.calls.borrow().is_empty());

            let finished = history.load(request(), expecting("worker")).next().await;
            assert!(finished.is_none());
            settle().await;
            let calls = worker.calls.borrow();
            let methods: Vec<_> = calls.iter().map(|call| call.method.as_str()).collect();
            assert_eq!(methods.first(), Some(&"history.open"));
            assert_eq!(methods.last(), Some(&"history.close"));
            assert!(
                methods[1..methods.len() - 1]
                    .iter()
                    .all(|method| *method == "history.next"),
                "{methods:?}"
            );
            assert!(
                calls
                    .iter()
                    .all(|call| call.lane == RpcLane::Bulk && call.integration_id == "fixture")
            );
            assert_eq!(
                calls[0].request["request"]["chat"]["chatId"],
                "1783725900000000"
            );
            assert_eq!(calls.last().unwrap().request, reader());
            assert_eq!(calls[1].request["reader"], reader());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn history_page_can_take_longer_than_the_default_rpc_timeout() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(Rc::new(|method, input, _| {
                let first = method == "history.next" && input["page"].as_f64() == Some(0.0);
                let reply = match method {
                    "history.open" => Some(reader()),
                    "history.next" => Some(json!({"done": !first, "rows": []})),
                    _ => None,
                };
                Box::pin(async move {
                    if first {
                        time::sleep(Duration::from_secs(180)).await;
                    }
                    Ok(reply.map(Opaque::from_value))
                })
            }));
            let history = history(&worker);
            let mut stream = history.load(request(), None);
            assert!(stream.next().await.unwrap().unwrap().is_empty());
            assert!(stream.next().await.is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_page_without_a_done_flag_fails_the_stream_and_closes_the_reader() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(pages(json!({"rows": []})));
            let history = history(&worker);
            let mut stream = history.load(request(), None);
            let error = stream.next().await.unwrap().err().unwrap();
            assert_eq!(error.to_string(), "Invalid history page");
            drop(stream);
            settle().await;
            assert_eq!(
                worker.calls.borrow().last().map(|call| call.method),
                Some(RpcMethod::HistoryClose)
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn dropping_a_partly_read_history_closes_its_reader() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(pages(json!({"done": false, "rows": []})));
            let history = history(&worker);
            let mut stream = history.load(request(), None);
            assert_eq!(stream.next().await.unwrap().unwrap().len(), 0);
            drop(stream);
            settle().await;
            let calls = worker.calls.borrow();
            let close = calls
                .iter()
                .find(|call| call.method == RpcMethod::HistoryClose)
                .expect("the reader is closed");
            assert_eq!(close.request, reader());
        })
        .await;
}
