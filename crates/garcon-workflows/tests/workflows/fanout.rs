use garcon_contract::workflows::{
    WorkflowCause, WorkflowObservationKind, WorkflowOperationStatus, WorkflowSimulationStatus,
};
use serde_json::json;

use crate::support::*;

const VERIFY_7: [&str; 1] = ["1:verify:F-7"];
const AUDIT_7: [&str; 1] = ["1:audit:F-7"];
const VERIFY_9: [&str; 1] = ["1:verify:F-9"];
const AUDIT_9: [&str; 1] = ["1:audit:F-9"];

fn finding(claim: &str) -> serde_json::Value {
    json!({ "claim": claim })
}

#[test]
fn declarations_and_fixtures_require_live_signal_names_and_item_keys() {
    for invalid in ["Finding", "_finding", &"f".repeat(65)] {
        let run = simulate(&request(
            &FAN_OUT.replace("finding", invalid),
            json!({"topic":"test"}),
            json!([]),
        ));
        assert_eq!(run.response.status, WorkflowSimulationStatus::Invalid);
        assert!(run.response.trace.is_empty());
        assert!(
            run.response
                .diagnostics
                .iter()
                .any(|d| d.code == "invalid-declaration" && d.message.contains("signal"))
        );
    }
    for invalid in ["key ", " key", "a\nb", "a\tb", "a\u{7f}b", "a\u{85}b"] {
        let run = simulate(&request(
            FAN_OUT,
            json!({"topic":"test"}),
            json!([fixture(
                &[],
                "research",
                1,
                signal("finding", invalid, finding("one"))
            )]),
        ));
        assert_eq!(run.response.status, WorkflowSimulationStatus::Invalid);
        assert_eq!(codes(&run.response), ["observation-rejected"]);
        assert_eq!(ids(&run.response), ["sim/1"]);
    }
}

#[test]
fn two_subscribers_and_two_items_make_four_child_operations_and_ignore_a_duplicate() {
    let run = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("claim seven"))
            ),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("claim seven"))
            ),
            fixture(&VERIFY_7, "verify", 1, agent("V7")),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-9", finding("claim nine"))
            ),
            fixture(&AUDIT_7, "audit", 1, agent("A7")),
            fixture(&[], "research", 1, agent("Research finished.")),
            fixture(&VERIFY_9, "verify", 1, agent("V9")),
            fixture(&AUDIT_9, "audit", 1, agent("A9")),
            fixture(&[], "research", 1, close("finding")),
            fixture(&[], "summary", 1, agent("Summary.")),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        ids(response),
        [
            "sim/1",
            "sim/1:audit:F-7/1",
            "sim/1:verify:F-7/1",
            "sim/1:audit:F-9/1",
            "sim/1:verify:F-9/1",
            "sim/2",
        ]
    );
    assert_eq!(codes(response), ["duplicate-signal"]);
    assert_eq!(
        operation(response, "sim/1:verify:F-9/1").causes,
        [WorkflowCause::Signal {
            operation_id: "sim/1".to_owned(),
            occurrence_id: "sim/1/finding/F-9".to_owned(),
            signal_id: "finding".to_owned(),
            item_key: "F-9".to_owned(),
        }]
    );
    assert_eq!(
        operation(response, "sim/1:audit:F-7/1").data,
        [("finding".to_owned(), finding("claim seven"))].into()
    );
    let summary = operation(response, "sim/2");
    assert_eq!(
        summary.data,
        [
            (
                "audited".to_owned(),
                json!([{ "key": "F-7", "value": "A7" }, { "key": "F-9", "value": "A9" }])
            ),
            (
                "verified".to_owned(),
                json!([{ "key": "F-7", "value": "V7" }, { "key": "F-9", "value": "V9" }])
            ),
        ]
        .into()
    );
    assert_eq!(
        summary.causes,
        [WorkflowCause::Join {
            group_id: "sim/1".to_owned(),
            member_refs: vec![
                "sim/1:audit:F-7/1".to_owned(),
                "sim/1:verify:F-7/1".to_owned(),
                "sim/1:audit:F-9/1".to_owned(),
                "sim/1:verify:F-9/1".to_owned(),
            ],
        }]
    );
    let deliveries: Vec<(&str, &str, bool)> = run
        .evaluation
        .deliveries
        .iter()
        .map(|delivery| {
            (
                delivery.item_key.as_str(),
                delivery.subscriber.as_str(),
                delivery.settled,
            )
        })
        .collect();
    assert_eq!(
        deliveries,
        [
            ("F-7", "audit", true),
            ("F-7", "verify", true),
            ("F-9", "audit", true),
            ("F-9", "verify", true)
        ]
    );
    let first_ops: Vec<(String, Option<usize>)> = run
        .evaluation
        .operations
        .iter()
        .map(|operation| (operation.trace.id.clone(), operation.delivery))
        .collect();
    assert_eq!(first_ops[1], ("sim/1:audit:F-7/1".to_owned(), Some(0)));
    assert_eq!(first_ops[5], ("sim/2".to_owned(), None));
    assert_eq!(
        run.evaluation.operations[0]
            .request
            .subscription
            .as_ref()
            .map(|subscription| subscription.subscribers.clone()),
        Some(vec!["audit".to_owned(), "verify".to_owned()])
    );
}

#[test]
fn reverse_key_intake_preserves_delivery_and_join_order() {
    let run = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-9", finding("nine"))
            ),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("seven"))
            ),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-9", finding("nine"))
            ),
            fixture(&AUDIT_7, "audit", 1, agent("A7")),
            fixture(&VERIFY_7, "verify", 1, agent("V7")),
            fixture(&VERIFY_9, "verify", 1, agent("V9")),
            fixture(&AUDIT_9, "audit", 1, agent("A9")),
            fixture(&[], "research", 1, agent("Research finished.")),
            fixture(&[], "research", 1, close("finding")),
        ]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::AwaitingFixture);
    assert_eq!(codes(&run.response), ["duplicate-signal"]);
    assert_eq!(
        run.evaluation
            .deliveries
            .iter()
            .map(|delivery| (delivery.item_key.as_str(), delivery.subscriber.as_str()))
            .collect::<Vec<_>>(),
        [
            ("F-9", "audit"),
            ("F-9", "verify"),
            ("F-7", "audit"),
            ("F-7", "verify")
        ]
    );
    let summary = operation(&run.response, "sim/2");
    assert_eq!(
        summary.data["audited"],
        json!([{ "key": "F-9", "value": "A9" }, { "key": "F-7", "value": "A7" }])
    );
    assert_eq!(
        summary.data["verified"],
        json!([{ "key": "F-9", "value": "V9" }, { "key": "F-7", "value": "V7" }])
    );
}

#[test]
fn the_same_key_with_different_data_is_a_conflict() {
    let run = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("claim seven"))
            ),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("a different claim"))
            ),
        ]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(codes(&run.response), ["signal-conflict"]);
}

#[test]
fn the_join_waits_for_close_and_for_every_queued_item() {
    let run = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(&[], "research", 1, agent("Research finished.")),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("added by an operator"))
            ),
            fixture(&VERIFY_7, "verify", 1, agent("V7")),
            fixture(&AUDIT_7, "audit", 1, agent("A7")),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::AwaitingFixture);
    assert!(
        response
            .trace
            .iter()
            .all(|operation| operation.action_id != "summary")
    );
    assert_eq!(response.pending.len(), 1);
    assert_eq!(response.pending[0].operation_id, "sim/1");
    assert_eq!(
        response.pending[0].accepts,
        [
            WorkflowObservationKind::Signal,
            WorkflowObservationKind::Close
        ]
    );

    let queued = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("claim seven"))
            ),
            fixture(&[], "research", 1, agent("Research finished.")),
            fixture(&[], "research", 1, close("finding")),
            fixture(&AUDIT_7, "audit", 1, agent("A7")),
        ]),
    ));
    assert_status(&queued.response, WorkflowSimulationStatus::AwaitingFixture);
    let pending: Vec<&str> = queued
        .response
        .pending
        .iter()
        .map(|pending| pending.operation_id.as_str())
        .collect();
    assert_eq!(pending, ["sim/1:verify:F-7/1"]);
}

#[test]
fn zero_items_after_a_confirmed_close_is_an_empty_collection() {
    let run = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(&[], "research", 1, agent("Nothing found.")),
            fixture(&[], "research", 1, close("finding")),
            fixture(&[], "summary", 1, agent("Empty summary.")),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        operation(response, "sim/2").data,
        [
            ("audited".to_owned(), json!([])),
            ("verified".to_owned(), json!([]))
        ]
        .into()
    );
    assert_eq!(
        operation(response, "sim/2").causes,
        [WorkflowCause::Join {
            group_id: "sim/1".to_owned(),
            member_refs: Vec::new(),
        }]
    );
}

#[test]
fn a_failed_producer_is_not_an_empty_collection() {
    let run = simulate(&request(
        FAN_OUT,
        json!({ "topic": "synthetic topic" }),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", finding("claim seven"))
            ),
            fixture(&VERIFY_7, "verify", 1, agent("V7")),
            fixture(&AUDIT_7, "audit", 1, agent("A7")),
            fixture(
                &[],
                "research",
                1,
                failure("The synthetic producer failed.")
            ),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Failed);
    assert_eq!(
        operation(response, "sim/1").attempts[0].reason.as_deref(),
        Some("The synthetic producer failed.")
    );
    assert_eq!(
        operation(response, "sim/1").status,
        WorkflowOperationStatus::Failed
    );
    assert!(
        response
            .trace
            .iter()
            .all(|operation| operation.action_id != "summary")
    );
    assert_eq!(response.result, None);
}

#[test]
fn a_close_before_the_producer_completes_or_a_missing_capture_is_rejected() {
    for (scenario, code) in [
        (
            json!([fixture(&[], "research", 1, close("finding"))]),
            "observation-rejected",
        ),
        (
            json!([fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", json!({}))
            )]),
            "observation-rejected",
        ),
        (
            json!([fixture(
                &[],
                "research",
                1,
                signal("other", "F-7", finding("x"))
            )]),
            "observation-rejected",
        ),
    ] {
        let run = simulate(&request(
            FAN_OUT,
            json!({ "topic": "synthetic topic" }),
            scenario,
        ));
        assert_status(&run.response, WorkflowSimulationStatus::Invalid);
        assert_eq!(codes(&run.response), [code]);
        assert!(
            run.response
                .trace
                .iter()
                .all(|operation| operation.action_id == "research"),
            "{:#?}",
            run.response.trace
        );
    }
}

#[test]
fn a_consumer_without_operations_still_settles_its_delivery() {
    let source = r#"
research = agent(name="research", prompt="Find claims.", signals={"finding": {"claim": "text"}})

async def run(wf, inputs):
    async def count(branch, item):
        return len(item["data"]["claim"])
    seen = await wf.each(research, "finding", {}, {"count": count})
    return seen["count"]

workflow(name="Sample", run=run)
"#;
    let run = simulate(&request(
        source,
        json!({}),
        json!([
            fixture(&[], "research", 1, signal("finding", "F-1", finding("abc"))),
            fixture(&[], "research", 1, agent("done")),
            fixture(&[], "research", 1, close("finding")),
        ]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        run.response.result,
        Some(json!([{ "key": "F-1", "value": 3 }]))
    );
    assert_eq!(run.evaluation.deliveries.len(), 1);
    assert!(run.evaluation.deliveries[0].settled);
    assert_eq!(run.evaluation.deliveries[0].branch_path, ["1:count:F-1"]);
}

#[test]
fn successive_groups_with_the_same_names_do_not_collide() {
    let source = r#"
step = agent(name="step", prompt="Step.")

async def run(wf, inputs):
    async def a(branch):
        return (await branch.run(step, {"round": number}))["text"]
    number = 1
    first = await wf.parallel({"a": a})
    number = 2
    second = await wf.parallel({"a": a})
    return [first["a"], second["a"]]

workflow(name="Sample", run=run)
"#;
    let run = simulate(&request(
        source,
        json!({}),
        json!([
            fixture(&["1:a"], "step", 1, agent("one")),
            fixture(&["2:a"], "step", 1, agent("two")),
        ]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(ids(&run.response), ["sim/1:a/1", "sim/2:a/1"]);
    assert_eq!(run.response.result, Some(json!(["one", "two"])));
}

#[test]
fn check_signal_applies_the_same_item_validation_as_replay() {
    let response = garcon_workflows::validate(
        &garcon_contract::workflows::WorkflowValidateRequest {
            draft_revision: 1,
            bundle: request(FAN_OUT, json!({}), json!([])).bundle,
        },
        &garcon_workflows::Interrupt::new(),
    );
    let program = response.program.expect("the fan-out program loads");
    let data = |value: serde_json::Value| -> garcon_contract::workflows::WorkflowData {
        serde_json::from_value(value).expect("a record")
    };
    assert_eq!(
        garcon_workflows::check_signal(&program, "research", "finding", "F-7", &data(finding("c"))),
        Ok(())
    );
    for (action, signal_id, key, item) in [
        ("research", "other", "F-7", finding("c")),
        ("verify", "finding", "F-7", finding("c")),
        ("research", "finding", "", finding("c")),
        ("research", "finding", "F-7", json!({})),
        ("research", "finding", "F-7", json!({ "claim": 7 })),
        (
            "research",
            "finding",
            "F-7",
            json!({ "claim": "c", "extra": true }),
        ),
        (
            "research",
            "finding",
            "F-7",
            finding(&"x".repeat(300 << 10)),
        ),
    ] {
        assert!(
            garcon_workflows::check_signal(&program, action, signal_id, key, &data(item)).is_err(),
            "{action} {signal_id} {key:?}"
        );
    }
}

#[test]
fn subscribers_receive_independent_nested_signal_data_before_their_first_await() {
    let source = r#"
research = agent(name="research", prompt="Find.", signals={"finding": {"details": "json"}})
check = agent(name="check", prompt="Check.")

async def run(wf, inputs):
    order = []

    async def change(branch, item):
        item["data"]["details"]["labels"][0] = "edited"
        order.append("change")
        await branch.run(check, item["data"])

    async def observe(branch, item):
        order.append("observe")
        await branch.run(check, item["data"])

    await wf.each(research, "finding", {}, {"change": change, "observe": observe})
    return order

workflow(name="Isolated subscribers", run=run)
"#;
    let original = json!({"details":{"labels":["original"]}});
    let scenario = request(
        source,
        json!({}),
        json!([
            fixture(&[], "research", 1, signal("finding", "F", original.clone())),
            fixture(&["1:observe:F"], "check", 1, agent("observed")),
            fixture(&["1:change:F"], "check", 1, agent("changed")),
            fixture(&[], "research", 1, agent("done")),
            fixture(&[], "research", 1, close("finding")),
        ]),
    );
    let run = simulate(&scenario);
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(run.response.result, Some(json!(["change", "observe"])));
    assert_eq!(
        operation(&run.response, "sim/1:change:F/1").data["details"],
        json!({"labels":["edited"]})
    );
    assert_eq!(
        operation(&run.response, "sim/1:observe:F/1").data["details"],
        original["details"]
    );
}
