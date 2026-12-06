use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

use async_trait::async_trait;
use garcon_agents_common::execution::{
    producer_adapter::create_agent_producer_adapter,
    runtime_events::{
        AgentRuntimeExecution, AgentRuntimePublisher, AgentRuntimeResumeRequest,
        AgentRuntimeStartRequest, ProviderRunOutcome, RuntimePermissionResponse,
    },
};
use garcon_contract::{
    agents::AgentModelOption,
    chat_command_contracts::PermissionDecisionPayload,
    garcon_agent_result::{
        AgentChildAdmissionOutcome, AgentChildOutcome, AgentChildOutcomeNoticeDetail,
        parse_garcon_agent_result,
    },
};
use garcon_interface::{
    execution::AgentRunningSession,
    producer::{
        AgentEstablishedSession, AgentProviderPermissionLifecycle, AgentRequestedPermission,
    },
    resources::ExecutorResult,
    services::{AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot},
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::*;
use crate::support::remote_faults::Frames;

pub(super) const RELEASE: u8 = b'R';
pub(super) const SOURCE: &str = "GARCON_CALLBACK_PEER_SOURCE ";
pub(super) const CHILD: &str = "GARCON_CALLBACK_PEER_CHILD ";
pub(super) const OCCURRENCE: &str = "synthetic-permission";
// The fixture observes the child's real Stop separately, without subscribing to its terminal result.
pub(super) const START: &str = r#"<garcon-start-agent ref="task" async="true" agent="fixture" model="fixture" title="Synthetic task">Synthetic task.</garcon-start-agent>"#;
pub(super) const NEXT: &str = "Synthetic row immediately after the embedded start command";

pub(super) async fn run() {
    let (release, mut released) = oneshot::channel();
    let (starts, mut started) = mpsc::unbounded_channel();
    let (aborts, mut aborted) = mpsc::unbounded_channel();
    let runtime = Rc::new(Runtime {
        starts,
        aborts,
        active: RefCell::default(),
        runs: RefCell::default(),
        admission_reply_received: Cell::default(),
    });
    let Peer {
        id,
        wire,
        worker,
        mut eof,
    } = bootstrap(Some(release), |host| {
        let adapter = create_agent_producer_adapter(
            runtime.clone(),
            host.logger.clone(),
            host.scope.clone(),
            Rc::new(|| uuid::Uuid::new_v4().to_string()),
        );
        let mut integration = Rc::new(Provider::new(host)).integration();
        integration.execution = adapter.clone();
        integration.producers = adapter.clone();
        integration.permissions = adapter;
        integration.catalog = runtime;
        integration
    })
    .await;
    let mut launches = wire.observe("producer", "started");
    let mut rows = wire.observe("producer", "rows");
    announce(READY);

    let scenario = async {
        let source = started.recv().await.unwrap();
        let parent = source.binding(&id, &mut launches).await;
        let (decision, mut allowed) = oneshot::channel();
        source.request_permission(decision);
        assert_eq!(
            released.try_recv(),
            Err(oneshot::error::TryRecvError::Empty),
            "release arrived before the source binding was ready"
        );
        source.announce(SOURCE, &id, &parent);
        released
            .await
            .expect("stdin closed before the rows were released");
        for content in [START, NEXT] {
            (source.publish)(AgentRuntimeEvent::Rows {
                rows: vec![assistant_row(content)],
            });
            let frame = rows.recv().await.unwrap();
            assert_eq!(frame.session.id, parent.session);
            assert_eq!(frame.body["notification"]["binding"], parent.wire);
            assert_eq!(
                frame.body["notification"]["event"]["rows"][0]["message"]["content"],
                content
            );
        }

        let child = started.recv().await.unwrap();
        let binding = child.binding(&id, &mut launches).await;
        assert_ne!(child.chat, source.chat);
        assert_ne!(child.run, source.run);
        assert_ne!(binding.wire["id"], parent.wire["id"]);
        assert_eq!(binding.session, parent.session);
        assert_eq!(allowed.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert!(matches!(
            aborted.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        child.announce(CHILD, &id, &binding);
        assert!(
            allowed.await.unwrap(),
            "the fixture permission must be allowed"
        );
        assert_eq!(aborted.recv().await.as_deref(), Some(source.run.as_str()));
        assert_eq!(aborted.recv().await.as_deref(), Some(child.run.as_str()));
        assert!(
            started.try_recv().is_err(),
            "unexpected third native launch"
        );
        assert!(
            aborted.try_recv().is_err(),
            "unexpected duplicate native abort"
        );
    };
    let (finished, pipe) = tokio::select! {
        biased;
        () = scenario => (true, eof.await),
        result = &mut eof => (false, result),
    };
    timeout(SHUTDOWN, worker.dispose()).await.unwrap();
    pipe.unwrap().unwrap();
    assert!(
        finished,
        "EOF before the held callbacks and real Stops completed"
    );
}

struct Binding {
    wire: Value,
    session: String,
}

struct Started {
    chat: String,
    run: String,
    publish: AgentRuntimePublisher,
}

impl Started {
    async fn binding(&self, executor: &str, launches: &mut Frames) -> Binding {
        let frame = launches.recv().await.unwrap();
        let launch = &frame.body["notification"];
        let binding = &launch["binding"];
        assert_eq!(frame.session.executor_id, executor);
        assert_eq!(binding["executorId"], executor);
        assert_eq!(binding["integrationId"], AGENT);
        assert_eq!(binding["kind"], "producer");
        assert_eq!(launch["event"]["runId"], self.run);
        Binding {
            wire: binding.clone(),
            session: frame.session.id.clone(),
        }
    }

    fn announce(&self, phase: &str, executor: &str, binding: &Binding) {
        let id = binding.wire["id"].as_str().unwrap();
        announce(&format!(
            "{phase}{executor} {} {id} {}",
            self.chat, self.run
        ));
    }

    fn request_permission(&self, answer: oneshot::Sender<bool>) {
        let request = serde_json::from_value::<AgentRequestedPermission>(json!({
            "kind":"requested", "permissionOccurrenceId":OCCURRENCE,
            "requestedTool":{"type":"bash-tool-use","timestamp":"2026-01-01T00:00:00.000Z",
                "toolId":"synthetic-tool","command":"pwd"},
            "options":[]
        }))
        .unwrap();
        (self.publish)(AgentRuntimeEvent::Permission {
            run_id: self.run.clone(),
            lifecycle: AgentProviderPermissionLifecycle::Requested(request),
            decision: Some(Rc::new(Decision(RefCell::new(Some(answer))))),
        });
    }
}

struct Decision(RefCell<Option<oneshot::Sender<bool>>>);

#[async_trait(?Send)]
impl RuntimePermissionResponse for Decision {
    fn permission_occurrence_id(&self) -> &str {
        OCCURRENCE
    }

    async fn respond(&self, decision: PermissionDecisionPayload) -> ExecutorResult<()> {
        self.0
            .borrow_mut()
            .take()
            .ok_or("duplicate fixture permission decision")?
            .send(decision.allow)
            .map_err(|_| "fixture permission receiver closed")?;
        Ok(())
    }
}

struct Runtime {
    starts: mpsc::UnboundedSender<Started>,
    aborts: mpsc::UnboundedSender<String>,
    active: RefCell<HashSet<String>>,
    runs: RefCell<Vec<(String, String)>>,
    admission_reply_received: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for Runtime {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        let context = request.context;
        context.admission.mark_started().await?;
        let run = context.run_id;
        self.runs
            .borrow_mut()
            .push((context.chat_id.clone(), run.clone()));
        assert!(self.active.borrow_mut().insert(run.clone()));
        self.starts
            .send(Started {
                chat: context.chat_id,
                run: run.clone(),
                publish,
            })
            .map_err(|_| "fixture startup receiver closed")?;
        Ok(AgentEstablishedSession {
            agent_session_id: run,
            native_session: None,
            native_seed_receipt: None,
        })
    }

    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        // A queued admission reply can drain after the source Stop. It is not either measured turn.
        let Some(AgentChildOutcomeNoticeDetail::AgentStartOutcome(result)) =
            parse_garcon_agent_result(&request.prompt)
        else {
            return Err("unexpected continuation in the held callback fixture".into());
        };
        {
            let runs = self.runs.borrow();
            let [(source, session), (child, _)] = runs.as_slice() else {
                return Err("admission reply before both fixture starts".into());
            };
            if request.context.chat_id != *source
                || request.agent_session_id != *session
                || request.context.run_id == *session
                || !result.request.asynchronous
                || result.request.reference != "task"
                || !matches!(result.outcome,
                    AgentChildOutcome::Admission(AgentChildAdmissionOutcome::Accepted { chat_id })
                    if chat_id == *child)
                || self.admission_reply_received.replace(true)
            {
                return Err("unexpected child admission reply in the held callback fixture".into());
            }
        }
        request.context.admission.mark_started().await?;
        publish(AgentRuntimeEvent::RunEnded {
            run_id: request.context.run_id,
            outcome: ProviderRunOutcome::Finished {
                final_response: None,
            },
            working_directory: None,
        });
        Ok(())
    }

    async fn abort(&self, session: &str) -> ExecutorResult<bool> {
        if !self.active.borrow_mut().remove(session) {
            return Ok(false);
        }
        self.aborts
            .send(session.to_owned())
            .map_err(|_| "fixture abort receiver closed")?;
        Ok(true)
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        Vec::new()
    }
}

#[async_trait(?Send)]
impl AgentCatalog for Runtime {
    async fn snapshot(&self, _: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        let model: AgentModelOption = serde_json::from_value(json!({
            "value": "fixture", "label": "Fixture", "thinkingModes": ["none"]
        }))?;
        Ok(AgentCatalogSnapshot {
            models: vec![model],
            default_model: "fixture".into(),
            requires_strict_model_discovery: false,
            generation: None,
        })
    }
}
