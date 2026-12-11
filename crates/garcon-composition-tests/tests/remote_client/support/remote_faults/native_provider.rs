use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_agents_common::execution::{
    producer_adapter::create_agent_producer_adapter,
    runtime_events::{
        AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimePublisher, AgentRuntimeResumeRequest,
        AgentRuntimeStartRequest, ProviderRunOutcome,
    },
};
use garcon_interface::{
    execution::AgentRunningSession,
    host::AgentLogger,
    integration::AgentIntegration,
    producer::{AgentEstablishedSession, AgentProducedRow},
    resources::{AgentResourceScope, ExecutorResult},
};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::json;
use tokio::sync::oneshot;

#[derive(Default)]
pub(crate) struct NativeProvider {
    pub publishers: RefCell<Vec<AgentRuntimePublisher>>,
    pub aborts: Cell<usize>,
    pub last_aborted_session: RefCell<Option<String>>,
    pub start_pause: Cell<Option<StartPause>>,
    pub resume_pause: Cell<Option<ResumePause>>,
    pub resumes_started: Cell<usize>,
    pub running: RefCell<Vec<AgentRunningSession>>,
    pub ignore_start_cancellation: Cell<bool>,
}

pub(crate) struct StartPause {
    pub publish_session: bool,
    pub entered: oneshot::Sender<()>,
    pub release: oneshot::Receiver<()>,
}

pub(crate) struct ResumePause {
    pub entered: oneshot::Sender<()>,
    pub release: oneshot::Receiver<()>,
    pub observed_cancellation: oneshot::Sender<bool>,
}

struct Silent;
impl AgentLogger for Silent {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

impl NativeProvider {
    pub(crate) fn install(
        scope: AgentResourceScope,
        integration: &mut AgentIntegration,
    ) -> Rc<Self> {
        let provider = Rc::new(Self::default());
        let adapter = create_agent_producer_adapter(
            provider.clone(),
            Rc::new(Silent),
            scope,
            Rc::new(|| uuid::Uuid::new_v4().to_string()),
        );
        integration.execution = adapter.clone();
        integration.producers = adapter.clone();
        integration.permissions = adapter;
        provider
    }

    pub(crate) fn publish(&self, index: usize, event: AgentRuntimeEvent) {
        let publisher = self.publishers.borrow()[index].clone();
        publisher(event);
    }

    pub(crate) fn end(&self, index: usize, run_id: String) {
        self.publish(
            index,
            AgentRuntimeEvent::RunEnded {
                run_id,
                outcome: ProviderRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: None,
            },
        );
    }
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for NativeProvider {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        let id = self.publishers.borrow().len();
        self.publishers.borrow_mut().push(publish.clone());
        let result = AgentEstablishedSession {
            agent_session_id: format!("synthetic-session-{id}"),
            native_session: None,
            native_seed_receipt: None,
        };
        if let Some(pause) = self.start_pause.take() {
            if pause.publish_session {
                publish(AgentRuntimeEvent::Session {
                    session: result.clone(),
                });
            }
            pause.entered.send(()).unwrap();
            pause.release.await.unwrap();
            if request.context.admission.signal().is_cancelled() {
                return if self.ignore_start_cancellation.get() {
                    Ok(result)
                } else {
                    Err(garcon_base::errors::abort_error())
                };
            }
        }
        request.context.admission.mark_started().await?;
        Ok(result)
    }

    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        _: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        let pause = self.resume_pause.take().expect("unexpected resume");
        pause.entered.send(()).unwrap();
        pause.release.await.unwrap();
        let cancelled = request.context.admission.signal().is_cancelled();
        pause.observed_cancellation.send(cancelled).unwrap();
        if cancelled {
            return Err(garcon_base::errors::abort_error());
        }
        request.context.admission.mark_started().await?;
        self.resumes_started.update(|count| count + 1);
        Ok(())
    }

    async fn abort(&self, session: &str) -> ExecutorResult<bool> {
        self.last_aborted_session.replace(Some(session.to_owned()));
        self.aborts.set(self.aborts.get() + 1);
        Ok(true)
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.running.borrow().clone()
    }
}

pub(crate) fn assistant_row(content: &str) -> AgentProducedRow {
    serde_json::from_value(json!({
        "message": {"type":"assistant-message", "timestamp":"2026-01-01T00:00:00.000Z", "content":content}
    })).unwrap()
}
