use super::super::super::{
    launch::{
        LaunchContext, LaunchRequest, ProjectLookupError, WorkspaceLaunchAdmission, plan_launch,
    },
    preview::LiteralAgent,
    test_support::FakeLaunchContext,
};
use super::*;
use garcon_contract::{settings::RemoteExecutionDefaults, workflows::WorkflowBudget};

const REMOTE: &str = "remote-a";
const MIXED: &str = r#"
choose = user_decision(name="choose", prompt="Continue?", choices=[{"id": "yes"}, {"id": "no"}])
producer = agent(name="producer", executor_id="remote-a", prompt="Find.", signals={"finding": {"claim": "text"}})
writer = agent(name="writer", prompt="Draft.")
async def run(wf, inputs):
    answer = await wf.ask(choose, {})
    if answer["choice"] == "yes":
        return (await wf.run(writer, {}))["text"]
    return await wf.collect_signals(producer, "finding", {})

workflow(name="Mixed", run=run)
"#;

struct MixedContext {
    local: FakeLaunchContext,
    script_down: Cell<bool>,
    disconnected: Cell<bool>,
    lookup_failed: Cell<bool>,
}

#[async_trait(?Send)]
impl LaunchContext for MixedContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults {
        self.local.execution_defaults()
    }
    fn generation(&self) -> AdmissionGeneration {
        self.local.generation()
    }
    fn executor_ready(&self, id: &str) -> bool {
        id == EXECUTOR || (id == REMOTE && !self.disconnected.get())
    }
    fn script_ready(&self, id: &str) -> bool {
        self.executor_ready(id) && !self.script_down.get()
    }
    fn literal_agent(&self, id: &str) -> Result<LiteralAgent, String> {
        self.local.literal_agent(id)
    }
    fn literal_commands(&self, id: &str, agent: &str) -> Option<Vec<String>> {
        self.local.literal_commands(id, agent)
    }
    async fn catalog(&self, id: &str, agent: &str) -> Option<serde_json::Value> {
        if !self.executor_ready(id) {
            return None;
        }
        self.local.catalog(EXECUTOR, agent).await
    }
    async fn project_key(
        &self,
        id: &str,
        requested: &str,
        _: Duration,
    ) -> Result<String, ProjectLookupError> {
        if id == REMOTE && (self.disconnected.get() || self.lookup_failed.get()) {
            return Err(ProjectLookupError::ExecutorUnavailable(
                "Synthetic disconnect".into(),
            ));
        }
        Ok(requested.to_owned())
    }
}

#[test]
fn a_script_outage_withholds_the_preview_digest_until_recovery() {
    on_local(async {
        let harness = Harness::open().await;
        let context = MixedContext {
            local: FakeLaunchContext::new(),
            script_down: Cell::new(true),
            disconnected: Cell::new(false),
            lookup_failed: Cell::new(false),
        };
        let snapshot = harness.start_request(MIXED, 1).snapshot;
        let budget = WorkflowBudget { max_launches: 1 };
        let request = LaunchRequest {
            program: &snapshot.program,
            semantics: WorkflowSemanticsVersion::Monty,
            bundle_digest: &snapshot.bundle_digest,
            inputs_digest: &snapshot.inputs_digest,
            target: &snapshot.target,
            inputs: &snapshot.inputs,
            budget: &budget,
        };
        for down in [true, false] {
            context.script_down.set(down);
            let plan = plan_launch(&context, &request).await.unwrap();
            let response = plan.response(
                plan.preview_digest(&budget),
                &snapshot.bundle_digest,
                &budget,
            );
            assert_eq!(response.preview_digest.is_empty(), down);
            assert_eq!(
                response
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "workflow-script-unavailable"),
                down
            );
        }
        harness.close().await;
    });
}

#[test]
fn a_missing_producer_executor_defers_an_ordinary_sibling_until_the_whole_plan_can_be_verified() {
    on_local(async {
        for cached_offline in [true, false] {
            let mut harness = Harness::open().await;
            let context = Rc::new(MixedContext {
                local: FakeLaunchContext::new(),
                script_down: Cell::new(false),
                disconnected: Cell::new(false),
                lookup_failed: Cell::new(false),
            });
            harness.driver.drain().await;
            let deps = &harness.driver.deps;
            harness.driver = WorkflowDriver::new(DriverDeps {
                journal: deps.journal.clone(),
                clock: deps.clock.clone(),
                workspace: deps.workspace.clone(),
                managed: deps.managed.clone(),
                allocate_chat_id: deps.allocate_chat_id.clone(),
                new_id: deps.new_id.clone(),
                admission: Rc::new(WorkspaceLaunchAdmission {
                    launch: context.clone(),
                }),
            });
            let mut request = harness.start_request(MIXED, 1);
            let snapshot = &mut request.snapshot;
            let budget = WorkflowBudget { max_launches: 1 };
            let plan = plan_launch(
                context.as_ref(),
                &LaunchRequest {
                    program: &snapshot.program,
                    semantics: WorkflowSemanticsVersion::Monty,
                    bundle_digest: &snapshot.bundle_digest,
                    inputs_digest: &snapshot.inputs_digest,
                    target: &snapshot.target,
                    inputs: &snapshot.inputs,
                    budget: &budget,
                },
            )
            .await
            .unwrap();
            assert!(plan.is_launchable(), "{:?}", plan.preview.diagnostics);
            snapshot.targets = plan.targets();
            assert!(snapshot.targets.executors.contains(REMOTE));
            let digest = plan.preview_digest(&budget);
            snapshot.consent.preview_digest = digest.clone();
            harness.journal.start_run(request).await.unwrap();
            harness.driver.wake(RUN);
            let ops = harness
                .until_operations("decision", |ops| pending_decisions(ops).len() == 1)
                .await;
            context.disconnected.set(cached_offline);
            context.lookup_failed.set(true);
            harness
                .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
                .await;
            until("waiting for the approved executor", || {
                harness.driver.deferred.borrow().contains_key(RUN)
            })
            .await;
            let run = harness.run().await;
            assert_eq!(run.summary.status, RunStatus::Active);
            assert_eq!(run.summary.budget.launches_used, 0);
            assert!(run.terminal.is_none());
            assert!(harness.attempts().await.is_empty());
            assert_eq!(harness.managed.count(), 0);
            assert_eq!(
                harness
                    .driver
                    .deferred_diagnostic(RUN, run.summary.journal_version)
                    .unwrap()
                    .code,
                "workflow-executor-unavailable"
            );
            context.disconnected.set(false);
            context.lookup_failed.set(false);
            harness.until_dispatched(1).await;
            let dispatched = harness.managed.dispatched(0);
            assert_eq!(dispatched.executor_id.as_deref(), Some(EXECUTOR));
            harness.managed.succeed(&dispatched.turn, "Finished.");
            let run = harness
                .until_run("completion", |run| {
                    run.summary.status == RunStatus::Completed
                })
                .await;
            assert_eq!(run.snapshot.consent.preview_digest, digest);
            assert_eq!(run.summary.budget.launches_used, 1);
            assert_eq!(harness.managed.count(), 1);
            harness.close().await;
        }
    });
}
