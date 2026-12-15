use super::*;

const AFTER_DECISION: &str = r#"
choose = user_decision(name="choose", prompt="Continue?", choices=[{"id": "yes"}, {"id": "no"}])
producer = agent(name="producer", prompt="Find.", signals={"finding": {"claim": "text"}})
writer = agent(name="writer", prompt="Draft.")
async def run(wf, inputs):
    answer = await wf.ask(choose, {})
    if answer["choice"] == "yes":
        return await wf.collect_signals(producer, "finding", {})
    return (await wf.run(writer, {}))["text"]

workflow(name="Readiness", run=run)
"#;

async fn answer_after_loss(harness: &Harness, choice: &str) {
    harness.start(AFTER_DECISION, 2).await;
    harness.driver.wake(RUN);
    let operations = harness
        .until_operations("decision", |ops| pending_decisions(ops).len() == 1)
        .await;
    harness.admission.script_down.set(true);
    harness
        .decide(
            &pending_decisions(&operations)[0].id,
            choice,
            WorkflowData::new(),
        )
        .await;
}

#[test]
fn script_loss_during_a_decision_defers_the_unclaimed_producer_until_recovery() {
    on_local(async {
        let harness = Harness::open().await;
        answer_after_loss(&harness, "yes").await;
        until("deferred producer", || {
            harness.driver.state.borrow().deferred.contains_key(RUN)
        })
        .await;
        for _ in 0..5 {
            harness.driver.wake(RUN);
        }
        until("coalesced wakes", || {
            harness.driver.state.borrow().passes.is_empty()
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
            "workflow-script-unavailable"
        );
        harness.admission.script_down.set(false);
        harness.until_dispatched(1).await;
        let dispatched = harness.managed.dispatched(0);
        harness.managed.succeed(&dispatched.turn, "Finished.");
        let run = harness
            .until_run("completion", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(run.summary.budget.launches_used, 1);
        assert_eq!(harness.managed.count(), 1);
        assert!(!harness.driver.state.borrow().deferred.contains_key(RUN));
        harness.close().await;
    });
}

#[test]
fn an_unused_signal_declaration_does_not_gate_an_ordinary_action() {
    on_local(async {
        let harness = Harness::open().await;
        answer_after_loss(&harness, "no").await;
        harness.until_dispatched(1).await;
        assert_eq!(harness.admission.probes.get(), 0);
        assert_eq!(harness.managed.dispatched(0).command, "Draft.");
        harness.close().await;
    });
}

#[test]
fn sibling_preparation_probes_each_script_executor_once() {
    on_local(async {
        let harness = Harness::open().await;
        let source = scripted_siblings("");
        harness.start(&source, 64).await;
        harness.driver.wake(RUN);
        harness.until_dispatched(64).await;
        assert_eq!(harness.admission.probes.get(), 1);
        assert_eq!(harness.admission.confirmed.get(), 64);
        harness.close().await;
    });
}

#[test]
fn shutdown_cancels_and_joins_an_in_flight_controller_probe() {
    on_local(async {
        let harness = Harness::open().await;
        let driver = harness.driver.clone();
        let (started, running) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let (finished, mut joined) = oneshot::channel();
        harness.driver.tasks.spawn_local(async move {
            let result = driver
                .probe_evaluator(move |cancelled| {
                    started.send(cancelled).unwrap();
                    held.recv_timeout(Duration::from_secs(10)).unwrap();
                    false
                })
                .await;
            finished.send(result).unwrap();
        });
        let cancelled = running.await.unwrap();
        let close = harness.close();
        tokio::pin!(close);
        assert!(futures::poll!(&mut close).is_pending());
        assert!(cancelled.load(std::sync::atomic::Ordering::Acquire));
        assert!(futures::poll!(&mut joined).is_pending());
        release.send(()).unwrap();
        close.await;
        assert!(!joined.try_recv().unwrap());
    });
}

fn scripted_siblings(extra_member: &str) -> String {
    let members = (0..64)
        .map(|index| format!(r#""m{index}": scripted_member,"#))
        .collect::<String>();
    format!(
        r#"
scripted = agent(name="scripted", prompt="Use scripts.", script_permissions={{"mode":"custom"}})
ordinary = agent(name="ordinary", prompt="Plain draft.")
async def run(wf, inputs):
    async def scripted_member(branch):
        return (await branch.run(scripted, {{}}))["text"]
    async def ordinary_member(branch):
        return (await branch.run(ordinary, {{}}))["text"]
    return await wf.parallel({{{members}{extra_member}}})

workflow(name="Mixed readiness", run=run)
"#
    )
}

#[test]
fn unavailable_scripts_do_not_consume_the_preparation_slots_of_an_ordinary_sibling() {
    on_local(async {
        let harness = Harness::open().await;
        let source = scripted_siblings(r#""z": ordinary_member"#);
        harness.start(&source, 65).await;
        harness.admission.script_down.set(true);
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0);
        assert_eq!(first.command, "Plain draft.");
        assert_eq!(harness.managed.count(), 1);
        assert_eq!(harness.admission.confirmed.get(), 1);
        let operations = harness.operations().await;
        assert_eq!(operations.len(), 65);
        assert_eq!(
            operations
                .iter()
                .filter(|op| op.status == WorkflowOperationStatus::Pending)
                .count(),
            64
        );
        harness.admission.script_down.set(false);
        harness.until_dispatched(65).await;
        assert_eq!(
            (0..65)
                .filter(|&index| harness.managed.dispatched(index).command == "Plain draft.")
                .count(),
            1
        );
        assert_eq!(harness.managed.count(), 65);
        harness.close().await;
    });
}
