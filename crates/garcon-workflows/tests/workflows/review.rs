use garcon_contract::workflows::{
    WorkflowCause, WorkflowObservationKind, WorkflowOperationKind, WorkflowOperationStatus,
    WorkflowSimulationStatus,
};
use garcon_workflows::{Interrupt, Limits, run_simulation};
use serde_json::json;

use crate::support::*;

#[test]
fn response_only_matches_full_simulation_for_both_review_flows() {
    let inputs = json!({ "topic": "synthetic" });
    let draft = fixture(&[], "write", 1, agent("Draft"));
    let approve = fixture(&[], "review", 1, decision("approved", json!({})));
    let rejected = fixture(&[], "review", 1, agent("Not a decision"));
    let simple = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write", data=inputs)
    verdict = await wf.ask("Review.", name="review", choices=[
        {"id": "approved"},
        {"id": "changes_requested", "fields": {"feedback": "text"}}
    ], data={"text": draft["text"]})
    return {"draft": draft["text"], "verdict": verdict["choice"]}

workflow(name="Sample", run=run, inputs={"topic": "text"})
"#;
    for source in [REVIEW_LOOP, simple] {
        let complete = request(source, inputs.clone(), json!([draft, approve, approve]));
        let pending = request(source, inputs.clone(), json!([draft]));
        let rejected = request(source, inputs.clone(), json!([draft, rejected, approve]));
        let syntax = request("return !", json!({}), json!([]));
        let mut missing = pending.clone();
        missing.bundle.entry = "absent.py".into();
        let mut excessive = pending.clone();
        excessive
            .scenario
            .resize(Limits::SERVER.max_fixtures + 1, pending.scenario[0].clone());
        let limited = request_with_limit(source, inputs.clone(), json!([draft, approve]), 1);
        use WorkflowSimulationStatus::{AwaitingFixture, BudgetLimited, Completed, Invalid};
        for (request, status, diagnostic, unused, applied) in [
            (complete, Completed, None, 1, 2),
            (limited, BudgetLimited, Some("operation-budget"), 1, 1),
            (pending, AwaitingFixture, None, 0, 1),
            (rejected, Invalid, Some("observation-rejected"), 1, 1),
            (syntax, Invalid, Some("syntax"), 0, 0),
            (missing, Invalid, Some("bundle-missing-entry"), 0, 0),
            (excessive, Invalid, Some("fixture-limit"), 0, 0),
        ] {
            let interrupt = Interrupt::new();
            let full = run_simulation(&request, &interrupt);
            assert_status(&full.response, status);
            assert_eq!(codes(&full.response), diagnostic.as_slice());
            assert_eq!(full.response.unused_fixtures.len(), unused);
            assert_eq!(full.evaluation.applied, applied);
            assert_eq!(full.prefix.journal.len(), applied);
            assert_eq!(
                garcon_workflows::simulate(&request, &interrupt),
                full.response
            );
        }
    }
}

#[test]
fn immediate_approval_runs_one_agent_and_returns_its_draft() {
    let run = simulate(&request(
        REVIEW_LOOP,
        json!({ "topic": "the synthetic widget" }),
        json!([
            fixture(&[], "write", 1, agent("Draft A")),
            fixture(&[], "review", 1, decision("approved", json!({}))),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Completed);
    assert_eq!(ids(response), ["sim/1", "sim/2"]);
    let write = operation(response, "sim/1");
    assert_eq!(write.kind, WorkflowOperationKind::Agent);
    assert_eq!(write.data["data"], json!({"topic":"the synthetic widget"}));
    assert_eq!(write.causes, [WorkflowCause::Entry]);
    assert_eq!(
        response.result,
        Some(
            json!({ "kind":"chat","delivery":"started","status":"completed","error":null,"turn_id":"sim-turn:sim/1:1","text": "Draft A", "chat_id": "sim:sim/1:1", "checkpoint": { "$checkpoint": "sim/1" } })
        )
    );
    assert!(response.pending.is_empty());
    assert!(response.unused_fixtures.is_empty());
}

#[test]
fn two_rejections_fork_each_new_draft_from_the_previous_one() {
    let run = simulate(&request(
        REVIEW_LOOP,
        json!({ "topic": "the synthetic widget" }),
        json!([
            fixture(&[], "write", 1, agent("Draft A")),
            fixture(
                &[],
                "review",
                1,
                decision("changes_requested", json!({ "feedback": "Shorter." }))
            ),
            fixture(&[], "fix", 1, agent("Draft B")),
            fixture(
                &[],
                "review",
                2,
                decision("changes_requested", json!({ "feedback": "Add a date." }))
            ),
            fixture(&[], "fix", 2, agent("Draft C")),
            fixture(&[], "review", 3, decision("approved", json!({}))),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        ids(response),
        ["sim/1", "sim/2", "sim/3", "sim/4", "sim/5", "sim/6"]
    );
    let agents: Vec<_> = response
        .trace
        .iter()
        .filter(|operation| operation.action_id != "review")
        .map(|operation| {
            (
                operation.id.as_str(),
                operation.kind,
                operation.fork_from.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        agents,
        [
            ("sim/1", WorkflowOperationKind::Agent, None),
            ("sim/3", WorkflowOperationKind::Fork, Some("sim/1")),
            ("sim/5", WorkflowOperationKind::Fork, Some("sim/3")),
        ]
    );
    let first_fix = operation(response, "sim/3");
    assert_eq!(first_fix.data["data"], json!({"feedback":"Shorter."}));
    assert_eq!(
        first_fix.causes,
        [WorkflowCause::Choice {
            operation_id: "sim/2".to_owned(),
            choice_id: "changes_requested".to_owned(),
        }]
    );
    assert_eq!(
        operation(response, "sim/4").causes,
        [WorkflowCause::Completion {
            operation_id: "sim/3".to_owned()
        }]
    );
    let reviews: Vec<u32> = response
        .trace
        .iter()
        .filter(|operation| operation.action_id == "review")
        .map(|operation| operation.occurrence)
        .collect();
    assert_eq!(reviews, [1, 2, 3]);
    assert_eq!(
        operation(response, "sim/6").result,
        Some(json!({ "choice": "approved" }))
    );
    assert_eq!(
        response.result,
        Some(
            json!({ "kind":"chat","delivery":"started","status":"completed","error":null,"turn_id":"sim-turn:sim/5:1","text": "Draft C", "chat_id": "sim:sim/5:1", "checkpoint": { "$checkpoint": "sim/5" } })
        )
    );
}

#[test]
fn a_missing_response_pauses_at_the_exact_operation() {
    let run = simulate(&request(
        REVIEW_LOOP,
        json!({ "topic": "the synthetic widget" }),
        json!([fixture(&[], "write", 1, agent("Draft A"))]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::AwaitingFixture);
    assert_eq!(response.pending.len(), 1);
    let pending = &response.pending[0];
    assert_eq!(pending.operation_id, "sim/2");
    assert_eq!(pending.action_id, "review");
    assert_eq!(pending.occurrence, 1);
    assert!(pending.branch_path.is_empty());
    assert_eq!(pending.kind, WorkflowOperationKind::UserDecision);
    assert_eq!(
        pending
            .choices
            .iter()
            .map(|choice| choice.id.as_str())
            .collect::<Vec<_>>(),
        ["approved", "changes_requested"]
    );
    assert_eq!(
        pending.accepts,
        [
            WorkflowObservationKind::Decision,
            WorkflowObservationKind::Failure,
            WorkflowObservationKind::Unknown,
            WorkflowObservationKind::Stopped,
        ]
    );
    assert_eq!(
        operation(response, "sim/2").status,
        WorkflowOperationStatus::Pending
    );
    assert_eq!(response.result, None);
}

#[test]
fn endless_rejections_stop_at_the_budget_and_keep_the_next_fix_and_its_feedback() {
    let mut scenario = vec![fixture(&[], "write", 1, agent("Draft 0"))];
    for pass in 1..=10u32 {
        scenario.push(fixture(
            &[],
            "review",
            pass,
            decision(
                "changes_requested",
                json!({ "feedback": format!("Pass {pass}.") }),
            ),
        ));
        scenario.push(fixture(&[], "fix", pass, agent(&format!("Draft {pass}"))));
    }
    let run = simulate(&request_with_limit(
        REVIEW_LOOP,
        json!({ "topic": "the synthetic widget" }),
        json!(scenario),
        4,
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::BudgetLimited);
    assert_eq!(ids(response), ["sim/1", "sim/2", "sim/3", "sim/4", "sim/5"]);
    let limited = operation(response, "sim/5");
    assert_eq!(limited.status, WorkflowOperationStatus::BudgetLimited);
    assert_eq!(limited.action_id, "fix");
    assert_eq!(limited.data["data"], json!({"feedback":"Pass 2."}));
    assert_eq!(limited.fork_from.as_deref(), Some("sim/3"));
    assert!(limited.attempts.is_empty());
    assert!(response.pending.is_empty());
    assert_eq!(codes(response), ["operation-budget"]);
    assert_eq!(response.unused_fixtures.len(), 17);
    assert_eq!(response.unused_fixtures[0].index, 4);
}

const TWO_CHAINS: &str = r#"
async def write_draft(wf, data):
    return await wf.start_chat_blocking("Draft.", name="write", data=data)

async def review_draft(wf, data):
    return await wf.ask("Review.", name="review", choices=[
        {"id": "approved"},
        {"id": "changes_requested", "fields": {"feedback": "text"}}
    ], data=data)

async def revise_draft(wf, point, data):
    return await wf.fork(point, "Fix.", name="fix", data=data)

async def run(wf, inputs):
    async def english(branch):
        draft = await write_draft(branch, {"language": "en"})
        while True:
            verdict = await review_draft(branch, {"text": draft["text"]})
            if verdict["choice"] == "approved":
                return draft
            draft = await revise_draft(branch, draft["checkpoint"], {"feedback": verdict["feedback"]})

    async def french(branch):
        draft = await write_draft(branch, {"language": "fr"})
        while True:
            verdict = await review_draft(branch, {"text": draft["text"]})
            if verdict["choice"] == "approved":
                return draft
            draft = await revise_draft(branch, draft["checkpoint"], {"feedback": verdict["feedback"]})

    drafts = await wf.parallel({"english": english, "french": french})
    return {"english": drafts["english"]["text"], "french": drafts["french"]["text"]}

workflow(name="Sample", run=run)
"#;

#[test]
fn two_concurrent_chains_keep_separate_branches_and_lineage_in_any_completion_order() {
    let en = ["1:english"];
    let fr = ["1:french"];
    let interleaved = json!([
        fixture(&fr, "write", 1, agent("FR 1")),
        fixture(&en, "write", 1, agent("EN 1")),
        fixture(
            &en,
            "review",
            1,
            decision("changes_requested", json!({ "feedback": "en" }))
        ),
        fixture(&fr, "review", 1, decision("approved", json!({}))),
        fixture(&en, "fix", 1, agent("EN 2")),
        fixture(&en, "review", 2, decision("approved", json!({}))),
    ]);
    let run = simulate(&request(TWO_CHAINS, json!({}), interleaved));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Completed);
    let english_fix = response
        .trace
        .iter()
        .find(|operation| operation.action_id == "fix")
        .expect("one fix");
    assert_eq!(english_fix.branch_path, ["1:english"]);
    assert_eq!(english_fix.id, "sim/1:english/3");
    assert_eq!(english_fix.fork_from.as_deref(), Some("sim/1:english/1"));
    assert_eq!(
        response
            .trace
            .iter()
            .filter(|operation| operation.branch_path == ["1:french"])
            .count(),
        2
    );
    assert_eq!(
        response.result,
        Some(json!({ "english": "EN 2", "french": "FR 1" }))
    );

    let sequential = json!([
        fixture(&en, "write", 1, agent("EN 1")),
        fixture(
            &en,
            "review",
            1,
            decision("changes_requested", json!({ "feedback": "en" }))
        ),
        fixture(&en, "fix", 1, agent("EN 2")),
        fixture(&en, "review", 2, decision("approved", json!({}))),
        fixture(&fr, "write", 1, agent("FR 1")),
        fixture(&fr, "review", 1, decision("approved", json!({}))),
    ]);
    let reordered = simulate(&request(TWO_CHAINS, json!({}), sequential));
    assert_status(&reordered.response, WorkflowSimulationStatus::Completed);
    let lineage = |response: &garcon_contract::workflows::WorkflowSimulateResponse| {
        let mut edges: Vec<(String, Option<String>)> = response
            .trace
            .iter()
            .map(|operation| (operation.id.clone(), operation.fork_from.clone()))
            .collect();
        edges.sort();
        edges
    };
    assert_eq!(lineage(&run.response), lineage(&reordered.response));
    let join = reordered
        .response
        .trace
        .iter()
        .find(|operation| operation.id == "sim/1:english/1")
        .expect("english write");
    assert_eq!(join.causes, [WorkflowCause::Entry]);
}

#[test]
fn a_rejection_in_one_chain_does_not_advance_the_other() {
    let run = simulate(&request(
        TWO_CHAINS,
        json!({}),
        json!([
            fixture(&["1:english"], "write", 1, agent("EN 1")),
            fixture(&["1:french"], "write", 1, agent("FR 1")),
            fixture(
                &["1:english"],
                "review",
                1,
                decision("changes_requested", json!({ "feedback": "en" }))
            ),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::AwaitingFixture);
    let pending: Vec<(&str, &str)> = response
        .pending
        .iter()
        .map(|pending| (pending.operation_id.as_str(), pending.action_id.as_str()))
        .collect();
    assert_eq!(
        pending,
        [("sim/1:french/2", "review"), ("sim/1:english/3", "fix")]
    );
}

#[test]
fn forking_the_same_checkpoint_twice_makes_siblings() {
    let source = r#"
async def revise_draft(wf, point, data):
    return await wf.fork(point, "Fix.", name="fix", data=data)

async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write")
    a = await revise_draft(wf, draft["checkpoint"], {"tone": "formal"})
    b = await revise_draft(wf, draft["checkpoint"], {"tone": "casual"})
    return [a["text"], b["text"]]

workflow(name="Sample", run=run)
"#;
    let run = simulate(&request(
        source,
        json!({}),
        json!([
            fixture(&[], "write", 1, agent("A")),
            fixture(&[], "fix", 1, agent("B")),
            fixture(&[], "fix", 2, agent("C")),
        ]),
    ));
    let response = &run.response;
    assert_status(response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        operation(response, "sim/2").fork_from.as_deref(),
        Some("sim/1")
    );
    assert_eq!(
        operation(response, "sim/3").fork_from.as_deref(),
        Some("sim/1")
    );
    assert_eq!(response.result, Some(json!(["B", "C"])));
}

#[test]
fn shell_and_agent_evidence_settle_like_live_settlement() {
    let source = r#"
async def run(wf, inputs):
    result = await wf.run_shell_blocking("bin/check", name="check", data={"files": ["a.txt", "b.txt"], "options": {"strict": True, "depth": 2}})
    return (await wf.start_chat_blocking("Report.", name="report", data={"output": result["output"]}))["text"]

workflow(name="Sample", run=run)
"#;
    let shell = |code: i32, complete: bool| json!({ "shell": { "exitCode": code, "output": "synthetic output", "complete": complete } });
    let success = simulate(&request(
        source,
        json!({}),
        json!([
            fixture(&[], "check", 1, shell(0, true)),
            fixture(&[], "report", 1, agent("Report.")),
        ]),
    ));
    assert_status(&success.response, WorkflowSimulationStatus::Completed);
    let check = operation(&success.response, "sim/1");
    assert_eq!(check.kind, WorkflowOperationKind::Shell);
    assert_eq!(
        check.data["data"],
        json!({"files":["a.txt","b.txt"],"options":{"depth":2,"strict":true}})
    );
    assert_eq!(
        check.result,
        Some(
            json!({ "kind":"shell","chat_id":"sim:sim/1:1","turn_id":"sim-turn:sim/1:1","delivery":"started","status":"completed","error":null,"exit_code": 0, "output": "synthetic output", "complete": true })
        )
    );
    for (observation, status, operation_status, reason) in [
        (
            shell(3, true),
            WorkflowSimulationStatus::Failed,
            WorkflowOperationStatus::Failed,
            "The command ended unsuccessfully.",
        ),
        (
            shell(0, false),
            WorkflowSimulationStatus::Unknown,
            WorkflowOperationStatus::Unknown,
            "The command has no confirmed successful exit with complete output.",
        ),
    ] {
        let run = simulate(&request(
            source,
            json!({}),
            json!([fixture(&[], "check", 1, observation)]),
        ));
        assert_status(&run.response, status);
        assert_eq!(ids(&run.response), ["sim/1"]);
        let check = operation(&run.response, "sim/1");
        assert_eq!(check.status, operation_status);
        assert_eq!(check.result, None);
        assert_eq!(check.attempts[0].reason.as_deref(), Some(reason));
        assert!(
            serde_json::to_value(&check.attempts[0])
                .unwrap()
                .get("outstandingUnknown")
                .is_none()
        );
    }
    for text in ["", " \n\t"] {
        let blank = simulate(&request(
            REVIEW_LOOP,
            json!({ "topic": "synthetic" }),
            json!([
                fixture(&[], "write", 1, agent(text)),
                fixture(&[], "review", 1, decision("approved", json!({})))
            ]),
        ));
        assert_status(&blank.response, WorkflowSimulationStatus::Completed);
        assert_eq!(blank.response.result.unwrap()["text"], text);
    }
}

#[test]
fn many_pending_asks_of_one_wide_decision_stay_within_the_pending_budget() {
    let source = r#"
async def run(wf, inputs):
    async def ask(branch):
        return await branch.ask("Review.", name="review", choices=CHOICES)
    await wf.parallel({MEMBERS})

workflow(name="Sample", run=run)
"#;
    let fields = (0..40)
        .map(|i| format!("'reviewer_feedback_for_the_requested_revision_field_{i:04}': 'text'"))
        .collect::<Vec<_>>()
        .join(",");
    let choices = (0..120)
        .map(|i| format!("{{'id':'choice_{i}', 'fields':{{{fields}}}}}"))
        .collect::<Vec<_>>()
        .join(",");
    let source = source
        .replace("MEMBERS", &parallel_members(600, "ask"))
        .replace("CHOICES", &format!("[{choices}]"));
    let request = request_with_limit(&source, json!({}), json!([]), 1_000);
    let run = simulate(&request);
    let response = &run.response;
    assert_eq!(
        &garcon_workflows::simulate(&request, &Interrupt::new()),
        response
    );
    assert_status(response, WorkflowSimulationStatus::AwaitingFixture);
    assert_eq!(run.evaluation.frontier().count(), 600);
    let shared = serde_json::to_string(&response.pending[0].choices)
        .map(|encoded| encoded.len())
        .unwrap_or(0);
    assert!(shared > 300_000, "{shared}");
    assert!(response.truncated);
    assert!(!response.pending.is_empty());
    assert!(response.pending.len() * shared <= garcon_workflows::MAX_PENDING_BYTES);
    assert!(codes(response).contains(&"pending-truncated".to_owned()));
    let encoded = serde_json::to_string(response)
        .map(|text| text.len())
        .unwrap_or(usize::MAX);
    assert!(encoded < 4 << 20, "{encoded}");
}
