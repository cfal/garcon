use std::{cell::Cell, cell::RefCell, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_interface::execution_runtime::{ExecutorAvailability, ExecutorInfo, ExecutorServices};
use garcon_js::json::Opaque;
use garcon_link::{
    message_session::SessionError,
    rpc::{ExecutorRpc, RpcResult},
    rpc_lane::RpcLane,
    rpc_protocol::RpcMethod,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    remote_client_wire_cases::pair,
    sessions::{RemoteSessionBacking, RemoteSessions},
};

pub(super) const EXECUTOR: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

pub(super) struct Call {
    pub lane: RpcLane,
    pub integration_id: String,
    pub method: RpcMethod,
    pub request: Value,
}

pub(super) type Answer =
    Rc<dyn Fn(&str, &Value, CancellationToken) -> LocalBoxFuture<'static, RpcResult>>;

pub(super) struct Worker {
    pub sessions: Rc<RemoteSessions>,
    pub calls: Rc<RefCell<Vec<Call>>>,
    links: Vec<Rc<ExecutorRpc>>,
}

impl Worker {
    pub(crate) fn new(answer: Answer) -> Self {
        Self::with_services(
            ExecutorServices {
                files: true,
                git: true,
                gh: true,
                terminals: true,
                directory_creation: true,
                browser: false,
                script_evaluation: true,
            },
            answer,
        )
    }

    pub(crate) fn with_services(services: ExecutorServices, answer: Answer) -> Self {
        let sessions = Rc::new(RemoteSessions::default());
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut links = Vec::new();
        for (lane, id) in [(RpcLane::Primary, "parent"), (RpcLane::Bulk, "bulk")] {
            let (client, worker) = pair(lane, id);
            sessions.set_backing(
                lane,
                Some(Rc::new(RemoteSessionBacking {
                    rpc: client.clone(),
                    info: Rc::new(ExecutorInfo {
                        executor_id: EXECUTOR.into(),
                        instance_id: "worker".into(),
                        project_base_path: "/fixture".into(),
                        integration_ids: Vec::new(),
                        services: services.clone(),
                    }),
                })),
            );
            let calls = calls.clone();
            let answer = answer.clone();
            worker.handle(Rc::new(move |call, signal, _, _| {
                let request = call.request.as_value().clone();
                calls.borrow_mut().push(Call {
                    lane,
                    integration_id: call.integration_id.clone(),
                    method: call.method,
                    request: request.clone(),
                });
                answer(call.method.as_str(), &request, signal)
            }));
            links.extend([client, worker]);
        }
        sessions.set_availability(ExecutorAvailability::Ready);
        Self {
            sessions,
            calls,
            links,
        }
    }

    pub(crate) fn methods(&self) -> Vec<(RpcLane, String)> {
        self.calls
            .borrow()
            .iter()
            .map(|call| (call.lane, call.method.to_string()))
            .collect()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        for link in &self.links {
            link.transport.close(None);
        }
    }
}

pub(super) fn scoped(mut value: Value) -> Value {
    value["executorId"] = json!(EXECUTOR);
    value["instanceId"] = json!("worker");
    value
}

pub(super) fn reply(value: Value) -> Answer {
    Rc::new(move |_, _, _| {
        let value = value.clone();
        Box::pin(async move { Ok(Some(Opaque::from_value(value))) })
    })
}

pub(super) fn hold(cancelled: Rc<Cell<bool>>) -> Answer {
    Rc::new(move |_, _, signal| {
        let cancelled = cancelled.clone();
        Box::pin(async move {
            signal.cancelled().await;
            cancelled.set(true);
            Ok(None)
        })
    })
}

pub(super) fn fail(error: SessionError) -> Answer {
    Rc::new(move |_, _, _| {
        let error = error.clone();
        Box::pin(async move { Err(error) })
    })
}
