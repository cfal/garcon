use super::*;

#[test]
fn restart_refuses_drift_in_an_unused_declaration_before_first_intent() {
    on_local(async {
        let harness = Harness::open().await;
        let mut request = harness.start_request(
            r#"
active = agent(name="active", prompt="Prepare a draft.")
unused = agent(name="unused", prompt="Review the draft.")
async def run(wf, inputs):
    return (await wf.run(active, {}))["text"]

workflow(name="Approval", run=run)
"#,
            1,
        );
        let unused = request
            .snapshot
            .program
            .actions
            .iter_mut()
            .find(|action| action.prompt.as_deref() == Some("Review the draft."))
            .expect("unused action");
        unused.prompt = Some("Approved review instructions.".into());
        harness.journal.start_run(request).await.unwrap();
        let (harness, opened) = harness.restart().await;
        harness.driver.recover(&opened).await;
        let run = harness
            .until_run("declaration drift refusal", |run| {
                run.summary.status == RunStatus::Blocked
            })
            .await;
        let Some(RunTerminal::Blocked { diagnostic }) = run.terminal else {
            panic!("expected a blocked run");
        };
        assert!(diagnostic.message.contains("approved program"));
        assert!(harness.operations().await.is_empty());
        assert_eq!(run.summary.budget.launches_used, 0);
        assert_eq!(harness.managed.count(), 0);
        harness.close().await;
    });
}
