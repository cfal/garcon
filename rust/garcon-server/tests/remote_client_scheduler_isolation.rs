//! Native counterpart to integration-tests/tests/server/executor-scheduler-isolation.test.ts.

#[path = "support/remote_faults/mod.rs"]
mod remote_faults;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    task::Poll,
};

use async_trait::async_trait;
use garcon_contract::{
    agents::AgentExecutionPolicy,
    executors::ExecutorId,
    preambles::PreambleId,
    project_resolution::ProjectResolution,
    scheduled_prompts::{NewChatScheduledPromptTarget, ScheduledPrompt, ScheduledPromptRunOutcome},
};
use garcon_execution::scheduled_prompts::{
    dispatcher::ScheduledPromptDispatchOutcome,
    run_log::ScheduledPromptRunLog,
    scheduler::{
        CronCallback, CronJob, CronRuntime, CronSchedule, ScheduledProjectInspector,
        ScheduledPromptChat, ScheduledPromptDispatch, ScheduledPromptScheduler,
        ScheduledPromptSchedulerDependencies, ScheduledPromptValidation,
    },
};
use garcon_interface::{
    execution_runtime::{ExecutionProjectInspectRequest, ExecutionProjectService},
    resources::ExecutorResult,
};
use garcon_js::{Clock, OptionalNullable, clock::ManualClock, date_parse::date_parse};
use garcon_runtime::projects::project_service::testing::observe_inspection;
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptStore, ScheduledPromptStoreOptions,
};
use remote_faults::{AGENT, in_both_directions};
use serde_json::json;
use tokio::sync::oneshot;

const DUE: &str = "2030-01-01T09:00:00.000Z";
const CHAT: &str = "1783725900000000";

#[derive(Default)]
struct Cron(RefCell<Vec<(CronSchedule, CronCallback)>>);

struct Job;

impl CronJob for Job {
    fn stop(&self) {}
}

impl CronRuntime for Cron {
    fn schedule(
        &self,
        time: CronSchedule,
        callback: CronCallback,
    ) -> ExecutorResult<Box<dyn CronJob>> {
        self.0.borrow_mut().push((time, callback));
        Ok(Box::new(Job))
    }
}

struct SchedulerPorts {
    projects: Rc<dyn ExecutionProjectService>,
    executor: String,
    sent: RefCell<Vec<String>>,
}

impl ScheduledPromptValidation for SchedulerPorts {
    fn get_chat(&self, _: &str) -> Option<ScheduledPromptChat> {
        None
    }
    fn has_agent(&self, _: &str, _: Option<&str>) -> bool {
        true
    }
    fn assert_executor_ready(&self, _: Option<&str>) -> ExecutorResult<()> {
        Ok(())
    }
    fn assert_execution_mode_selection_supported(
        &self,
        _: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<()> {
        Ok(())
    }
    fn chat_execution_policy(&self, _: &str) -> ExecutorResult<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn execution_policy(&self, _: &str, _: Option<&str>) -> ExecutorResult<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn validate_explicit_preamble_selection(
        &self,
        _: &str,
        _: &NewChatScheduledPromptTarget,
        _: &[PreambleId],
    ) -> ExecutorResult<()> {
        panic!("fixture uses default preambles")
    }
}

#[async_trait(?Send)]
impl ScheduledProjectInspector for SchedulerPorts {
    async fn inspect(
        &self,
        project_path: String,
        executor: OptionalNullable<ExecutorId>,
    ) -> ExecutorResult<ProjectResolution> {
        assert_eq!(executor.as_deref(), Some(self.executor.as_str()));
        Ok(self
            .projects
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path,
                    include_git_repository: None,
                },
                None,
            )
            .await?
            .resolution)
    }
}

#[async_trait(?Send)]
impl ScheduledPromptDispatch for SchedulerPorts {
    async fn dispatch(
        &self,
        prompt: &ScheduledPrompt,
        _: &str,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        self.sent.borrow_mut().push(prompt.id.clone());
        Ok(ScheduledPromptDispatchOutcome {
            outcome: ScheduledPromptRunOutcome::Sent,
            chat_id: CHAT.into(),
            message: "Synthetic acknowledgement".into(),
        })
    }
}

#[tokio::test]
async fn a_slow_remote_project_check_does_not_delay_local_schedules_during_create_or_update() {
    in_both_directions(async |fixture| {
        let due = date_parse(DUE).unwrap();
        let projects = fixture.client.get_project_service(None).await.unwrap();
        for update in [false, true] {
            let workspace = tempfile::tempdir().unwrap();
            let root = workspace.path().to_str().unwrap();
            let clock = Rc::new(ManualClock::new(due - 30_000));
            let cron = Rc::new(Cron::default());
            let store = Rc::new(ScheduledPromptStore::new(root, ScheduledPromptStoreOptions::default(), clock.clone()));
            let ports = Rc::new(SchedulerPorts { projects: projects.clone(), executor: fixture.client.id().into(), sent: RefCell::default() });
            let scheduler = ScheduledPromptScheduler::new(ScheduledPromptSchedulerDependencies {
                store: store.clone(), run_log: ScheduledPromptRunLog::default(), dispatcher: ports.clone(),
                validation: ports.clone(), inspect_project: ports.clone(), cron: cron.clone(), clock: clock.clone(),
            });
            store.init().await.unwrap();
            let local = |id, at| serde_json::from_value(json!({
                "id":id, "enabled":true, "schedule":{"type":"once","nextRunAt":at},
                "target":{"type":"existing-chat","chatId":CHAT,"busyBehavior":"queue"},
                "prompt":"Synthetic scheduled prompt","createdAt":"2029-01-01T00:00:00.000Z",
                "updatedAt":"2029-01-01T00:00:00.000Z"
            })).unwrap();
            store.create(local("local-due", DUE), 0).await.unwrap();
            let editable = local("editable", "2030-01-02T09:00:00.000Z");
            store.create(editable.clone(), 1).await.unwrap();
            scheduler.start(clock.now_ms()).await.unwrap();
            let input = json!({
                "schedule":{"type":"once","runAtUtc":"2030-01-02T12:00:00.000Z"},
                "target":{"type":"new-chat","executorId":fixture.client.id(),"agentId":AGENT,
                    "projectPath":fixture.project,"model":"fixture","permissionMode":"default",
                    "thinkingMode":"none","apiProviderId":null,"modelEndpointId":null,"modelProtocol":null,
                    "agentSettingsById":{"fixture":{"ownerId":"fixture","schemaVersion":1,"values":{}}},
                    "tags":[],"preambleChoice":{"mode":"defaults"}},
                "prompt":"Synthetic remote prompt"
            });
            let (entered, inspection_started) = oneshot::channel();
            let (release, inspect) = oneshot::channel();
            let hold = Cell::new(Some((entered, inspect)));
            let expected_project = fixture.project.clone();
            let _inspection = observe_inspection(Rc::new(move |project, _| {
                assert_eq!(project, expected_project);
                let (entered, inspect) = hold.take().unwrap();
                Box::pin(async move {
                    entered.send(()).unwrap();
                    inspect.await.unwrap();
                    Ok(())
                })
            }));
            let save = async {
                if update {
                    scheduler.update("editable", 2, &input).await.map(|_| ())
                } else {
                    scheduler.create(2, &input).await.map(|_| ())
                }
            };
            let local_wins = async {
                inspection_started.await.unwrap();
                let (entered, started) = oneshot::channel();
                let refresh = tokio::task::spawn_local({
                    let scheduler = scheduler.clone();
                    async move {
                        let mut refresh = Box::pin(scheduler.snapshot_after_reconciliation());
                        let refreshing = futures::poll!(&mut refresh);
                        entered.send(()).unwrap();
                        match refreshing {
                            Poll::Pending => refresh.await,
                            Poll::Ready(result) => result,
                        }
                    }
                });
                started.await.unwrap();
                clock.set(due + 5_000);
                let fire = cron.0.borrow().iter().find(|(time, _)| *time == CronSchedule::UtcInstant(due)).unwrap().1.clone();
                fire().await;
                assert_eq!(ports.sent.borrow().as_slice(), ["local-due"]);
                clock.set(due + 65_000);
                release.send(()).unwrap();
                refresh.await.unwrap().unwrap();
            };
            let (save, ()) = tokio::join!(save, local_wins);
            assert_eq!(save.unwrap_err().downcast_ref::<ScheduledPromptDomainError>().unwrap().code, "SCHEDULED_PROMPT_REVISION_CONFLICT");
            let reopened = ScheduledPromptStore::new(root, ScheduledPromptStoreOptions::default(), clock);
            reopened.init().await.unwrap();
            assert_eq!(reopened.list(), [editable]);
            scheduler.stop();
        }
    }).await;
}
