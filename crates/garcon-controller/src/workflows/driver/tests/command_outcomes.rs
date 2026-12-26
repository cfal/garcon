use super::*;
use garcon_contract::workflows::{
    WORKFLOW_SHELL_OUTPUT_MAX_BYTES, WorkflowTurnResult, WorkflowTurnStatus,
};

pub(super) fn settle(
    harness: &Harness,
    turn: &ManagedTurnKey,
    outcome: CommandOutcomeKind,
    capture: CommandCapture,
    stdout: &str,
) {
    harness.managed.emit(
        turn,
        ManagedTurnEvent::Settled {
            evidence: ManagedTurnEvidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    outcome,
                    exit_code: Some(0),
                    signal: None,
                    capture,
                    stdout: stdout.into(),
                    stderr: String::new(),
                },
            },
        },
    );
}

#[test]
fn a_shell_command_failed_for_another_reason_fails_its_step_despite_exit_zero() {
    on_local(async {
        let harness = Harness::open().await;
        harness.start(SHELL, 2).await;
        harness
            .admission
            .for_action("print", agent_launch(EXECUTOR, "shell", "shell"));
        let confirmed = |attempts: &[AttemptRecord]| {
            attempts.len() == 1
                && attempts[0].number == 1
                && attempts[0].receipt.is_some()
                && attempts[0].status == AttemptStatus::Claimed
        };
        harness.driver.wake(RUN);
        harness.until_dispatched(1).await;
        let first = harness.managed.dispatched(0);
        harness.until_attempts("confirmed Shell", confirmed).await;
        settle(
            &harness,
            &first.turn,
            CommandOutcomeKind::Failed,
            CommandCapture::Truncated,
            "retained",
        );
        harness
            .until_attempts("failed Shell step", |attempts| {
                attempts[0].status == AttemptStatus::Failed
            })
            .await;
        let attempts = harness.attempts().await;
        let [attempt] = &attempts[..] else {
            panic!("expected one attempt")
        };
        assert!(attempt.can_retry && !attempt.can_abandon);
        assert_eq!(
            attempt.reason.as_deref(),
            Some("The command ended unsuccessfully.")
        );
        assert!(matches!(
            attempt.turn,
            Some(WorkflowTurnResult::Shell {
                status: WorkflowTurnStatus::Failed,
                exit_code: Some(0),
                output: Some(ref output),
                complete: Some(false),
                ..
            }) if output == "retained"
        ));
        let run = harness.run().await;
        assert_eq!(run.summary.attention.failed, 1);
        assert!(run.terminal.is_none());

        harness
            .journal
            .retry(RetryRequest {
                receipt: receipt("retry-after-cwd-failure"),
                run_id: RUN.into(),
                operation_id: attempt.operation_id.clone(),
                attempt: 1,
            })
            .await
            .unwrap();
        harness.driver.wake(RUN);
        harness.until_dispatched(2).await;
        let second = harness.managed.dispatched(1);
        harness
            .until_attempts("retried Shell", |attempts| {
                attempts.len() == 2
                    && attempts[1].number == 2
                    && attempts[1].receipt.is_some()
                    && attempts[1].status == AttemptStatus::Claimed
            })
            .await;
        settle(
            &harness,
            &second.turn,
            CommandOutcomeKind::Finished,
            CommandCapture::Complete,
            "retained",
        );
        let run = harness
            .until_run("completion after retry", |run| {
                run.summary.status == RunStatus::Completed
            })
            .await;
        assert_eq!(
            run.terminal,
            Some(RunTerminal::Completed { result: json!(0) })
        );
        harness.close().await;
    });
}

#[test]
fn a_step_keeps_the_end_of_output_that_is_too_long_as_json() {
    for (printed, kept, whole) in [
        (
            "x".repeat(WORKFLOW_SHELL_OUTPUT_MAX_BYTES),
            WORKFLOW_SHELL_OUTPUT_MAX_BYTES,
            true,
        ),
        (
            "\u{1b}".repeat(WORKFLOW_SHELL_OUTPUT_MAX_BYTES),
            32_767,
            false,
        ),
    ] {
        on_local(async {
            let harness = Harness::open().await;
            harness.start(SHELL, 1).await;
            harness
                .admission
                .for_action("print", agent_launch(EXECUTOR, "shell", "shell"));
            harness.driver.wake(RUN);
            harness.until_dispatched(1).await;
            settle(
                &harness,
                &harness.managed.dispatched(0).turn,
                CommandOutcomeKind::Finished,
                CommandCapture::Complete,
                &printed,
            );
            harness
                .until_run("completion", |run| {
                    run.summary.status == RunStatus::Completed
                })
                .await;
            assert!(matches!(
                &harness.attempts().await[0].turn,
                Some(WorkflowTurnResult::Shell {
                    status: WorkflowTurnStatus::Completed,
                    output: Some(output),
                    complete: Some(complete),
                    ..
                }) if *output == printed[printed.len() - kept..] && *complete == whole
            ));
            harness.close().await;
        });
    }
}
