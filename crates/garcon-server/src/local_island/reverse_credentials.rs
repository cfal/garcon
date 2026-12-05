use std::{future::Future, pin::Pin, rc::Rc, sync::Arc};

use garcon_base::{errors::abort_error, log::create_logger, panic_containment::contain_future};
use garcon_contract::executors::LOCAL_EXECUTOR_ID;
use garcon_executor::ExecutorIntegrationOptions;
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    host::{AgentResolveCredentialRequest, AgentResolvedCredential},
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::OwnedExecutorError;

#[derive(Debug)]
pub struct CredentialOrigin {
    integration_id: String,
}

impl CredentialOrigin {
    pub fn executor_id(&self) -> &'static str {
        LOCAL_EXECUTOR_ID
    }

    pub fn integration_id(&self) -> &str {
        &self.integration_id
    }
}

type CredentialResult = Result<Option<AgentResolvedCredential>, OwnedExecutorError>;
pub(super) type CredentialFuture = Pin<Box<dyn Future<Output = CredentialResult> + Send>>;

pub type CredentialResolver =
    Arc<dyn Fn(CredentialOrigin, AgentResolveCredentialRequest) -> CredentialFuture + Send + Sync>;

const REVERSE_CAPACITY: usize = 8;

struct CredentialCall {
    integration_id: String,
    request: AgentResolveCredentialRequest,
    reply: oneshot::Sender<CredentialResult>,
}

pub(super) struct ReverseSender(mpsc::Sender<CredentialCall>);
pub(super) struct ReverseReceiver(mpsc::Receiver<CredentialCall>);

pub(super) fn channel() -> (ReverseSender, ReverseReceiver) {
    let (send, receive) = mpsc::channel(REVERSE_CAPACITY);
    (ReverseSender(send), ReverseReceiver(receive))
}

impl ReverseSender {
    pub(super) fn integration_options(self, workspace_dir: String) -> ExecutorIntegrationOptions {
        ExecutorIntegrationOptions {
            workspace_dir,
            resolve_credential: Rc::new(move |request| {
                let sender = self.0.clone();
                Box::pin(async move {
                    let signal = request.signal.clone();
                    let (reply, result) = oneshot::channel();
                    let call = CredentialCall {
                        integration_id: request.agent_id,
                        request: AgentResolveCredentialRequest {
                            reference: request.reference,
                            signal: request.signal,
                        },
                        reply,
                    };
                    tokio::select! {
                        biased;
                        () = signal.cancelled() => return Err(abort_error()),
                        sent = sender.send(call) => sent.map_err(|_| no_owner().into_local())?,
                    }
                    tokio::select! {
                        biased;
                        () = signal.cancelled() => Err(abort_error()),
                        result = result => result.map_err(|_| lost_reply().into_local())?
                            .map_err(OwnedExecutorError::into_local),
                    }
                })
            }),
        }
    }
}

impl ReverseReceiver {
    pub(super) fn service(mut self, resolve: CredentialResolver) -> JoinHandle<()> {
        tokio::spawn(async move {
            // The controller resolver is synchronous and in-memory; revisit serial
            // servicing only if it performs I/O. The queue bounds admission, not time.
            while let Some(mut call) = self.0.recv().await {
                // This receiver belongs to one Local island. Only the host supplies the integration.
                let origin = CredentialOrigin {
                    integration_id: call.integration_id,
                };
                let signal = call.request.signal.clone();
                let result = tokio::select! {
                    biased;
                    () = call.reply.closed() => continue,
                    () = signal.cancelled() => Err(OwnedExecutorError::from_local(abort_error())),
                    result = contain_future("local_island.credential", async {
                        resolve(origin, call.request).await
                    }) => match result {
                        Ok(result) => result,
                        Err(report) => {
                            report.log(&create_logger("local-island"), "Local credential lookup failed");
                            Err(OwnedExecutorError::delivery(
                                AgentDeliveryOutcome::Unknown,
                                "Local credential lookup failed.",
                            ))
                        }
                    },
                };
                let _ = call.reply.send(result);
            }
        })
    }
}

fn no_owner() -> OwnedExecutorError {
    OwnedExecutorError::delivery(
        AgentDeliveryOutcome::NotDispatched,
        "Local credential owner is unavailable.",
    )
}

fn lost_reply() -> OwnedExecutorError {
    OwnedExecutorError::delivery(
        AgentDeliveryOutcome::Unknown,
        "Local credential owner stopped before replying.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::executor_disconnect::as_agent_call_error;
    use garcon_contract::agent_execution::{
        AgentCredentialReference, AgentCredentialReferenceKind,
    };
    use std::{future::pending, time::Duration};

    async fn request(send: &ReverseSender, revision: i64) -> oneshot::Receiver<CredentialResult> {
        let (reply, requested) = oneshot::channel();
        assert!(
            send.0
                .send(CredentialCall {
                    integration_id: "fixture".into(),
                    request: AgentResolveCredentialRequest {
                        reference: AgentCredentialReference {
                            kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                            api_provider_id: "fixture".into(),
                            endpoint_id: "endpoint".into(),
                            revision,
                        },
                        signal: Default::default(),
                    },
                    reply,
                })
                .await
                .is_ok()
        );
        requested
    }

    #[tokio::test]
    async fn a_panicking_lookup_only_fails_its_own_request() {
        let (send, receive) = channel();
        let servicing = receive.service(Arc::new(|origin, request| {
            assert_eq!(origin.executor_id(), LOCAL_EXECUTOR_ID);
            assert_eq!(origin.integration_id(), "fixture");
            assert_ne!(request.reference.revision, 1, "synthetic resolver panic");
            Box::pin(async {
                Ok(Some(AgentResolvedCredential {
                    kind: "api-key".into(),
                    value: "fixture-key".into(),
                }))
            })
        }));
        let first = request(&send, 1)
            .await
            .await
            .unwrap()
            .err()
            .unwrap()
            .into_local();
        let first = as_agent_call_error(first.as_ref()).unwrap();
        assert_eq!(first.outcome, AgentDeliveryOutcome::Unknown);
        assert_eq!(first.message, "Local credential lookup failed.");
        let second = request(&send, 2).await.await.unwrap().unwrap().unwrap();
        assert_eq!(second.value, "fixture-key");
        drop(send);
        servicing.await.unwrap();
    }

    #[tokio::test]
    async fn losing_the_island_waiter_does_not_leave_reverse_drain_waiting_on_a_read() {
        let (send, receive) = channel();
        let (entered, arrived) = oneshot::channel();
        let entered = std::sync::Mutex::new(Some(entered));
        let servicing = receive.service(Arc::new(move |_, _| {
            let entered = entered.lock().unwrap().take().unwrap();
            Box::pin(async move {
                entered.send(()).unwrap();
                pending().await
            })
        }));
        let requested = request(&send, 1).await;
        arrived.await.unwrap();
        drop(requested);
        drop(send);
        tokio::time::timeout(Duration::from_secs(2), servicing)
            .await
            .unwrap()
            .unwrap();
    }
}
