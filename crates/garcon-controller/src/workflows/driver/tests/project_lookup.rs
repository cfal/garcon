use super::*;
use crate::workflows::test_support::FakeLaunchContext;
use garcon_contract::workflows::WorkflowProjectSpec;

const REMOTE: &str = "remote-a";
const PATH: &str = "/chosen";

fn context() -> Rc<FakeLaunchContext> {
    let mut context = FakeLaunchContext::new();
    context.ready_remote = Some(REMOTE.into());
    context
        .folders
        .borrow_mut()
        .insert((REMOTE.into(), PATH.into()), Ok(PATH.into()));
    Rc::new(context)
}

fn project(executor: &str, path: &str) -> serde_json::Value {
    json!(WorkflowProjectSpec {
        executor_id: executor.into(),
        project_path: path.into()
    })
}

async fn start(
    context: Rc<FakeLaunchContext>,
    source: &str,
    launches: u32,
    inputs: WorkflowData,
) -> (Harness, String) {
    let (harness, digest) =
        mixed_executors::start_with_admission(context.clone(), source, launches, inputs).await;
    context.folder_lookups.take();
    (harness, digest)
}

#[test]
fn ready_remote_inspection_outage_defers_its_consumer_without_changing_consent() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    return (await wf.start_chat_blocking("Draft.", name="writer", project=inputs["folder"]))["text"]

workflow(name="Draft", inputs={"folder":"project"}, run=run)
"#;
        let context = context();
        let inputs = WorkflowData::from([("folder".into(), project(REMOTE, PATH))]);
        let (harness, digest) = start(context.clone(), source, 1, inputs).await;
        context.folders.borrow_mut().clear();
        harness.driver.wake(RUN);
        until("waiting for inspection", || {
            harness.driver.state.borrow().deferred.contains_key(RUN)
        })
        .await;
        assert!(harness.attempts().await.is_empty());
        assert_eq!(harness.run().await.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        context
            .folders
            .borrow_mut()
            .insert((REMOTE.into(), PATH.into()), Ok(PATH.into()));
        harness.until_dispatched(1).await;
        let writer = harness.managed.dispatched(0);
        assert_eq!(writer.executor_id.as_deref(), Some(REMOTE));
        harness.managed.succeed(&writer.turn, "Done.");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(run.snapshot.consent.preview_digest, digest);
        assert_eq!(harness.managed.count(), 1);
        harness.close().await;
    });
}

#[test]
fn stalled_project_does_not_suppress_other_paths_or_executors() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    async def stalled(branch):
        return (await branch.start_chat_blocking("Stalled.", name="stalled", project=inputs["folder"]))["text"]
    async def healthy(branch):
        return (await branch.start_chat_blocking("Healthy.", name="healthy", project=inputs["healthy"]))["text"]
    async def local(branch):
        return (await branch.start_chat_blocking("Local.", name="local", project=inputs["local"]))["text"]
    return await wf.parallel({"a":stalled, "b":stalled, "c":stalled, "y":healthy, "z":local})

workflow(name="Parallel", inputs={"folder":"project", "healthy":"project", "local":"project"}, run=run)
"#;
        let context = context();
        let stalled = (REMOTE.to_owned(), PATH.to_owned());
        let healthy = (REMOTE.to_owned(), "/healthy".to_owned());
        let local = (EXECUTOR.to_owned(), PATH.to_owned());
        context
            .folders
            .borrow_mut()
            .insert(healthy.clone(), Ok("/healthy".into()));
        let inputs = WorkflowData::from([
            ("folder".into(), project(REMOTE, PATH)),
            ("healthy".into(), project(REMOTE, "/healthy")),
            ("local".into(), project(EXECUTOR, PATH)),
        ]);
        let (harness, _) = start(context.clone(), source, 5, inputs).await;
        context.folders.borrow_mut().remove(&stalled);
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let dispatched = (0..2)
            .map(|index| {
                let launch = harness.managed.dispatched(index);
                (launch.executor_id.unwrap(), launch.project_path)
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(dispatched, BTreeSet::from([healthy.clone(), local.clone()]));
        let lookups = context.folder_lookups.take();
        assert_eq!(
            lookups[..3].iter().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([stalled.clone(), healthy.clone(), local.clone()])
        );
        assert_eq!(
            lookups[3..5].iter().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([healthy, local])
        );
        context
            .folders
            .borrow_mut()
            .insert(stalled, Ok(PATH.into()));
        harness.until_dispatched(5).await;
        harness.close().await;
    });
}

#[test]
fn changed_dynamic_project_refuses_only_its_branch() {
    on_local(async {
        let source = r#"
async def run(wf, inputs):
    async def inspect(branch):
        return (await branch.start_chat_blocking("Inspect.", name="inspect", project=inputs["folder"]))["text"]
    async def review(branch):
        await branch.ask("Continue?", name="choose", choices=[{"id":"yes"}])
        return (await branch.start_chat_blocking("Review.", name="review"))["text"]
    return await wf.parallel({"inspect":inspect, "review":review})

workflow(name="Independent", inputs={"folder":"project"}, run=run)
"#;
        let context = context();
        let inputs = WorkflowData::from([("folder".into(), project(REMOTE, PATH))]);
        let (harness, _) = start(context.clone(), source, 2, inputs).await;
        context
            .folders
            .borrow_mut()
            .insert((REMOTE.into(), PATH.into()), Ok("/moved".into()));
        harness.driver.wake(RUN);
        let attempts = harness
            .until_attempts("changed destination", |records| {
                records
                    .first()
                    .is_some_and(|a| a.status == AttemptStatus::Failed)
            })
            .await;
        assert!(attempts[0].receipt.is_none());
        assert!(
            attempts[0]
                .reason
                .as_deref()
                .is_some_and(|s| s.contains("approved workflow destination"))
        );
        let ops = harness
            .until_operations("sibling question", |ops| pending_decisions(ops).len() == 1)
            .await;
        harness
            .decide(&pending_decisions(&ops)[0].id, "yes", WorkflowData::new())
            .await;
        harness.until_dispatched(1).await;
        assert_eq!(harness.managed.dispatched(0).command, "Review.");
        assert_eq!(harness.run().await.summary.status, RunStatus::Active);
        harness.close().await;
    });
}
