use garcon_base::subscription::Subscription;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_js::json::Opaque;
use garcon_link::bulk_connection::BulkConnectionTiming;
use garcon_link::link_handshake::LinkRole;
use garcon_link::rpc::{ParkedRpcCalls, RpcCallOptions};
use garcon_link::rpc_connection::{ExecutorRpcConnection, ParkedRpcLanes, RpcConnectionOptions};
use garcon_link::rpc_journal::{RpcReplyJournal, RpcReplyJournalOptions};
use garcon_link::rpc_lane::RpcLane;
use garcon_link::rpc_protocol::RpcMethod;
use garcon_link::websocket_link::{WebSocketLink, WebSocketLinkOptions};
use serde_json::json;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const EXECUTOR_ID: &str = "22222222-2222-4222-8222-222222222222";
const DEADLINE: Duration = Duration::from_secs(8);

fn link(role: LinkRole) -> Rc<WebSocketLink> {
    let mut options = WebSocketLinkOptions::new(role, URL_SAFE_NO_PAD.encode([7; 32]));
    options.executor_id = (role == LinkRole::Controller).then(|| EXECUTOR_ID.to_owned());
    options.no_tls = true;
    options.runtime_id = Some(format!("synthetic-{}", role.as_str()));
    options.redial_delays_ms = Some(vec![25]);
    WebSocketLink::new(options).unwrap()
}

#[derive(Default)]
struct Hold {
    received: Notify,
    release: Notify,
    calls: Cell<usize>,
}

impl Hold {
    async fn wait(&self) {
        self.calls.set(self.calls.get() + 1);
        self.received.notify_one();
        self.release.notified().await;
    }
}

fn install(
    rust: &Rc<WebSocketLink>,
    hold_primary: Rc<Hold>,
    hold_bulk: Rc<Hold>,
) -> (Subscription, UnboundedReceiver<Rc<ExecutorRpcConnection>>) {
    let (send, recv) = unbounded_channel();
    let weak = Rc::downgrade(rust);
    let role = rust.role();
    let journal =
        (role == LinkRole::Worker).then(|| RpcReplyJournal::new(RpcReplyJournalOptions::default()));
    let primary = Rc::new(ParkedRpcCalls::default());
    let bulk = Rc::new(ParkedRpcCalls::default());
    let admission = Rc::default();
    let subscription = rust
        .on_session(Rc::new(move |session| {
            let link = weak.upgrade().expect("the test link is alive");
            let connection = ExecutorRpcConnection::new(
                link,
                Rc::clone(&session),
                RpcConnectionOptions {
                    parked: (role == LinkRole::Controller).then(|| ParkedRpcLanes {
                        primary: Rc::clone(&primary),
                        bulk: Rc::clone(&bulk),
                    }),
                    journal: journal.clone(),
                    admission: Rc::clone(&admission),
                    bulk_timing: BulkConnectionTiming {
                        redial_delays_ms: Some(vec![25]),
                        ..BulkConnectionTiming::default()
                    },
                    ..RpcConnectionOptions::default()
                },
            )?;
            let hold_primary = hold_primary.clone();
            let hold_bulk = hold_bulk.clone();
            let endpoint = connection.on_endpoint(Rc::new(move |rpc| {
                let hold_primary = hold_primary.clone();
                let hold_bulk = hold_bulk.clone();
                rpc.handle(Rc::new(move |frame, _, _, _| {
                    let hold_primary = hold_primary.clone();
                    let hold_bulk = hold_bulk.clone();
                    Box::pin(async move {
                        let input = frame.request.as_value();
                        if input["hold"] == true {
                            hold_primary.wait().await;
                        }
                        if input["holdBulk"] == true {
                            hold_bulk.wait().await;
                        }
                        Ok(Some(Opaque::from_value(
                            json!({"peer": role.as_str(), "input": input}),
                        )))
                    })
                }));
                Ok(())
            }))?;
            connection.retain_subscription(endpoint);
            let send = send.clone();
            tokio::task::spawn_local(async move {
                session.ready().await.expect("the native session attaches");
                if role == LinkRole::Controller {
                    connection
                        .primary
                        .reconcile_parked()
                        .await
                        .expect("the controller reconciles");
                }
                connection.activate().expect("the generation activates");
                let _ = send.send(connection);
            });
            Ok(())
        }))
        .unwrap();
    (subscription, recv)
}

async fn next_connection(
    recv: &mut UnboundedReceiver<Rc<ExecutorRpcConnection>>,
) -> Rc<ExecutorRpcConnection> {
    tokio::time::timeout(DEADLINE, recv.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn exchange(controller_dials: bool) {
    let controller = link(LinkRole::Controller);
    let worker = link(LinkRole::Worker);
    let hold_primary = Rc::new(Hold::default());
    let hold_bulk = Rc::new(Hold::default());
    let (_controller_install, mut controller_sessions) =
        install(&controller, Rc::default(), Rc::default());
    let (_worker_install, mut worker_sessions) =
        install(&worker, hold_primary.clone(), hold_bulk.clone());

    let (listener, dialer) = if controller_dials {
        (&worker, &controller)
    } else {
        (&controller, &worker)
    };
    let address = listener.listen(0, "0.0.0.0", None).await.unwrap();
    dialer.dial(&address).unwrap();

    let ctl = next_connection(&mut controller_sessions).await;
    let peer = next_connection(&mut worker_sessions).await;
    let session = &ctl.primary.transport;
    let remote = &peer.primary.transport;
    assert_eq!(session.id, remote.id);
    assert_eq!(session.executor_id, EXECUTOR_ID);
    assert_eq!(remote.executor_id, EXECUTOR_ID);
    assert_eq!(session.peer_runtime_id, "synthetic-worker");
    assert_eq!(remote.peer_runtime_id, "synthetic-controller");

    let bulk = ctl.bulk.wait(None, None).await.unwrap();
    let peer_bulk = peer.bulk.wait(None, None).await.unwrap();
    assert_eq!(bulk.transport.lane, RpcLane::Bulk);
    assert_eq!(bulk.transport.id, peer_bulk.transport.id);
    assert_eq!(bulk.transport.primary_session_id, session.id);
    assert!(ctl.owns(&bulk));

    for (rpc, role) in [(&ctl.primary, "worker"), (&peer.primary, "controller")] {
        let input = json!({ "synthetic": "ordered through the Noise socket" });
        let result = rpc
            .call(
                "",
                RpcMethod::ProjectsInspect,
                Opaque::from_value(input.clone()),
                RpcCallOptions::default(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.as_value(), &json!({ "peer": role, "input": input }));
    }
    for (rpc, role) in [(&bulk, "worker"), (&peer_bulk, "controller")] {
        let input = json!({ "bytes": role.repeat(200_000) });
        let result = rpc
            .call(
                "",
                RpcMethod::FilesList,
                Opaque::from_value(input.clone()),
                RpcCallOptions::default(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.as_value(), &json!({ "peer": role, "input": input }));
    }

    let request = json!({"hold": true});
    let primary_reply = ctl.primary.call(
        "",
        RpcMethod::ProjectsInspect,
        Opaque::from_value(request.clone()),
        RpcCallOptions::default(),
    );
    hold_primary.received.notified().await;
    let bulk_request = json!({"projectPath":"/synthetic", "holdBulk":true});
    let bulk_reply = bulk.call(
        "",
        RpcMethod::FilesList,
        Opaque::from_value(bulk_request.clone()),
        RpcCallOptions::default(),
    );
    hold_bulk.received.notified().await;
    bulk.transport.close(None);
    let replacement_bulk = ctl.bulk.wait(None, None).await.unwrap();
    assert_ne!(replacement_bulk.transport.id, bulk.transport.id);
    assert_eq!(replacement_bulk.transport.primary_session_id, session.id);
    assert!(ctl.primary.active());

    hold_bulk.release.notify_one();
    assert_eq!(
        bulk_reply.await.unwrap().unwrap().as_value(),
        &json!({"peer":"worker","input":bulk_request})
    );
    assert_eq!(hold_bulk.calls.get(), 1);

    session.close(None);
    assert!(!replacement_bulk.transport.connected());
    let replacement = next_connection(&mut controller_sessions).await;
    assert_ne!(replacement.primary.transport.id, session.id);
    assert_eq!(
        replacement.primary.transport.peer_runtime_id,
        session.peer_runtime_id
    );
    hold_primary.release.notify_one();
    assert_eq!(
        primary_reply.await.unwrap().unwrap().as_value(),
        &json!({"peer":"worker","input":request})
    );
    assert_eq!(hold_primary.calls.get(), 1);

    controller.dispose().await;
    worker.dispose().await;
}

#[tokio::test]
async fn native_transport_recovers_journaled_calls_in_both_dial_directions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for controller_dials in [true, false] {
                tokio::time::timeout(DEADLINE, exchange(controller_dials))
                    .await
                    .unwrap();
            }
        })
        .await;
}
