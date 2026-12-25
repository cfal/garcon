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
async def run(wf, inputs):
    answer = await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}, {"id": "no"}])
    if answer["choice"] == "yes":
        return (await wf.start_chat_blocking("Draft.", name="writer"))["text"]
    return await wf.collect_signals("Find.", name="producer", signal="finding", schema={"claim": "text"}, project=create_project_spec(executor_id="remote-a", project_path="/synthetic/project"))

workflow(name="Mixed", run=run)
"#;

struct MixedContext {
    local: FakeLaunchContext,
    script_down: Cell<bool>,
    remote_probes: Cell<usize>,
    local_checks: Cell<usize>,
    generation_checks: Cell<usize>,
    disconnected: Cell<bool>,
    local_down: Cell<bool>,
    lookup_failed: Cell<bool>,
    hold_remote: RefCell<Option<oneshot::Receiver<()>>>,
}

impl MixedContext {
    fn new() -> Self {
        Self {
            local: FakeLaunchContext::new(),
            script_down: Cell::new(false),
            remote_probes: Cell::new(0),
            local_checks: Cell::new(0),
            generation_checks: Cell::new(0),
            disconnected: Cell::new(false),
            local_down: Cell::new(false),
            lookup_failed: Cell::new(false),
            hold_remote: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl LaunchContext for MixedContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults {
        self.local.execution_defaults()
    }
    fn generation(&self) -> AdmissionGeneration {
        self.generation_checks.set(self.generation_checks.get() + 1);
        self.local.generation()
    }
    fn executor_ready(&self, id: &str) -> bool {
        if id == EXECUTOR {
            self.local_checks.set(self.local_checks.get() + 1);
            return !self.local_down.get();
        }
        id == REMOTE && !self.disconnected.get()
    }
    fn script_ready(&self, id: &str) -> bool {
        self.executor_ready(id) && !self.script_down.get()
    }
    async fn refresh_script_ready(&self, id: &str) -> bool {
        if id == REMOTE {
            self.remote_probes.set(self.remote_probes.get() + 1);
        }
        self.script_ready(id)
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
        if id == REMOTE
            && let Some(held) = self.hold_remote.take()
        {
            held.await.unwrap();
        }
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
            script_down: Cell::new(true),
            ..MixedContext::new()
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

pub(super) async fn start_with_admission(
    context: Rc<dyn LaunchContext>,
    source: &str,
    launches: u32,
    inputs: WorkflowData,
) -> (Harness, String) {
    let (harness, request) = prepare_with_admission(context, source, launches, inputs).await;
    let digest = request.snapshot.consent.preview_digest.clone();
    harness
        .journal
        .start_run(
            garcon_contract::workflows::WorkflowRunOrigin::Manual,
            request,
        )
        .await
        .unwrap();
    (harness, digest)
}

async fn install_admission(
    harness: &mut Harness,
    context: Rc<dyn LaunchContext>,
    sessions: super::super::SessionSlots,
) {
    harness.driver.drain().await;
    let deps = &harness.driver.deps;
    harness.driver = WorkflowDriver::new(DriverDeps {
        sessions,
        journal: deps.journal.clone(),
        clock: deps.clock.clone(),
        workspace: deps.workspace.clone(),
        managed: deps.managed.clone(),
        registry: deps.registry.clone(),
        allocate_chat_id: deps.allocate_chat_id.clone(),
        new_id: deps.new_id.clone(),
        admission: Rc::new(WorkspaceLaunchAdmission { launch: context }),
    });
}

async fn prepare_with_admission(
    context: Rc<dyn LaunchContext>,
    source: &str,
    launches: u32,
    inputs: WorkflowData,
) -> (Harness, StartRunRequest) {
    let mut harness = Harness::open().await;
    install_admission(&mut harness, context.clone(), Default::default()).await;
    let mut request = harness.start_request(source, launches);
    let snapshot = &mut request.snapshot;
    snapshot.inputs = inputs;
    snapshot.inputs_digest = garcon_contract::workflows::workflow_data_digest(&snapshot.inputs);
    let budget = WorkflowBudget {
        max_launches: launches,
    };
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
    snapshot.consent.preview_digest = plan.preview_digest(&budget);
    (harness, request)
}

#[test]
fn siblings_share_one_preparation_plan_but_each_dispatch_rechecks_the_folder() {
    on_local(async {
        let context = Rc::new(FakeLaunchContext::new());
        let (harness, _) = start_with_admission(
            context.clone(),
            &bounds::parallel_writers(4),
            4,
            WorkflowData::new(),
        )
        .await;
        context.folder_lookups.borrow_mut().clear();
        harness.driver.wake(RUN);
        harness.until_dispatched(4).await;
        assert_eq!(context.folder_lookups.borrow().len(), 1 + 4);
        harness.close().await;
    });
}

#[test]
fn a_missing_producer_executor_defers_an_ordinary_sibling_until_the_whole_plan_can_be_verified() {
    on_local(async {
        for cached_offline in [true, false] {
            let context = Rc::new(MixedContext::new());
            let (harness, digest) =
                start_with_admission(context.clone(), MIXED, 1, WorkflowData::new()).await;
            assert!(
                harness
                    .run()
                    .await
                    .snapshot
                    .targets
                    .executors
                    .contains(REMOTE)
            );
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
                harness.driver.state.borrow().deferred.contains_key(RUN)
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

#[test]
fn cold_dynamic_signal_target_recovers_automatically_after_healthy_sibling_dispatch() {
    on_local(async {
        let context = Rc::new(MixedContext {
            script_down: Cell::new(true),
            ..MixedContext::new()
        });
        let source = r#"
async def run(wf, inputs):
    async def producer(branch):
        return await branch.collect_signals("Find.", name="producer", signal="finding", schema={"claim": "text"}, project=inputs["folder"])
    async def writer(branch):
        receipt = await branch.start_chat("Draft.", name="writer")
        draft = await branch.get_turn(receipt)
        await branch.ask("Approve?", name="approve", choices=[{"id": "yes"}])
        return draft["text"]
    return await wf.parallel({"producer": producer, "writer": writer})

workflow(name="Dynamic readiness", inputs={"folder": "project"}, run=run)
"#;
        let project = garcon_contract::workflows::WorkflowProjectSpec {
            executor_id: REMOTE.into(),
            project_path: "/synthetic/project".into(),
        };
        let inputs = WorkflowData::from([("folder".into(), json!(project))]);
        let (harness, _) = start_with_admission(context.clone(), source, 2, inputs).await;
        assert_eq!(context.remote_probes.get(), 0);
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let writer = harness.managed.dispatched(0);
        assert_eq!(writer.executor_id.as_deref(), Some(EXECUTOR));
        harness
            .until_operations("waiting for draft", |ops| {
                ops.iter().any(|op| {
                    op.kind == WorkflowOperationKind::GetTurn
                        && op.status == WorkflowOperationStatus::Pending
                })
            })
            .await;
        let deferred_script_version = || {
            let driver = harness.driver.state.borrow();
            if driver.passes.contains_key(RUN) {
                return None;
            }
            let deferred = driver.deferred.get(RUN)?;
            match &deferred.retry {
                super::super::recovery::Retry::Targets { scripts, .. }
                    if scripts.contains(REMOTE) =>
                {
                    Some(deferred.version)
                }
                _ => None,
            }
        };
        let version = harness.run().await.summary.journal_version;
        until("remote script probe", || {
            context.remote_probes.get() > 0 && deferred_script_version() == Some(version)
        })
        .await;
        harness.managed.succeed(&writer.turn, "Drafted.");
        let ops = harness
            .until_operations("approval during remote outage", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        harness
            .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        until("remote script deferred after approval", || {
            deferred_script_version().is_some_and(|current| current > version)
        })
        .await;
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.budget.launches_used, 1);
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(deferred_script_version(), Some(run.summary.journal_version));
        let probes = context.remote_probes.get();
        context.script_down.set(false);
        harness.until_dispatched(2).await;
        assert!(context.remote_probes.get() > probes);
        let producer = harness.managed.dispatched(1);
        assert_eq!(producer.executor_id.as_deref(), Some(REMOTE));
        harness.managed.succeed(&producer.turn, "Finished.");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(run.summary.budget.launches_used, 2);
        assert_eq!(harness.managed.count(), 2);
        assert!(!harness.driver.state.borrow().deferred.contains_key(RUN));
        harness.close().await;
    });
}

#[test]
fn scheduled_question_waits_for_a_person_then_refuses_dynamic_bypass() {
    use garcon_contract::workflows::{WorkflowProjectSpec, WorkflowRunOrigin};
    use garcon_stores::workflows::records::PublishRequest;

    on_local(async {
        let source = r#"
async def run(wf, inputs):
    answer = await wf.ask("Continue?", name="choose", choices=[{"id": "yes"}, {"id": "no"}])
    if answer["choice"] == "yes":
        return await wf.start_chat("Draft.", name="writer", project=inputs["folder"])
    return "Skipped"
workflow(name="Scheduled review", inputs={"folder": "project"}, run=run)
"#;
        let folder = WorkflowProjectSpec {
            executor_id: EXECUTOR.into(),
            project_path: "/synthetic/project".into(),
        };
        let inputs = WorkflowData::from([("folder".into(), json!(folder))]);
        let context = Rc::new(FakeLaunchContext::new());
        let (harness, mut request) =
            prepare_with_admission(context.clone(), source, 1, inputs).await;
        let RunSource::Unsaved { bundle } = request.source else {
            unreachable!()
        };
        let published = harness
            .journal
            .publish(PublishRequest {
                receipt: receipt("publish-scheduled"),
                definition_id: "scheduled".into(),
                name: request.snapshot.name.clone(),
                expected_head: None,
                bundle: *bundle,
            })
            .await
            .unwrap();
        request.source = RunSource::Published {
            definition_id: published.definition_id,
            revision: published.revision,
        };
        let origin = WorkflowRunOrigin::Schedule {
            schedule_id: "synthetic".into(),
            slot_utc: "2026-12-12T00:00:00.000Z".into(),
        };
        harness
            .journal
            .start_triggered_run(request, origin, &CancellationToken::new())
            .await
            .unwrap();
        harness.driver.wake(RUN);
        let ops = harness
            .until_operations("scheduled question", |ops| {
                pending_decisions(ops).len() == 1
            })
            .await;
        assert_eq!(harness.managed.count(), 0);
        context
            .permission_mode
            .replace(PermissionMode::BypassPermissions);
        harness
            .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        let run = harness
            .until_run("scheduled bypass refusal", |run| {
                run.summary.status == RunStatus::Blocked
            })
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked run")
        };
        assert_eq!(diagnostic.code, "workflow-admission-refused");
        assert_eq!(diagnostic.message, "Scheduled workflows cannot use bypass.");
        assert_eq!(run.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}

#[test]
fn missing_dynamic_project_leaves_sibling_question_and_launch_active() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    async def missing(branch):
        return (await branch.run_shell_blocking("pwd", name="inspect", project=inputs["folder"]))["exit_code"]
    async def review(branch):
        answer = await branch.ask("Continue?", name="choose", choices=[{"id":"yes"}, {"id":"no"}])
        if answer["choice"] == "yes":
            return (await branch.start_chat_blocking("Review.", name="reviewer"))["text"]
        return "Skipped"
    return await wf.parallel({"missing": missing, "review": review})

workflow(name="Independent", inputs={"folder":{"type":"project", "allow_new":True}}, run=run)
"#;
        let context = Rc::new(FakeLaunchContext::new());
        context.folders.borrow_mut().insert(
            (EXECUTOR.into(), "/missing".into()),
            Err("not-found".into()),
        );
        let project = garcon_contract::workflows::WorkflowProjectSpec {
            executor_id: EXECUTOR.into(),
            project_path: "/missing".into(),
        };
        let inputs = WorkflowData::from([("folder".into(), json!(project))]);
        let (harness, _) = start_with_admission(context.clone(), source, 3, inputs).await;
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("refused shell", |attempts| {
                attempts
                    .first()
                    .is_some_and(|a| a.status == AttemptStatus::Failed)
            })
            .await;
        assert!(attempts[0].receipt.is_none());
        assert!(
            attempts[0]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("/missing") && reason.contains("not-found"))
        );
        assert_eq!(harness.managed.count(), 0);
        let ops = harness
            .until_operations("sibling question", |ops| pending_decisions(ops).len() == 1)
            .await;
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        harness
            .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        harness.until_dispatched(1).await;
        let reviewer = harness.managed.dispatched(0);
        assert_eq!(reviewer.command, "Review.");
        harness.managed.succeed(&reviewer.turn, "Done.");
        harness
            .until_operations("review completion", |ops| {
                ops.iter().any(|op| {
                    op.action_id == "reviewer" && op.status == WorkflowOperationStatus::Completed
                })
            })
            .await;
        assert_eq!(harness.attempts().await.len(), 2);
        assert_eq!(harness.managed.count(), 1);
        let run = harness.run().await;
        assert_eq!(run.summary.status, RunStatus::Active);
        assert_eq!(run.summary.attention.failed, 1);
        assert_eq!(run.summary.budget.launches_used, 2);
        context.folders.borrow_mut().clear();
        harness
            .journal
            .retry(RetryRequest {
                receipt: receipt("retry-project"),
                run_id: RUN.into(),
                operation_id: attempts[0].operation_id.clone(),
                attempt: 1,
            })
            .await
            .unwrap();
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let shell = harness.managed.dispatched(1);
        assert_eq!(shell.command, "pwd");
        assert_eq!(shell.project_path, "/missing");
        assert_eq!(shell.agent_id.as_deref(), Some("shell"));
        harness
            .until_attempts("confirmed Shell retry", |records| {
                records.iter().any(|record| {
                    record.operation_id == attempts[0].operation_id
                        && record.number == 2
                        && record
                            .receipt
                            .as_ref()
                            .is_some_and(|receipt| receipt.turn_id == shell.turn.turn_id)
                })
            })
            .await;
        harness.managed.emit(
            &shell.turn,
            ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::CommandSettled {
                    outcome: ManagedCommandOutcome {
                        outcome: CommandOutcomeKind::Finished,
                        exit_code: Some(0),
                        signal: None,
                        capture: CommandCapture::Complete,
                        stdout: "/missing".into(),
                        stderr: String::new(),
                    },
                },
            },
        );
        let run = harness
            .until_run("completion after explicit retry", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(run.summary.budget.launches_used, 3);
        assert_eq!(harness.managed.count(), 2);
        harness.close().await;
    });
}

fn remote_folder() -> WorkflowData {
    WorkflowData::from([(
        "folder".into(),
        json!({
            "kind":"project", "executorId":REMOTE, "projectPath":"/chosen"
        }),
    )])
}

#[test]
fn cold_restart_dispatches_independent_branches_as_their_executors_recover() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    async def local(branch):
        return (await branch.start_chat_blocking("Review.", name="review"))["text"]
    async def remote(branch):
        return (await branch.start_chat_blocking("Draft.", name="draft", model=create_model_spec(executor_id="remote-a", agent_id="claude", model="native-a"), project=inputs["folder"]))["text"]
    return await wf.parallel({"local":local, "remote":remote})

workflow(name="Independent", inputs={"folder":"project"}, run=run)
"#;
        for first in [EXECUTOR, REMOTE] {
            let (harness, digest) =
                start_with_admission(Rc::new(MixedContext::new()), source, 2, remote_folder())
                    .await;
            let run = harness.run().await;
            let draft = run
                .snapshot
                .program
                .actions
                .iter()
                .find(|action| action.id == "draft")
                .unwrap();
            assert!(draft.settings.dynamic_project);
            assert_eq!(draft.settings.executor_id.as_deref(), Some(REMOTE));
            assert!(!draft.settings.dynamic_model);
            let (mut harness, opened) = harness.restart().await;
            let context = Rc::new(MixedContext::new());
            context.disconnected.set(first != REMOTE);
            context.local_down.set(first != EXECUTOR);
            let full = Rc::new(Cell::new(true));
            let sessions = super::super::SessionSlots::new(2, {
                let full = full.clone();
                move || {
                    if full.get() {
                        vec!["one".into(), "two".into()]
                    } else {
                        Vec::new()
                    }
                }
            });
            install_admission(&mut harness, context.clone(), sessions).await;
            harness.driver.recover(&opened).await;
            until("one waiting step and one offline sibling", || {
                let state = harness.driver.state.borrow();
                state.deferred.contains_key(RUN) && harness.driver.deps.sessions.waiting() == 1
            })
            .await;
            context.local.generation.replace(AdmissionGeneration(1));
            let (release, held) = oneshot::channel();
            if first == EXECUTOR {
                context.hold_remote.replace(Some(held));
                context.disconnected.set(false);
                until("recovery checking the remote project", || {
                    context.hold_remote.borrow().is_none()
                })
                .await;
                context.disconnected.set(true);
            }
            full.set(false);
            harness.driver.deps.sessions.capacity_changed();
            if first == EXECUTOR {
                until("stale preparation retired", || {
                    harness.driver.state.borrow().attempts.is_empty()
                })
                .await;
                release.send(()).unwrap();
            }
            harness.until_dispatched(1).await;
            let ready = harness.managed.dispatched(0);
            assert_eq!(ready.executor_id.as_deref(), Some(first));
            assert_eq!(harness.run().await.summary.budget.launches_used, 1);
            context.disconnected.set(false);
            context.local_down.set(false);
            harness.until_dispatched(2).await;
            let recovered = harness.managed.dispatched(1);
            assert_ne!(ready.executor_id, recovered.executor_id);
            for launch in [ready, recovered] {
                if launch.executor_id.as_deref() == Some(REMOTE) {
                    assert_eq!(launch.project_path, "/chosen");
                }
                harness.managed.succeed(&launch.turn, "Done.");
            }
            let run = harness
                .until_run("both branches completed", |run| {
                    run.summary.status == RunStatus::Completed
                })
                .await;
            assert_eq!(run.snapshot.consent.preview_digest, digest);
            assert_eq!(harness.managed.count(), 2);
            harness.close().await;
        }
    });
}

#[test]
fn static_recovery_waits_only_for_static_executors() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    return (await wf.start_chat_blocking("Review.", name="review"))["text"]

workflow(name="Review", inputs={"folder":"project"}, run=run)
"#;
        let context = Rc::new(MixedContext::new());
        let (harness, _) = start_with_admission(context.clone(), source, 1, remote_folder()).await;
        context.disconnected.set(true);
        context.local_down.set(true);
        harness.driver.wake(RUN);
        until("static plan deferred", || {
            harness.driver.state.borrow().deferred.contains_key(RUN)
        })
        .await;
        assert!(matches!(&harness.driver.state.borrow().deferred[RUN].retry,
            super::super::recovery::Retry::Targets { plan: Some(ids), .. } if ids == &BTreeSet::from([EXECUTOR.to_owned()])));
        assert!(harness.attempts().await.is_empty());
        context.local_down.set(false);
        harness.until_dispatched(1).await;
        assert!(context.disconnected.get());
        assert_eq!(
            harness.managed.dispatched(0).executor_id.as_deref(),
            Some(EXECUTOR)
        );
        harness.close().await;
    });
}

#[test]
fn ready_local_does_not_wake_mixed_retries_while_remote_is_down() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    async def local(branch):
        return (await branch.start_chat_blocking("Local.", name="local"))["text"]
    async def fixed(branch):
        return (await branch.start_chat_blocking("Fixed.", name="fixed", project=create_project_spec(executor_id="remote-a", project_path="/fixed")))["text"]
    async def dynamic(branch):
        return (await branch.start_chat_blocking("Dynamic.", name="dynamic", project=inputs["folder"]))["text"]
    return await wf.parallel({"local":local, "fixed":fixed, "dynamic":dynamic})

workflow(name="Mixed recovery", inputs={"folder":"project"}, run=run)
"#;
        let context = Rc::new(MixedContext::new());
        let (harness, _) = start_with_admission(context.clone(), source, 3, remote_folder()).await;
        context.disconnected.set(true);
        harness.driver.wake(RUN);
        until("mixed retry", || {
            let state = harness.driver.state.borrow();
            !state.passes.contains_key(RUN) && state.deferred.contains_key(RUN)
        })
        .await;
        assert!(matches!(
            &harness.driver.state.borrow().deferred[RUN].retry,
            super::super::recovery::Retry::Targets { plan: Some(ids), offline, .. }
                if ids.contains(EXECUTOR) && ids.contains(REMOTE) && offline.contains(REMOTE)
        ));
        let checks = context.generation_checks.get();
        let before = context.local_checks.get();
        until("two executor recovery polls", || {
            context.local_checks.get() >= before + 2
        })
        .await;
        assert_eq!(context.generation_checks.get(), checks);
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.managed.count(), 0);
        context.disconnected.set(false);
        harness.until_dispatched(3).await;
        let mut commands = BTreeSet::new();
        for index in 0..3 {
            let launch = harness.managed.dispatched(index);
            commands.insert(launch.command);
            harness.managed.succeed(&launch.turn, "Done.");
        }
        assert_eq!(
            commands,
            BTreeSet::from(["Local.".into(), "Fixed.".into(), "Dynamic.".into()])
        );
        harness
            .until_run("mixed recovery completed", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(harness.managed.count(), 3);
        assert_eq!(harness.attempts().await.len(), 3);
        harness.close().await;
    });
}

#[test]
fn dynamic_bypass_waits_for_the_static_plan_when_its_own_executor_is_ready() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    await wf.start_chat("Dynamic.", name="dynamic", project=inputs["project"])
    await wf.start_chat("Local.", name="local")
    return await wf.start_chat("Remote.", name="remote", project=create_project_spec(executor_id="remote-a", project_path="/fixed"))

workflow(name="Bypass", inputs={"project":"project"}, run=run)
"#;
        let context = Rc::new(MixedContext::new());
        context
            .local
            .permission_mode
            .replace(PermissionMode::BypassPermissions);
        let inputs = WorkflowData::from([(
            "project".into(),
            json!({
                "kind":"project", "executorId":EXECUTOR, "projectPath":"/synthetic/project"
            }),
        )]);
        let (harness, mut request) =
            prepare_with_admission(context.clone(), source, 3, inputs).await;
        request.snapshot.consent.bypass_confirmed = true;
        let snapshot = &request.snapshot;
        let check = LaunchCheck {
            run_id: RUN,
            data: &snapshot.inputs,
            origin: garcon_contract::workflows::WorkflowRunOriginKind::Manual,
            approved_scopes: &[],
            action: snapshot
                .program
                .actions
                .iter()
                .find(|action| action.id == "dynamic")
                .unwrap(),
            fork_source: None,
        };
        let admission = WorkspaceLaunchAdmission {
            launch: context.clone(),
        };
        context.disconnected.set(true);
        let mut batch = LaunchBatch::new(snapshot);
        for _ in 0..2 {
            assert_eq!(
                admission
                    .recheck(&mut batch, &check)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::EXECUTOR_UNAVAILABLE
            );
            assert!(batch.invocation_executor.is_none());
            assert!(batch.pending_bypass.is_none());
        }
        context.disconnected.set(false);
        let mut recovered = LaunchBatch::new(snapshot);
        let approved = admission.recheck(&mut recovered, &check).await.unwrap();
        assert!(approved.selection.permission_mode.is_bypass());
        assert_eq!(recovered.invocation_executor.as_deref(), Some(EXECUTOR));
        context.local_down.set(true);
        assert_eq!(
            admission
                .recheck(&mut recovered, &check)
                .await
                .unwrap_err()
                .code,
            ErrorCode::EXECUTOR_UNAVAILABLE
        );
        assert_eq!(recovered.invocation_executor.as_deref(), Some(EXECUTOR));
        harness.close().await;
    });
}

#[test]
fn chat_workflow_bypass_uses_the_same_authority_for_literal_and_computed_folders() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    await wf.start_chat("Static.", name="static")
    return await wf.start_chat("Dynamic.", name="dynamic", project=inputs["folder"])
workflow(name="Start", inputs={"folder":"project"}, run=run)
"#;
        for mode in [PermissionMode::Default, PermissionMode::BypassPermissions] {
            let context = Rc::new(FakeLaunchContext::new());
            context
                .permission_mode
                .replace(PermissionMode::BypassPermissions);
            let inputs = WorkflowData::from([(
                "folder".into(),
                json!({"kind":"project","executorId":EXECUTOR,"projectPath":"/synthetic/project"}),
            )]);
            let (h, mut request) = prepare_with_admission(context, source, 2, inputs).await;
            let mut parent = rights::workflow_chat("1700000000000009");
            parent.entry.permission_mode = mode;
            let chat_id = parent.id.clone();
            h.driver.deps.registry.add_chat(parent).unwrap();
            request.snapshot.chat_rights = Some(h.driver.capture_rights(&chat_id).unwrap());
            h.journal
                .start_run(
                    garcon_contract::workflows::WorkflowRunOrigin::Chat { chat_id },
                    request,
                )
                .await
                .unwrap();
            h.driver.wake(RUN);
            if mode == PermissionMode::Default {
                h.until_attempts("mode refused", |a| {
                    a.first().is_some_and(|a| a.status == AttemptStatus::Failed)
                })
                .await;
                assert_eq!(h.managed.count(), 0);
            } else {
                h.until_dispatched(2).await;
                for i in 0..2 {
                    h.managed.succeed(&h.managed.dispatched(i).turn, "Done");
                }
                h.until_run("both authorized", |r| {
                    r.summary.status == RunStatus::Completed
                })
                .await;
            }
            h.close().await;
        }
    });
}
