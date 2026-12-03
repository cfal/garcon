//! Native counterparts to server/legacy/server/remote/__tests__/fork-instance.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use futures::{StreamExt, poll, stream};
use garcon_base::{
    errors::abort_error, executor_disconnect::as_agent_call_error, subscription::Subscription,
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream},
    producer::AgentEstablishedSession,
    resources::{AgentInstanceCallOptions, AgentResourceScope, ExecutorResult},
};
use remote_faults::{Fixture, assert_unknown, chat, in_both_directions_with_restarts, session};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct ForkWorker {
    forks: Cell<usize>,
    discards: Cell<usize>,
    imports: Cell<usize>,
    entered: Cell<Option<oneshot::Sender<()>>>,
}

impl ForkWorker {
    fn install(_: AgentResourceScope, integration: &mut AgentIntegration) -> Rc<Self> {
        let worker = Rc::new(Self::default());
        integration.forking = Some(worker.clone());
        integration.native_history_import = Some(worker.clone());
        worker
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for ForkWorker {
    async fn fork(
        &self,
        _: AgentNativeForkRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        self.forks.set(self.forks.get() + 1);
        Ok(AgentNativeForkOutcome::Materialized { session: session() })
    }
    async fn discard(
        &self,
        session: AgentEstablishedSession,
        _: CancellationToken,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        assert_eq!(session, remote_faults::session());
        self.discards.set(self.discards.get() + 1);
        Ok(())
    }
}

impl AgentHistoryImport for ForkWorker {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        self.imports.set(self.imports.get() + 1);
        let entered = self.entered.take();
        stream::once(async move {
            if let Some(entered) = entered {
                entered.send(()).unwrap();
                request.signal.cancelled().await;
                Err(abort_error())
            } else {
                Ok(vec![])
            }
        })
        .boxed_local()
    }
}

fn fork_request(fixture: &Fixture) -> AgentNativeForkRequest {
    let source = chat(&fixture.project);
    AgentNativeForkRequest {
        chat_id: "1783725911000000".into(),
        model: source.model.clone(),
        settings: source.settings.clone(),
        project_path: source.project_path.clone(),
        source,
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        endpoint: None,
        signal: CancellationToken::new(),
        provider_meta: None,
    }
}

async fn disconnect_without_redial(fixture: &Fixture) {
    let (send, mut acquire) = mpsc::unbounded_channel();
    let _sub = Subscription::new(
        fixture
            .client
            .on_availability_changed(Rc::new(move |state| {
                send.send(state).unwrap();
            })),
    );
    fixture.stop_worker_for_restart().await;
    assert_eq!(
        acquire.recv().await.unwrap(),
        ExecutorAvailability::Reconnecting
    );
}

fn stale(error: &(dyn std::error::Error + 'static)) {
    let error = as_agent_call_error(error).unwrap();
    assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
    assert_eq!(error.code, AgentIntegrationErrorCode::STALE_RESOURCE);
}

remote_fault_test! {
async fn fork_cleanup_after_a_lost_seed_import_stays_on_the_original_instance() {
    for restart in [false, true] {
        in_both_directions_with_restarts(ForkWorker::install, async |fixture, native| {
            let integration = fixture.integration().await;
            let forking = integration.forking.as_ref().unwrap();
            let history = integration.native_history_import.as_ref().unwrap();
            let options = Some(AgentInstanceCallOptions {
                expected_scope: integration.producers.scope().unwrap(),
            });
            let request = fork_request(fixture);
            let AgentNativeForkOutcome::Materialized { session } = forking
                .fork(request.clone(), options.clone())
                .await
                .unwrap()
            else {
                panic!("expected a materialized native session");
            };
            let mut chat = request.source.clone();
            chat.chat_id = request.chat_id;
            chat.agent_session_id = Some(session.agent_session_id.clone());
            let request = AgentHistoryImportRequest {
                chat,
                signal: CancellationToken::new(),
            };
            let (entered, wait) = oneshot::channel();
            native.entered.set(Some(entered));
            let mut next_sent = fixture.from_controller.observe("request", "history.next");
            let mut source = history.load(request.clone(), options.clone());
            let mut reading = Box::pin(source.next());
            tokio::select! {
                early = &mut reading => panic!("seed import settled before bulk loss: {early:?}"),
                () = async { wait.await.unwrap(); next_sent.recv().await.unwrap(); } => {}
            }
            fixture.controller.bulk().unwrap().close(None);
            assert_unknown(reading.await.unwrap().unwrap_err().as_ref());
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
            let old = fixture.controller.current().unwrap();
            if restart {
                disconnect_without_redial(fixture).await;
                let mut next = None;
                let replacement = fixture
                    .start_replacement_worker(|scope, integration| {
                        next = Some(ForkWorker::install(scope, integration));
                    })
                    .await;
                fixture.ready_after(Some(&old.id)).await;
                let error = forking
                    .discard(session, CancellationToken::new(), options.clone())
                    .await
                    .unwrap_err();
                stale(error.as_ref());
                let error = history
                    .load(request, options)
                    .next()
                    .await
                    .unwrap()
                    .unwrap_err();
                stale(error.as_ref());
                let next = next.unwrap();
                assert_eq!(next.discards.get(), 0);
                assert_eq!(next.imports.get(), 0);
                assert_eq!(native.discards.get(), 0);
                replacement.dispose().await;
            } else {
                old.close(None);
                fixture.ready_after(Some(&old.id)).await;
                forking
                    .discard(session, CancellationToken::new(), options)
                    .await
                    .unwrap();
                assert_eq!(native.discards.get(), 1);
            }
            assert_eq!(native.forks.get(), 1);
        })
        .await;
    }
}
}

remote_fault_test! {
async fn fork_admission_rejects_foreign_executor_integration_or_instance() {
    in_both_directions_with_restarts(ForkWorker::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let forking = integration.forking.as_ref().unwrap();
        let scope = integration.producers.scope().unwrap();
        for index in 0..3 {
            let mut expected_scope = scope.clone();
            let field = match index {
                0 => &mut expected_scope.executor_id,
                1 => &mut expected_scope.integration_id,
                _ => &mut expected_scope.instance_id,
            };
            *field = "synthetic-foreign-scope".into();
            let error = forking
                .fork(
                    fork_request(fixture),
                    Some(AgentInstanceCallOptions { expected_scope }),
                )
                .await
                .unwrap_err();
            stale(error.as_ref());
        }
        let old = fixture.controller.current().unwrap();
        disconnect_without_redial(fixture).await;
        let mut fork = Box::pin(forking.fork(
            fork_request(fixture),
            Some(AgentInstanceCallOptions {
                expected_scope: scope,
            }),
        ));
        assert!(poll!(&mut fork).is_pending());
        let mut next = None;
        let replacement = fixture
            .start_replacement_worker(|scope, integration| {
                next = Some(ForkWorker::install(scope, integration));
            })
            .await;
        fixture.ready_after(Some(&old.id)).await;
        let error = fork.await.unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::NotDispatched
        );
        assert_eq!(native.forks.get(), 0);
        assert_eq!(next.unwrap().forks.get(), 0);
        replacement.dispose().await;
    })
    .await;
}
}
