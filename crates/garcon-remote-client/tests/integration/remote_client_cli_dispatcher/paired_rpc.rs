use std::time::Duration;

use futures::{future::join_all, poll};
use garcon_js::json::Opaque;
use garcon_link::{message_session::MessageSessionAttachment, rpc::RpcCallOptions};
use tokio::time::timeout;

use super::*;
use garcon_link::rpc_protocol::RpcMethod;

#[derive(Default)]
struct Wire {
    peer: RefCell<Option<Rc<MessageSessionAttachment>>>,
    blocked: Cell<bool>,
    attempted: Notify,
    rewrite: Cell<Option<(&'static str, &'static str)>>,
}

impl SessionSocket for Wire {
    fn send(&self, encoded: String) -> Result<(), SessionError> {
        let peer = self.peer.borrow().clone().unwrap();
        let encoded = match self.rewrite.get() {
            Some((from, to)) => encoded.replace(from, to),
            None => encoded,
        };
        peer.receive(encoded);
        Ok(())
    }

    fn can_send(&self, _: usize) -> bool {
        if self.blocked.get() {
            self.attempted.notify_one();
            return false;
        }
        true
    }

    fn close(&self) {
        self.peer.borrow_mut().take();
    }
}

struct Pair {
    controller: Rc<ExecutorRpc>,
    worker: Rc<ExecutorRpc>,
    controller_wire: Rc<Wire>,
    worker_wire: Rc<Wire>,
}

impl Pair {
    fn new(lane: RpcLane) -> Self {
        let controller = endpoint(lane, "controller-lane");
        let worker = endpoint(lane, "worker-lane");
        let controller_wire = Rc::new(Wire::default());
        let worker_wire = Rc::new(Wire::default());
        let controller_port = controller
            .transport
            .attach(controller_wire.clone())
            .unwrap();
        let worker_port = worker.transport.attach(worker_wire.clone()).unwrap();
        controller_wire.peer.replace(Some(Rc::new(worker_port)));
        worker_wire.peer.replace(Some(Rc::new(controller_port)));
        Self {
            controller,
            worker,
            controller_wire,
            worker_wire,
        }
    }

    fn bind_dispatcher(&self, service: ControllerCliDispatcher) {
        let endpoint = Rc::downgrade(&self.controller);
        let service = Rc::new(service);
        self.controller
            .handle(Rc::new(move |call, signal, guard, _| {
                assert_eq!(call.method, RpcMethod::ControllerCliRequest);
                assert!(call.integration_id.is_empty());
                let service = service.clone();
                let endpoint = endpoint.upgrade().unwrap();
                Box::pin(async move {
                    let access = CliDispatchAccess::from_rpc(
                        &endpoint,
                        signal,
                        Rc::new(|| Ok(())),
                        Rc::new(|| Ok(())),
                    );
                    let reply = service
                        .request(call.request.as_value(), &access, &guard)
                        .await
                        .map_err(SessionError::from)?;
                    Ok(Some(Opaque::from_value(
                        serde_json::to_value(reply).unwrap(),
                    )))
                })
            }));
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        self.controller.transport.close(None);
        self.worker.transport.close(None);
    }
}

fn list(pair: &Pair) -> impl Future<Output = garcon_link::rpc::RpcResult> + use<> {
    pair.worker.call(
        "",
        RpcMethod::ControllerCliRequest,
        Opaque::from_value(request("GET /api/v1/chats", Value::Null)),
        RpcCallOptions::default(),
    )
}

#[tokio::test]
async fn nested_controller_to_worker_calls_finish_while_the_reverse_request_is_pending() {
    LocalSet::new().run_until(timeout(Duration::from_secs(15), async {
        let primary = Pair::new(RpcLane::Primary);
        let bulk = Pair::new(RpcLane::Bulk);
        let entered = Rc::new(Notify::new());
        let release = Rc::new(Notify::new());
        primary.worker.handle(Rc::new({
            let entered = entered.clone();
            let release = release.clone();
            move |call, _, _, _| {
                assert_eq!(call.method, RpcMethod::ProjectsResolveFileMentions);
                assert_eq!(call.request.as_value()["projectPath"], "/worker");
                entered.notify_one();
                let release = release.clone();
                Box::pin(async move {
                    release.notified().await;
                    Ok(Some(Opaque::from_value(json!("worker result"))))
                })
            }
        }));
        bulk.bind_dispatcher(dispatcher(Fixture({
            let primary = primary.controller.clone();
            move |request: CliHttpRequest, _: DelegatedCliContext| {
                assert_eq!(request.operation.as_str(), "GET /api/v1/chats");
                let primary = primary.clone();
                async move {
                    let result = primary.call(
                        "", RpcMethod::ProjectsResolveFileMentions,
                        Opaque::from_value(json!({"command":"Synthetic","projectPath":"/worker"})),
                        RpcCallOptions::default(),
                    ).await.unwrap().unwrap();
                    Some(CliRouteResponse {
                        status: 200,
                        body: Some(stream::iter([Ok(Bytes::from(serde_json::to_vec(&result).unwrap()))]).boxed_local()),
                        retry_after: None,
                    })
                }
            }
        })));
        let mut pending = Box::pin(list(&bulk));
        tokio::select! {
            result = &mut pending => panic!("reverse call settled before its nested worker call: {result:?}"),
            () = entered.notified() => {}
        }
        assert!(poll!(&mut pending).is_pending());
        release.notify_one();
        let reply = pending.await.unwrap().unwrap();
        assert_eq!(reply.as_value()["status"].as_f64(), Some(200.0));
        assert_eq!(reply.as_value()["body"], "worker result");
    })).await.unwrap();
}

#[tokio::test]
async fn a_reverse_cli_frame_with_a_lone_surrogate_escape_reaches_the_routes_as_the_replacement_character()
 {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let pair = Pair::new(RpcLane::Bulk);
            let bodies = Rc::new(RefCell::new(Vec::new()));
            pair.bind_dispatcher(dispatcher(Fixture({
                let bodies = bodies.clone();
                move |request: CliHttpRequest, _: DelegatedCliContext| {
                    bodies.borrow_mut().push(request.body.as_value().clone());
                    async { Some(response(201, "{}", None)) }
                }
            })));
            pair.worker_wire
                .rewrite
                .set(Some(("fixture-lone-surrogate", "\\ud800")));
            let reply = pair
                .worker
                .call(
                    "",
                    RpcMethod::ControllerCliRequest,
                    Opaque::from_value(request(
                        "POST /api/v1/chats/rows",
                        json!({"rows": [{"text": "fixture-lone-surrogate"}]}),
                    )),
                    RpcCallOptions::default(),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply.as_value()["status"].as_f64(), Some(201.0));
            assert_eq!(*bodies.borrow(), [json!({"rows": [{"text": "\u{fffd}"}]})]);
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn simultaneous_bulk_completions_cannot_overbook_the_reply_budget() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let bulk = Pair::new(RpcLane::Bulk);
            let entered = Rc::new(Semaphore::new(0));
            let release = CancellationToken::new();
            let payload = "x".repeat(3 * 1024 * 1024);
            let bytes = Bytes::from(serde_json::to_vec(&json!({"data":payload})).unwrap());
            bulk.bind_dispatcher(dispatcher(Fixture({
                let entered = entered.clone();
                let release = release.clone();
                move |_: CliHttpRequest, _: DelegatedCliContext| {
                    entered.add_permits(1);
                    let release = release.clone();
                    let bytes = bytes.clone();
                    async move {
                        release.cancelled().await;
                        Some(CliRouteResponse {
                            status: 200,
                            body: Some(stream::iter([Ok(bytes)]).boxed_local()),
                            retry_after: None,
                        })
                    }
                }
            })));
            let pending = join_all((0..3).map(|_| list(&bulk)));
            entered.acquire_many(3).await.unwrap().forget();
            let wire = &bulk.controller_wire;
            let channel = &bulk.controller.transport.channel;
            wire.blocked.set(true);
            release.cancel();
            while channel.queued_frames() != 3 {
                wire.attempted.notified().await;
            }
            assert!(channel.queued_bytes() >= 2 * payload.len());
            assert!(channel.queued_bytes() < CLI_REPLY_BYTES);
            assert!(channel.connected());
            wire.blocked.set(false);
            let mut successes = 0;
            let mut refused = 0;
            for result in pending.await {
                match result {
                    Ok(Some(reply)) => {
                        assert_eq!(reply.as_value()["status"].as_f64(), Some(200.0));
                        assert_eq!(reply.as_value()["body"]["data"], payload);
                        successes += 1;
                    }
                    Err(error) => {
                        assert_eq!(code(error.as_ref()), ErrorCode::CLI_SERVICE_BUSY);
                        refused += 1;
                    }
                    Ok(None) => panic!("expected a reply for each call"),
                }
            }
            assert_eq!((successes, refused), (2, 1));
            assert!(channel.connected());
        }))
        .await
        .unwrap();
}
