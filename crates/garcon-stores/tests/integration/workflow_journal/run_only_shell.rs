use garcon_contract::workflows::{WORKFLOW_INPUT_JSON_MAX_BYTES, workflow_data_json};
use garcon_stores::workflows::records::OperationAdded;

use super::*;

#[test]
fn run_only_shell_input_has_an_exact_canonical_utf8_boundary() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(3);
    let cause = agent(0, "cause");
    harness.commit(vec![cause.clone()]);
    harness.claim_confirmed(&cause.id, "cause");
    harness.settle(&cause.id, 1, succeeded("chat-cause"));

    let data = |text: String| BTreeMap::from([("text".into(), json!(text))]);
    let text_bytes = WORKFLOW_INPUT_JSON_MAX_BYTES - workflow_data_json(&data(String::new())).len();
    let multibyte = "\u{754c}";
    let text =
        multibyte.repeat(text_bytes / multibyte.len()) + &"x".repeat(text_bytes % multibyte.len());
    let request = |sequence, label, input| {
        let mut op = operation(
            &["run-only"],
            sequence,
            "shell",
            WorkflowOperationKind::Shell,
        );
        op.data = data(input);
        op.causes = vec![WorkflowCause::Completion {
            operation_id: cause.id.clone(),
        }];
        AddOperationRequest {
            receipt: receipt(label),
            run_id: RUN.into(),
            cause_operation_id: cause.id.clone(),
            operation: op,
        }
    };
    let at_limit = request(1, "at-limit", text.clone());
    let over_limit = request(2, "over-limit", text + "x");
    assert_eq!(workflow_data_json(&at_limit.operation.data).len(), 16_384);
    assert_eq!(workflow_data_json(&over_limit.operation.data).len(), 16_385);

    let accepted = harness
        .block(harness.journal.add_operation(at_limit.clone()))
        .unwrap();
    assert_eq!(accepted.result.operation_id, at_limit.operation.id);
    let operations = || {
        harness
            .block(harness.journal.operations(RUN.into(), None))
            .unwrap()
            .items
    };
    let events = || {
        harness
            .block(harness.journal.events(RUN.into(), None))
            .unwrap()
            .events
    };
    let run = || {
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
    };
    let before = run();
    let before_events = events();
    let before_operations = operations();
    let stored = before_operations
        .iter()
        .find(|op| op.id == accepted.result.operation_id)
        .unwrap();
    assert_eq!(stored.data, at_limit.operation.data);
    assert_eq!(stored.origin, OperationOrigin::RunOnly);

    let refused = harness
        .block(harness.journal.add_operation(over_limit.clone()))
        .unwrap_err();
    assert_eq!(refused.kind, WorkflowStoreErrorKind::LimitReached);
    assert_eq!(
        refused.message,
        "Shell input exceeds 16384 UTF-8 bytes of JSON."
    );
    assert_eq!(run(), before);
    assert_eq!(events(), before_events);
    assert_eq!(operations(), before_operations);
    assert!(
        harness
            .block(
                harness
                    .journal
                    .recorded::<OperationAdded>(over_limit.receipt)
            )
            .unwrap()
            .is_none()
    );

    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    assert_eq!(
        harness
            .block(harness.journal.add_operation(at_limit))
            .unwrap()
            .result,
        accepted.result,
    );
    harness.close();
}
