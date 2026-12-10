//! Tests that execution handles fence runs even when a provider reuses its
//! session ID.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_agents_common::execution::{
    producer_adapter::{AgentProducerAdapter, create_agent_producer_adapter},
    runtime_events::{
        AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimePublisher, AgentRuntimeResumeRequest,
        AgentRuntimeStartRequest, ProviderRunOutcome,
    },
};
use garcon_base::{
    executor_disconnect::as_agent_call_error, log::create_agent_logger, subscription::Subscription,
};
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatMessage,
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode,
    execution::AgentRunningSession,
    execution_v5::{AgentExecutionContextV5, AgentExecutionV5},
    producer::{
        AgentEstablishedSession, AgentProducerBindRequest, AgentProducerEvent,
        AgentProducerNotificationEvent, AgentProducers, AgentRunOutcome,
    },
    resources::{AgentProducerBindingKind, AgentResourceRef, AgentResourceScope, ExecutorResult},
};
use remote_faults::{
    AGENT, assistant_row, chat, in_both_directions_with_provider, resume, session, start,
};
use tokio::task::LocalSet;

#[derive(Default)]
struct Native {
    publications: RefCell<Vec<AgentRuntimePublisher>>,
    aborts: Cell<usize>,
}

impl Native {
    fn adapter(self: &Rc<Self>, scope: AgentResourceScope) -> Rc<AgentProducerAdapter> {
        create_agent_producer_adapter(
            self.clone(),
            create_agent_logger("remote-lifecycle-test"),
            scope,
            Rc::new(|| uuid::Uuid::new_v4().to_string()),
        )
    }
    fn end(&self, index: usize, run_id: &str) {
        self.publications.borrow()[index](AgentRuntimeEvent::RunEnded {
            run_id: run_id.into(),
            outcome: ProviderRunOutcome::Finished {
                final_response: None,
            },
            working_directory: None,
        });
    }
    fn row(&self, index: usize, text: &str) {
        self.publications.borrow()[index](AgentRuntimeEvent::Rows {
            rows: vec![assistant_row(text)],
        });
    }
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for Native {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        self.publications.borrow_mut().push(publish);
        request.context.admission.mark_started().await?;
        Ok(session())
    }
    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        assert_eq!(request.agent_session_id, session().agent_session_id);
        self.publications.borrow_mut().push(publish);
        request.context.admission.mark_started().await?;
        Ok(())
    }
    async fn abort(&self, session_id: &str) -> ExecutorResult<bool> {
        assert_eq!(session_id, session().agent_session_id);
        self.aborts.set(self.aborts.get() + 1);
        Ok(true)
    }
    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        Vec::new()
    }
}

async fn verify(
    execution: &dyn AgentExecutionV5,
    producers: &dyn AgentProducers,
    native: &Native,
    project: &str,
) {
    producers.install_fixture_consumer();
    let binding = AgentResourceRef {
        scope: producers.scope().unwrap(),
        kind: AgentProducerBindingKind::Producer,
        id: "synthetic-binding".into(),
    };
    let chat = chat(project);
    producers
        .bind(
            AgentProducerBindRequest {
                binding: binding.clone(),
                chat_id: chat.chat_id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    let mut ctx = AgentExecutionContextV5 {
        chat_id: chat.chat_id,
        project_path: chat.project_path,
        model: chat.model,
        settings: chat.settings,
        producer_binding: binding.clone(),
        run_id: "first".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        endpoint: None,
        submission: None,
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let delivered = events.clone();
    let _sub = Subscription::new(producers.subscribe(Rc::new(move |note| {
        delivered.borrow_mut().push(note);
        Ok(())
    })));
    let first = execution.start(start(ctx.clone()), None).await.unwrap();
    ctx.run_id = "second".into();
    let second = execution.resume(resume(ctx), None).await.unwrap();
    assert_ne!(first, second);
    let error = execution.abort(first, None).await.unwrap_err();
    assert_eq!(
        as_agent_call_error(error.as_ref()).unwrap().code,
        AgentIntegrationErrorCode::STALE_RESOURCE
    );
    assert_eq!(native.aborts.get(), 0);
    native.end(0, "first");
    native.row(0, "late first-run output");
    execution.running_sessions(None).await.unwrap();
    {
        let events = events.borrow();
        let ended: Vec<_> = events
            .iter()
            .filter_map(|note| match &note.event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    run_id,
                    outcome,
                    ..
                }) => Some((run_id.as_str(), outcome)),
                _ => None,
            })
            .collect();
        assert_eq!(
            ended,
            [(
                "first",
                &AgentRunOutcome::Finished {
                    final_response: None
                }
            )]
        );
        let rows: Vec<_> = events
            .iter()
            .filter_map(|note| match &note.event {
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { rows }) => {
                    assert_eq!(note.binding, binding);
                    let ChatMessage::Assistant(message) = &rows[0].message else {
                        panic!("expected assistant row");
                    };
                    Some(message.content.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(rows, ["late first-run output"]);
    }
    assert!(execution.abort(second.clone(), None).await.unwrap());
    assert_eq!(native.aborts.get(), 1);
    native.end(1, "second");
    execution.running_sessions(None).await.unwrap();
    let error = execution.abort(second, None).await.unwrap_err();
    assert_eq!(
        as_agent_call_error(error.as_ref()).unwrap().code,
        AgentIntegrationErrorCode::STALE_RESOURCE
    );
    assert_eq!(native.aborts.get(), 1);
    producers.close(binding, None).await.unwrap();
    let before = events.borrow().len();
    native.row(0, "closed binding output");
    execution.running_sessions(None).await.unwrap();
    assert_eq!(events.borrow().len(), before);
}

remote_fault_test! {
async fn handles_fence_runs_even_when_the_provider_reuses_its_session_id() {
    LocalSet::new()
        .run_until(async {
            let native = Rc::new(Native::default());
            let adapter = native.adapter(AgentResourceScope {
                executor_id: "local".into(),
                integration_id: AGENT.into(),
                instance_id: "synthetic".into(),
            });
            verify(
                adapter.as_ref(),
                adapter.as_ref(),
                &native,
                "/synthetic-project",
            )
            .await;
        })
        .await;
    in_both_directions_with_provider(
        |scope, integration| {
            let native = Rc::new(Native::default());
            let adapter = native.adapter(scope);
            integration.execution = adapter.clone();
            integration.producers = adapter.clone();
            integration.permissions = adapter;
            native
        },
        async |fixture, native| {
            let integration = fixture.integration().await;
            verify(
                integration.execution.as_ref(),
                integration.producers.as_ref(),
                &native,
                &fixture.project,
            )
            .await;
        },
    )
    .await;
}
}
