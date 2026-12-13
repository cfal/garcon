use garcon_contract::workflows::{
    WorkflowCause, WorkflowObservationKind, WorkflowOperationKind, WorkflowOperationStatus,
    WorkflowSemanticsVersion, WorkflowSimulationStatus,
};
use garcon_workflows::{Interrupt, Limits, run_simulation};
use serde_json::json;

use crate::support::*;

#[test]
fn response_only_matches_full_simulation_for_both_semantics_versions() {
    let inputs = json!({ "topic": "synthetic" });
    let draft = fixture(&[], "write", 1, agent("Draft"));
    let approve = fixture(&[], "review", 1, decision("approved", json!({})));
    let rejected = fixture(&[], "review", 1, agent("Not a decision"));
    let v2 = r#"
local writer = agent { name = "write", prompt = "Draft." }
local review = user_decision { name = "review", prompt = "Approve?", choices = {{ id = "approved" }} }
return workflow { name = "Sample review", inputs = { topic = "text" }, run = function(wf, inputs)
  local draft = writer:run { topic = inputs.topic }
  local verdict = review:ask { text = draft.text }
  return { draft = draft.text, verdict = verdict.choice }
end }
"#;
    for (version, source) in [
        (WorkflowSemanticsVersion::V1, REVIEW_LOOP),
        (WorkflowSemanticsVersion::V2, v2),
    ] {
        let complete = request(source, inputs.clone(), json!([draft, approve, approve]));
        let pending = request(source, inputs.clone(), json!([draft]));
        let rejected = request(source, inputs.clone(), json!([draft, rejected, approve]));
        let syntax = request("return !", json!({}), json!([]));
        let mut missing = pending.clone();
        missing.bundle.entry = "absent.lua".into();
        let mut excessive = pending.clone();
        excessive
            .scenario
            .resize(Limits::SERVER.max_fixtures + 1, pending.scenario[0].clone());
        let limited = request_with_limit(source, inputs.clone(), json!([draft, approve]), 1);
        use WorkflowSimulationStatus::{AwaitingFixture, BudgetLimited, Completed, Invalid};
        for (mut request, status, diagnostic, unused, applied) in [
            (complete, Completed, None, 1, 2),
            (limited, BudgetLimited, Some("operation-budget"), 1, 1),
            (pending, AwaitingFixture, None, 0, 1),
            (rejected, Invalid, Some("observation-rejected"), 1, 1),
            (syntax, Invalid, Some("lua-syntax"), 0, 0),
            (missing, Invalid, Some("bundle-missing-entry"), 0, 0),
            (excessive, Invalid, Some("fixture-limit"), 0, 0),
        ] {
            request.bundle.semantics_version = version;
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
    assert_eq!(
        write.data,
        [("topic".to_owned(), json!("the synthetic widget"))].into()
    );
    assert_eq!(write.causes, [WorkflowCause::Entry]);
    assert_eq!(
        response.result,
        Some(json!({ "text": "Draft A", "checkpoint": { "$checkpoint": "sim/1" } }))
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
    assert_eq!(
        first_fix.data,
        [("feedback".to_owned(), json!("Shorter."))].into()
    );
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
        Some(json!({ "text": "Draft C", "checkpoint": { "$checkpoint": "sim/5" } }))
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
    assert_eq!(
        limited.data,
        [("feedback".to_owned(), json!("Pass 2."))].into()
    );
    assert_eq!(limited.fork_from.as_deref(), Some("sim/3"));
    assert!(limited.attempts.is_empty());
    assert!(response.pending.is_empty());
    assert_eq!(codes(response), ["operation-budget"]);
    assert_eq!(response.unused_fixtures.len(), 17);
    assert_eq!(response.unused_fixtures[0].index, 4);
}

const TWO_CHAINS: &str = r#"
local writer = agent { id = "write", prompt = "Draft the note." }
local fixer = agent { id = "fix", fork_sources = { "write", "fix" }, prompt = "Revise." }
local review = user_decision {
  id = "review", prompt = "Review.",
  choices = { { id = "approved" }, { id = "changes_requested", fields = { feedback = "text" } } }
}

local function chain(language)
  local draft = writer:run { language = language }
  while true do
    local verdict = review:ask { text = draft.text }
    if verdict.choice == "approved" then return draft end
    draft = fixer:fork(draft.checkpoint, { feedback = verdict.feedback })
  end
end

return workflow {
  name = "Two review chains",
  run = function(wf)
    local drafts = wf:parallel {
      english = function() return chain("en") end,
      french = function() return chain("fr") end,
    }
    return { english = drafts.english.text, french = drafts.french.text }
  end
}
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
local writer = agent { id = "write", prompt = "Draft." }
local fixer = agent { id = "fix", fork_sources = { "write" }, prompt = "Revise." }
return workflow {
  name = "Siblings",
  run = function(wf)
    local draft = writer:run {}
    local a = fixer:fork(draft.checkpoint, { tone = "formal" })
    local b = fixer:fork(draft.checkpoint, { tone = "casual" })
    return { a.text, b.text }
  end
}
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
local check = shell { id = "check", script = "bin/check" }
local report = agent { id = "report", prompt = "Report." }
return workflow {
  name = "Shell",
  run = function(wf)
    local result = check:run { files = { "a.txt", "b.txt" }, options = { strict = true, depth = 2 } }
    return report:run({ output = result.output }).text
  end
}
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
        check.data,
        [
            ("files".to_owned(), json!(["a.txt", "b.txt"])),
            ("options".to_owned(), json!({ "depth": 2, "strict": true })),
        ]
        .into()
    );
    assert_eq!(
        check.result,
        Some(json!({ "exit_code": 0, "output": "synthetic output", "complete": true }))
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
    let blank = simulate(&request(
        REVIEW_LOOP,
        json!({ "topic": "synthetic" }),
        json!([fixture(&[], "write", 1, agent(" \n\t"))]),
    ));
    assert_status(&blank.response, WorkflowSimulationStatus::Unknown);
    assert_eq!(ids(&blank.response), ["sim/1"]);
    assert_eq!(
        operation(&blank.response, "sim/1").attempts[0]
            .reason
            .as_deref(),
        Some("The settled turn has no required answer text.")
    );
}

#[test]
fn many_pending_asks_of_one_wide_decision_stay_within_the_pending_budget() {
    let source = r#"
local choices = {}
for c = 1, 120 do
  local fields = {}
  for f = 1, 200 do fields["field_" .. f] = "text" end
  choices[c] = { id = "choice_" .. c, fields = fields }
end
local review = user_decision { id = "review", prompt = "Review.", choices = choices }
return workflow {
  name = "Wide asks",
  run = function(wf)
    local members = {}
    for i = 1, 600 do members["m" .. i] = function() return review:ask {} end end
    wf:parallel(members)
  end
}
"#;
    let request = request_with_limit(source, json!({}), json!([]), 1_000);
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
