use std::collections::BTreeMap;
use std::time::Instant;

use garcon_contract::{
    chat_id::ChatId,
    workflows::{
        WorkflowBundle, WorkflowObservation, WorkflowObservationKind, WorkflowOperationStatus,
        WorkflowSemanticsVersion, WorkflowSimulateRequest, WorkflowSimulationStatus,
    },
};
use garcon_workflows::{
    Bundle, CheckpointOrigin, Domain, Evaluation, EvaluationRequest, EvaluationStatus, Interrupt,
    JournalEntry, Limits, ReplayPrefix, evaluate,
};
use serde_json::{Value, json};

use crate::support::*;

fn bundle_for(request: &WorkflowSimulateRequest) -> Bundle {
    Bundle::capture(&request.bundle, &Limits::SERVER).expect("valid bundle")
}

fn replay(request: &WorkflowSimulateRequest, domain: Domain, prefix: &ReplayPrefix) -> Evaluation {
    evaluate(EvaluationRequest {
        bundle: &bundle_for(request),
        inputs: &request.inputs,
        domain,
        prefix,
        limits: &Limits::with_max_operations(request.limits.max_operations),
        interrupt: &Interrupt::new(),
    })
}

fn live() -> Domain {
    Domain::Live {
        run_id: "run-1".to_owned(),
        launch_digest: "sha256:synthetic-launch".to_owned(),
    }
}

fn observation(value: Value) -> WorkflowObservation {
    serde_json::from_value(value).expect("a well-formed observation")
}

fn assert_same_history(left: &Evaluation, right: &Evaluation) {
    assert_eq!(left.status, right.status);
    assert_eq!(left.result, right.result);
    assert_eq!(left.deliveries, right.deliveries);
    assert_eq!(left.operations.len(), right.operations.len());
    for (left, right) in left.operations.iter().zip(&right.operations) {
        assert_eq!(left, right);
    }
}

fn review_scenario() -> WorkflowSimulateRequest {
    request(
        REVIEW_LOOP,
        json!({ "topic": "synthetic" }),
        json!([
            fixture(&[], "write", 1, agent("A")),
            fixture(
                &[],
                "review",
                1,
                decision("changes_requested", json!({ "feedback": "1" }))
            ),
            fixture(&[], "fix", 1, agent("B")),
            fixture(
                &[],
                "review",
                2,
                decision("changes_requested", json!({ "feedback": "2" }))
            ),
            fixture(&[], "fix", 2, agent("C")),
            fixture(&[], "review", 3, decision("approved", json!({}))),
        ]),
    )
}

fn fan_out_scenario() -> WorkflowSimulateRequest {
    request(
        FAN_OUT,
        json!({ "topic": "synthetic" }),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-7", json!({ "claim": "7" }))
            ),
            fixture(&["1:verify:F-7"], "verify", 1, agent("V7")),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F-9", json!({ "claim": "9" }))
            ),
            fixture(&["1:audit:F-9"], "audit", 1, agent("A9")),
            fixture(&["1:audit:F-7"], "audit", 1, agent("A7")),
            fixture(&[], "research", 1, agent("done")),
            fixture(&["1:verify:F-9"], "verify", 1, agent("V9")),
            fixture(&[], "research", 1, close("finding")),
            fixture(&[], "summary", 1, agent("S")),
        ]),
    )
}

#[test]
fn replaying_a_simulation_journal_in_a_fresh_vm_reproduces_the_history() {
    for scenario in [review_scenario(), fan_out_scenario()] {
        let run = simulate(&scenario);
        assert_status(&run.response, WorkflowSimulationStatus::Completed);
        let replayed = replay(&scenario, Domain::Simulation, &run.prefix);
        assert_eq!(replayed.applied, run.prefix.journal.len());
        assert_same_history(&run.evaluation, &replayed);
    }
}

#[test]
fn restarting_at_every_boundary_reproduces_intents_causes_and_lineage() {
    for scenario in [review_scenario(), fan_out_scenario()] {
        let run = simulate(&scenario);
        let complete: BTreeMap<_, _> = run
            .evaluation
            .operations
            .iter()
            .map(|operation| (operation.trace.id.clone(), operation))
            .collect();
        for boundary in 0..=run.prefix.journal.len() {
            let prefix = ReplayPrefix {
                intents: run.prefix.intents.clone(),
                journal: run.prefix.journal[..boundary].to_vec(),
            };
            let partial = replay(&scenario, Domain::Simulation, &prefix);
            assert!(
                matches!(
                    partial.status,
                    EvaluationStatus::Waiting | EvaluationStatus::Completed
                ),
                "boundary {boundary}: {:#?}",
                partial.diagnostics
            );
            for operation in &partial.operations {
                let finished = complete[&operation.trace.id];
                assert_eq!(operation.key, finished.key);
                assert_eq!(operation.intent, finished.intent);
                assert_eq!(operation.request, finished.request);
                assert_eq!(operation.trace.causes, finished.trace.causes);
                assert_eq!(operation.trace.fork_from, finished.trace.fork_from);
            }
            assert!(partial.frontier().count() > 0 || boundary == run.prefix.journal.len());
        }
    }
}

const SHARED_CAPTURES: &str = r#"
local writer = agent { id = "write", prompt = "Draft." }
local fixer = agent { id = "fix", fork_sources = { "write" }, prompt = "Fix." }
return workflow {
  name = "Shared captures",
  run = function(wf)
    local log = {}
    local latest
    wf:parallel {
      a = function() local draft = writer:run { part = "a" }; log[#log + 1] = "a"; latest = draft end,
      b = function() local draft = writer:run { part = "b" }; log[#log + 1] = "b"; latest = draft end,
    }
    local fixed = fixer:fork(latest.checkpoint, { order = table.concat(log, ",") })
    return { order = table.concat(log, ","), fixed = fixed.text }
  end
}
"#;

fn shared(first: &str, second: &str) -> WorkflowSimulateRequest {
    request(
        SHARED_CAPTURES,
        json!({}),
        json!([
            fixture(&[&format!("1:{first}")], "write", 1, agent(first)),
            fixture(&[&format!("1:{second}")], "write", 1, agent(second)),
            fixture(&[], "fix", 1, agent("fixed")),
        ]),
    )
}

#[test]
fn shared_captures_follow_the_journaled_completion_order_and_replay_exactly() {
    let b_first = shared("b", "a");
    let a_first = shared("a", "b");
    let b_run = simulate(&b_first);
    let a_run = simulate(&a_first);
    assert_eq!(
        b_run.response.result,
        Some(json!({ "order": "b,a", "fixed": "fixed" }))
    );
    assert_eq!(
        a_run.response.result,
        Some(json!({ "order": "a,b", "fixed": "fixed" }))
    );
    assert_eq!(
        operation(&b_run.response, "sim/2").fork_from.as_deref(),
        Some("sim/1:a/1")
    );
    assert_eq!(
        operation(&a_run.response, "sim/2").fork_from.as_deref(),
        Some("sim/1:b/1")
    );
    for (scenario, run) in [(&b_first, &b_run), (&a_first, &a_run)] {
        for boundary in 0..=run.prefix.journal.len() {
            let prefix = ReplayPrefix {
                intents: run.prefix.intents.clone(),
                journal: run.prefix.journal[..boundary].to_vec(),
            };
            let replayed = replay(scenario, Domain::Simulation, &prefix);
            assert!(
                replayed.diagnostics.is_empty(),
                "{:#?}",
                replayed.diagnostics
            );
        }
        assert_same_history(
            &run.evaluation,
            &replay(scenario, Domain::Simulation, &run.prefix),
        );
    }
    let crossed = ReplayPrefix {
        intents: b_run.prefix.intents.clone(),
        journal: a_run.prefix.journal.clone(),
    };
    let mismatch = replay(&a_first, Domain::Simulation, &crossed);
    assert_eq!(mismatch.status, EvaluationStatus::Invalid);
    assert_eq!(mismatch.diagnostics[0].code, "history-mismatch");
}

#[test]
fn a_changed_program_halts_on_recorded_history_instead_of_issuing_a_different_call() {
    let original = review_scenario();
    let run = simulate(&original);
    let changed_source = REVIEW_LOOP.replace("Revise the draft", "Rewrite the draft");
    let changed: WorkflowSimulateRequest = WorkflowSimulateRequest {
        bundle: WorkflowBundle {
            entry: "main.lua".into(),
            semantics_version: original.bundle.semantics_version,
            files: [("main.lua".to_owned(), changed_source)].into(),
        },
        ..original.clone()
    };
    let replayed = replay(&changed, Domain::Simulation, &run.prefix);
    assert_eq!(replayed.status, EvaluationStatus::Invalid);
    assert_eq!(replayed.diagnostics[0].code, "history-mismatch");
    assert!(replayed.frontier().next().is_none());
}

fn live_step(
    scenario: &WorkflowSimulateRequest,
    prefix: &mut ReplayPrefix,
    action: &str,
    observed: Value,
    checkpoint: Option<&str>,
) -> Evaluation {
    let before = replay(scenario, live(), prefix);
    let target = before
        .operations
        .iter()
        .rev()
        .find(|operation| operation.request.action_id == action && !operation.accepts.is_empty())
        .unwrap_or_else(|| panic!("no live frontier for {action}: {:#?}", before.diagnostics));
    for operation in &before.operations {
        prefix
            .intents
            .insert(operation.key.clone(), operation.intent.clone());
    }
    prefix.journal.push(JournalEntry {
        operation: target.key.clone(),
        intent: target.intent.clone(),
        attempt: target.next_attempt,
        observation: observation(observed),
        agent_chat_id: None,
        admitted_turn_id: None,
        checkpoint: checkpoint.map(str::to_owned),
        occurrence_id: None,
    });
    replay(scenario, live(), prefix)
}

#[test]
fn a_live_run_uses_its_own_identities_and_checkpoint_references() {
    let scenario = review_scenario();
    let mut prefix = ReplayPrefix::default();
    let first = replay(&scenario, live(), &prefix);
    assert_eq!(first.operations[0].trace.id, "run/run-1/1");
    live_step(
        &scenario,
        &mut prefix,
        "write",
        agent("A"),
        Some("checkpoint-a"),
    );
    live_step(
        &scenario,
        &mut prefix,
        "review",
        decision("changes_requested", json!({ "feedback": "1" })),
        None,
    );
    let after = replay(&scenario, live(), &prefix);
    let fix = after.frontier().next().expect("the fix is eligible");
    let source = fix.request.fork_source.as_ref().expect("a fork source");
    assert_eq!(
        source.origin,
        CheckpointOrigin::Live {
            run_id: "run-1".to_owned(),
            reference: "checkpoint-a".to_owned(),
        }
    );
    assert_eq!(fix.trace.fork_from.as_deref(), Some("run/run-1/1"));

    let simulated = simulate(&scenario);
    let pasted = replay(&scenario, live(), &simulated.prefix);
    assert_eq!(pasted.status, EvaluationStatus::Invalid);
    assert_eq!(pasted.diagnostics[0].code, "history-mismatch");

    let mut missing = ReplayPrefix::default();
    let before = replay(&scenario, live(), &missing);
    let write = &before.operations[0];
    missing.journal.push(JournalEntry {
        operation: write.key.clone(),
        intent: write.intent.clone(),
        attempt: 1,
        observation: observation(agent("A")),
        agent_chat_id: None,
        admitted_turn_id: None,
        checkpoint: None,
        occurrence_id: None,
    });
    let refused = replay(&scenario, live(), &missing);
    assert_eq!(refused.status, EvaluationStatus::Invalid);
    assert!(
        refused.diagnostics[0]
            .message
            .contains("checkpoint reference")
    );

    let other_run = Domain::Live {
        run_id: "run-2".to_owned(),
        launch_digest: "sha256:synthetic-launch".to_owned(),
    };
    let foreign = replay(&scenario, other_run, &prefix);
    assert_eq!(foreign.status, EvaluationStatus::Invalid);
    assert_eq!(foreign.diagnostics[0].code, "history-mismatch");
}

#[test]
fn v1_preserves_result_shape_and_requires_declared_fork_sources() {
    let source = r#"
local writer = agent {id = "write", prompt = "Draft."}
local reviewer = agent {id = "review", prompt = "Review."}
return workflow {
  name = "V1",
  inputs = { fork = "boolean" },
  run = function(wf, inputs)
    local draft = writer:run {}
    if inputs.fork then return reviewer:fork(draft.checkpoint, {}).text end
    return { text = draft.text, chat_id = draft.chat_id, run_id = wf.run_id }
  end
}"#;
    let fixture = fixture(&[], "write", 1, agent("Drafted"));
    let plain = simulate(&request(source, json!({"fork": false}), json!([fixture])));
    assert_status(&plain.response, WorkflowSimulationStatus::Completed);
    assert_eq!(plain.response.result, Some(json!({"text": "Drafted"})));

    let forking = request(source, json!({"fork": true}), json!([]));
    let refused = live_step(
        &forking,
        &mut ReplayPrefix::default(),
        "write",
        agent("Drafted"),
        Some("checkpoint-a"),
    );
    assert_eq!(refused.operations.len(), 1);
    assert_eq!(
        refused.operations[0].trace.result,
        Some(json!({"text": "Drafted"}))
    );
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("declares no fork_sources"))
    );
}

const NAMED_FORK: &str = r#"
local writer = agent {name = "write", prompt = "Draft."}
local reviewer = agent {name = "review", prompt = "Review."}
return workflow {
  name = "V2",
  run = function(wf)
    local first = writer:run { phase = "first" }
    local second = writer:run { phase = "second" }
    local fork = reviewer:fork(first.checkpoint, {})
    return { run_id = wf.run_id, first = first.chat_id, second = second.chat_id, fork = fork.chat_id }
  end
}"#;

#[test]
fn v2_simulation_has_distinct_synthetic_addresses_and_exact_forks() {
    let mut scenario = request(
        NAMED_FORK,
        json!({}),
        json!([
            fixture(&[], "write", 1, agent("First")),
            fixture(&[], "write", 2, agent("Second")),
            fixture(&[], "review", 1, agent("Review")),
        ]),
    );
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let run = simulate(&scenario);
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        run.response.result,
        Some(
            json!({"run_id": "sim", "first": "sim:sim/1:1", "second": "sim:sim/2:1", "fork": "sim:sim/3:1"})
        )
    );
    assert_eq!(
        operation(&run.response, "sim/3").fork_from.as_deref(),
        Some("sim/1")
    );
    assert_same_history(
        &run.evaluation,
        &replay(&scenario, Domain::Simulation, &run.prefix),
    );
}

#[test]
fn v2_live_replay_requires_and_returns_the_recorded_chat_ids() {
    let mut scenario = request(NAMED_FORK, json!({}), json!([]));
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let mut prefix = ReplayPrefix::default();
    for (position, chat_id) in ["1700000000000001", "1700000000000002", "1700000000000003"]
        .into_iter()
        .enumerate()
    {
        let step = replay(&scenario, live(), &prefix);
        let op = step.frontier().next().expect("next live turn");
        if position == 2 {
            let source = op.request.fork_source.as_ref().expect("exact fork");
            assert_eq!(source.operation.sequence, 1);
            assert_eq!(
                source.origin,
                CheckpointOrigin::Live {
                    run_id: "run-1".into(),
                    reference: "point-0".into()
                }
            );
        }
        prefix.intents.insert(op.key.clone(), op.intent.clone());
        prefix.journal.push(JournalEntry {
            operation: op.key.clone(),
            intent: op.intent.clone(),
            attempt: 1,
            observation: observation(agent("Synthetic")),
            agent_chat_id: Some(ChatId::parse_str(chat_id).unwrap()),
            admitted_turn_id: None,
            checkpoint: Some(format!("point-{position}")),
            occurrence_id: None,
        });
    }
    let result = replay(&scenario, live(), &prefix);
    assert_eq!(
        result.result,
        Some(json!({
            "run_id": "run-1", "first": "1700000000000001",
            "second": "1700000000000002", "fork": "1700000000000003",
        }))
    );
    prefix.journal[0].agent_chat_id = None;
    let refused = replay(&scenario, live(), &prefix);
    assert_eq!(refused.status, EvaluationStatus::Invalid);
    assert_eq!(refused.diagnostics[0].code, "observation-rejected");
}

#[test]
fn v2_signal_helpers_keep_each_producers_intake_order() {
    let source = r#"
local researcher = agent { name = "research", prompt = "Find.", signals = { finding = { claim = "text" } } }
local verifier = agent { name = "verify", prompt = "Verify." }
return workflow {
  name = "Signals",
  run = function()
    local batch = researcher:collect_signals("finding", {})
    local checked = researcher:each_signal("finding", {}, function(item)
      return verifier:run(item.data).text
    end)
    return { batch = batch, checked = checked }
  end
}"#;
    let mut scenario = request(
        source,
        json!({}),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "B", json!({"claim": "b"}))
            ),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "A", json!({"claim": "a"}))
            ),
            fixture(&[], "research", 1, agent("First search")),
            fixture(&[], "research", 1, close("finding")),
            fixture(
                &[],
                "research",
                2,
                signal("finding", "A", json!({"claim": "independent"}))
            ),
            fixture(
                &[],
                "research",
                2,
                signal("finding", "B", json!({"claim": "also independent"}))
            ),
            fixture(&["2:item:B"], "verify", 1, agent("Second completed first")),
            fixture(&["2:item:A"], "verify", 1, agent("First completed second")),
            fixture(&[], "research", 2, agent("Second search")),
            fixture(&[], "research", 2, close("finding")),
        ]),
    );
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let run = simulate(&scenario);
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        run.response.result,
        Some(json!({
            "batch": [
                {"key":"B","data":{"claim":"b"}},
                {"key":"A","data":{"claim":"a"}},
            ],
            "checked": [
                {"key":"A","value":"First completed second"},
                {"key":"B","value":"Second completed first"},
            ],
        }))
    );
    assert_eq!(run.response.trace.len(), 4);
}

#[test]
fn v2_timers_and_workspace_reads_only_consume_replayed_evidence() {
    let source = r#"
return workflow {
  name = "Read after wait",
  run = function(wf)
    wf:sleep_until("2025-01-02T02:00:00+02:00")
    local chats = list_chats { filter = "synthetic", limit = 1 }
    return { title = chats.items[1].title, chat_id = chats.items[1].chat_id, more = chats.page.has_more }
  end
}"#;
    let mut scenario = request(source, json!({}), json!([]));
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let waiting = simulate(&scenario);
    assert_status(&waiting.response, WorkflowSimulationStatus::AwaitingFixture);
    assert_eq!(waiting.response.pending[0].action_id, "wf:sleep_until");
    assert_eq!(
        waiting.response.trace[0].data["dueAtMs"],
        1_735_776_000_000_i64
    );

    let timer = fixture(
        &[],
        "wf:sleep_until",
        1,
        json!({"timerFired": {"dueAtMs": 1_735_776_000_000_i64}}),
    );
    let listing = fixture(
        &[],
        "workspace:list_chats",
        1,
        json!({"workspace":{"result":{
            "kind":"listChats",
            "items":[{"chatId":"1700000000000001","executorId":"local","title":"Synthetic","agentId":"claude"}],
            "page":{"offset":0,"limit":1,"total":1,"hasMore":false}
        }}}),
    );
    scenario.scenario = serde_json::from_value(json!([timer, listing])).unwrap();
    let done = simulate(&scenario);
    assert_status(&done.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        done.response.result,
        Some(json!({"title":"Synthetic","chat_id":"1700000000000001","more":false}))
    );
    assert!(done.response.trace[0].attempts.is_empty());
    assert_same_history(
        &done.evaluation,
        &replay(&scenario, Domain::Simulation, &done.prefix),
    );

    let mut wrong_timer = done.prefix.clone();
    wrong_timer.journal[0].observation = WorkflowObservation::TimerFired { due_at_ms: 0 };
    assert_eq!(
        replay(&scenario, Domain::Simulation, &wrong_timer).status,
        EvaluationStatus::Invalid
    );
    let mut wrong_page = done.prefix.clone();
    let WorkflowObservation::Workspace {
        result: garcon_contract::workflow_workspace::WorkflowWorkspaceResult::ListChats { page, .. },
    } = &mut wrong_page.journal[1].observation
    else {
        panic!("expected workspace evidence");
    };
    page.offset = 1;
    assert_eq!(
        replay(&scenario, Domain::Simulation, &wrong_page).status,
        EvaluationStatus::Invalid
    );
}

#[test]
fn v2_workspace_checkpoint_replays_as_an_opaque_exact_fork_point() {
    let source = r#"
local review = agent { name = "review", prompt = "Check." }
return workflow { name = "Capture", run = function(wf)
  local point = wf:checkpoint("1700000000000001")
  return review:fork(point, {}).text
end }"#;
    let mut scenario = request(source, json!({}), json!([]));
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let mut prefix = ReplayPrefix::default();
    let pending = replay(&scenario, live(), &prefix);
    let operation = pending.frontier().next().unwrap();
    prefix.journal.push(JournalEntry {
        operation: operation.key.clone(),
        intent: operation.intent.clone(),
        attempt: 1,
        observation: observation(json!({"workspace":{"result":{
            "kind":"captureCheckpoint", "chatId":"1700000000000001",
            "checkpointId":"run/run-1/1/checkpoint/1",
        }}})),
        agent_chat_id: None,
        admitted_turn_id: None,
        checkpoint: Some("run/run-1/1/checkpoint/1".into()),
        occurrence_id: None,
    });
    let fork = replay(&scenario, live(), &prefix);
    let next = fork.frontier().next().unwrap();
    assert_eq!(next.trace.fork_from.as_deref(), Some("run/run-1/1"));
    assert_eq!(
        next.request.fork_source.as_ref().unwrap().origin,
        CheckpointOrigin::Live {
            run_id: "run-1".into(),
            reference: "run/run-1/1/checkpoint/1".into()
        }
    );
    prefix.journal[0].checkpoint = None;
    assert_eq!(
        replay(&scenario, live(), &prefix).status,
        EvaluationStatus::Invalid
    );
}

#[test]
fn v2_schedules_replay_typed_receipts_without_accepting_queue_or_recurrence() {
    let source = |options: &str| {
        format!(
            r#"
return workflow {{name="Prompt schedule", run=function()
  local saved = schedule("1700000000000001", {{after="4h",{options},body="Check the sample."}})
  return saved.schedule_id
end}}"#
        )
    };
    let schedule_id = "00000000-0000-4000-8000-000000000001";
    let scenario = |options, outcome| {
        let mut input = request(
            &source(options),
            json!({}),
            json!([fixture(
                &[],
                "workspace:schedule",
                1,
                json!({"workspace":{"result":{"kind":"schedulePrompt","chatId":"1700000000000001","outcome":outcome}}})
            )]),
        );
        input.bundle.semantics_version = WorkflowSemanticsVersion::V2;
        input
    };
    let receipt = json!({"status":"scheduled","receipt":{
        "schedule_id":schedule_id,"next_run_at":"2026-12-12T20:00:00.000Z","busy":"skip",
    }});
    let done = simulate(&scenario("busy='skip'", receipt.clone()));
    assert_status(&done.response, WorkflowSimulationStatus::Completed);
    assert_eq!(done.response.result, Some(json!(schedule_id)));
    for options in ["busy='queue'", "busy='skip',every='1d'"] {
        let refused = simulate(&scenario(options, receipt.clone()));
        assert_status(&refused.response, WorkflowSimulationStatus::Error);
        assert!(refused.response.trace.is_empty());
    }
    let unknown = simulate(&scenario(
        "busy='skip'",
        json!({"status":"uncertain","scheduleId":schedule_id}),
    ));
    assert_status(&unknown.response, WorkflowSimulationStatus::Unknown);
    assert!(unknown.response.result.is_none());
}

#[test]
fn v2_simulated_admission_and_completion_addresses_chain_through_workspace_fixtures() {
    let source = r#"
local worker = agent { name="worker", prompt="Inspect the sample." }
return workflow {name="Simulated chats", run=function(wf)
  local started = start_agent(worker, {})
  local stopped = stop_agent(started.chat_id, started.turn_id)
  local finished = worker:run({})
  local window = read_chat(finished.chat_id, {limit=1})
  local point = wf:checkpoint(window.chat_id)
  local forked = worker:fork(point, {})
  local sent = send_message({started.chat_id, forked.chat_id}, "Synthetic message.")
  local resumed = resume_agent(forked.chat_id, "Continue.")
  local saved = schedule(resumed.chat_id, {after="4h", busy="skip", body="Synthetic reminder."})
  return {stopped=stopped.outcome, view=window.transcript_view_id,
    forked=forked.chat_id, destination=sent.recipients[2].chat_id, schedule=saved.schedule_id}
end}"#;
    let observed = |action, occurrence, result| {
        fixture(
            &[],
            action,
            occurrence,
            json!({"workspace":{"result":result}}),
        )
    };
    let schedule_id = "00000000-0000-4000-8000-000000000001";
    let mut scenario = request(
        source,
        json!({}),
        json!([
            fixture(&[], "worker", 1, json!({"agentStarted":{}})),
            observed(
                "workspace:stop_agent",
                1,
                json!({"kind":"stopAgent", "chatId":"sim:sim/1:1",
            "turnId":"sim-turn:sim/1:1", "outcome":"interrupt-requested"})
            ),
            fixture(&[], "worker", 2, agent("synthetic completion")),
            observed(
                "workspace:read_chat",
                1,
                json!({"kind":"readChat", "window":{
                    "chatId":"sim:sim/3:1", "transcriptViewId":"synthetic-view", "messages":[], "truncated":false
                }})
            ),
            observed(
                "wf:checkpoint",
                1,
                json!({"kind":"captureCheckpoint", "chatId":"sim:sim/3:1", "checkpointId":"sample-point"})
            ),
            fixture(&[], "worker", 3, agent("synthetic fork")),
            observed(
                "workspace:send_message",
                1,
                json!({"kind":"sendMessage", "recipients":[
                    {"chatId":"sim:sim/1:1", "status":"queued"},
                    {"chatId":"sim:sim/6:1", "status":"delivered"},
                ]})
            ),
            observed(
                "workspace:resume_agent",
                1,
                json!({"kind":"resumeAgent", "chatId":"sim:sim/6:1",
            "turnId":"synthetic-resumed-turn", "uncertain":false})
            ),
            observed(
                "workspace:schedule",
                1,
                json!({"kind":"schedulePrompt", "chatId":"sim:sim/6:1",
                "outcome":{"status":"scheduled", "receipt":{
                    "schedule_id":schedule_id, "next_run_at":"2027-01-01T00:00:00.000Z", "busy":"skip"
                }}})
            ),
        ]),
    );
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let done = simulate(&scenario);
    assert_status(&done.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        done.response.result,
        Some(
            json!({"stopped":"interrupt-requested", "view":"synthetic-view",
        "forked":"sim:sim/6:1", "destination":"sim:sim/6:1", "schedule":schedule_id})
        )
    );
    assert!(
        done.response
            .trace
            .iter()
            .flat_map(|operation| &operation.attempts)
            .all(|attempt| attempt.chat_id.is_none())
    );
    assert_same_history(
        &done.evaluation,
        &replay(&scenario, Domain::Simulation, &done.prefix),
    );

    let mut wrong = scenario.clone();
    wrong.scenario[3].observation = observation(
        json!({"workspace":{"result":{"kind":"readChat", "window":{
            "chatId":"sim:sim/1:1", "transcriptViewId":"synthetic-view", "messages":[], "truncated":false
        }}}}),
    );
    assert_status(
        &simulate(&wrong).response,
        WorkflowSimulationStatus::Invalid,
    );
}

#[test]
fn v2_workspace_calls_refuse_unissued_simulated_ids_and_cross_chat_turns() {
    for expression in [
        "read_chat('sim:sim/1:1', {limit=1})",
        "send_message({'1700000000000001', 'sim:sim/1:1'}, 'synthetic')",
        "stop_agent('sim:sim/1:1', 'sim-turn:sim/1:1')",
        "resume_agent('sim:sim/1:1', 'synthetic')",
        "wf:checkpoint('sim:sim/1:1')",
        "schedule('sim:sim/1:1', {after='1h',busy='skip',body='synthetic'})",
    ] {
        let source =
            format!("return workflow {{name='Forged', run=function(wf) return {expression} end}}");
        let mut scenario = request(&source, json!({}), json!([]));
        scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
        let simulated = simulate(&scenario);
        assert_status(&simulated.response, WorkflowSimulationStatus::Error);
        assert!(simulated.response.trace.is_empty(), "{expression}");
        let live = replay(&scenario, live(), &ReplayPrefix::default());
        assert_eq!(live.status, EvaluationStatus::Error, "{expression}");
        assert!(live.operations.is_empty(), "{expression}");
    }

    let source = r#"
local worker = agent {name='worker', prompt='Synthetic.'}
return workflow {name='Wrong turn', run=function()
  local first = start_agent(worker, {})
  local second = start_agent(worker, {})
  return stop_agent(first.chat_id, second.turn_id)
end}"#;
    let mut scenario = request(
        source,
        json!({}),
        json!([
            fixture(&[], "worker", 1, json!({"agentStarted":{}})),
            fixture(&[], "worker", 2, json!({"agentStarted":{}})),
        ]),
    );
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let simulated = simulate(&scenario);
    assert_status(&simulated.response, WorkflowSimulationStatus::Error);
    assert_eq!(simulated.response.trace.len(), 2);
}

#[test]
fn v2_ticket_create_needs_an_explicit_project_and_replays_the_receipt() {
    let source = |project: &str| {
        format!(
            r#"
return workflow {{name="Ticket", run=function()
  local receipt = tickets.create {{title="Synthetic ticket"{project}}}
  return {{ticket=receipt.ticket_id, revision=receipt.revision}}
end}}"#
        )
    };
    let scenario = |project| {
        let mut input = request(
            &source(project),
            json!({}),
            json!([fixture(
                &[],
                "workspace:tickets.write",
                1,
                json!({"workspace":{"result":{"kind":"ticketWrite","receipt":{
                    "storeId":"00000000-0000-4000-8000-000000000001", "ticketId":"G-1", "revision":1,
                    "status":"open", "collectionRevision":1
                }}}})
            )]),
        );
        input.bundle.semantics_version = WorkflowSemanticsVersion::V2;
        input
    };
    let completed = simulate(&scenario(r#", project="synthetic""#));
    assert_status(&completed.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        completed.response.result,
        Some(json!({"ticket":"G-1","revision":1}))
    );
    let refused = simulate(&scenario(""));
    assert_status(&refused.response, WorkflowSimulationStatus::Error);
    assert!(refused.response.trace.is_empty());
}

#[test]
fn v2_transcript_read_replays_only_the_requested_view() {
    let source = r#"
return workflow { name = "Stored window", run = function()
  local window = read_chat("1700000000000001", {limit=1, transcript_view_id="sample-view"})
  return {view = window.transcript_view_id, count = #window.messages}
end }"#;
    let scenario = |view| {
        let mut input = request(
            source,
            json!({}),
            json!([fixture(
                &[],
                "workspace:read_chat",
                1,
                json!({
                    "workspace":{"result":{"kind":"readChat","window":{
                        "chatId":"1700000000000001", "transcriptViewId":view, "messages":[], "truncated":false,
                    }}}
                })
            )]),
        );
        input.bundle.semantics_version = WorkflowSemanticsVersion::V2;
        input
    };
    let result = simulate(&scenario("sample-view"));
    assert_status(&result.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        result.response.result,
        Some(json!({"view":"sample-view","count":0}))
    );
    let other = simulate(&scenario("different-view"));
    assert_status(&other.response, WorkflowSimulationStatus::Invalid);
    assert!(other.response.result.is_none());
}

#[test]
fn v2_admission_only_uses_synthetic_receipts_and_no_checkpoint() {
    let mut scenario = request(
        r#"
local worker = agent { name = "worker", prompt = "Inspect the sample." }
return workflow { name = "Admit", run = function()
  local admitted = start_agent(worker, {})
  return {chat = admitted.chat_id, turn = admitted.turn_id, settled = admitted.checkpoint ~= nil}
end }"#,
        json!({}),
        json!([fixture(&[], "worker", 1, json!({"agentStarted": {}}))]),
    );
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let result = simulate(&scenario);
    assert_status(&result.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        result.response.result,
        Some(json!({
            "chat":"sim:sim/1:1", "turn":"sim-turn:sim/1:1", "settled":false,
        }))
    );
}

#[test]
fn v2_bug_hunt_fixture_streams_checks_before_the_report() {
    let source = include_str!("../fixtures/bug-hunt-v2.lua");
    let mut scenario = request(
        source,
        json!({"baseline":"synthetic-v1","revision":"synthetic-v2"}),
        json!([
            fixture(
                &[],
                "research",
                1,
                signal("finding", "F1", json!({"label":"Draft","expected":"Ready"}))
            ),
            fixture(&["1:item:F1"], "verify", 1, agent("Confirmed")),
            fixture(&[], "research", 1, agent("Checked catalogue labels")),
            fixture(&[], "research", 1, close("finding")),
            fixture(&[], "report", 1, agent("One label differs.")),
        ]),
    );
    scenario.bundle.semantics_version = WorkflowSemanticsVersion::V2;
    let result = simulate(&scenario);
    assert_status(&result.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        result.response.result,
        Some(json!({
            "run_id":"sim", "chat_id":"sim:sim/2:1", "checked":1, "text":"One label differs.",
        }))
    );
}

#[test]
fn live_replay_and_simulation_use_the_exact_journal_result_byte_limit() {
    let limit = Limits::SERVER.max_value_bytes;
    for (is_agent, declaration, empty_result) in [
        (
            true,
            r#"agent {id="op", prompt="Write."}"#,
            json!({"text": ""}),
        ),
        (
            false,
            r#"shell {id="op", script="true"}"#,
            json!({"exit_code": 0, "output": "", "complete": true}),
        ),
    ] {
        let source = format!(
            "local op = {declaration}\nreturn workflow {{name='Bound', run=function() op:run {{}}; return 'done' end}}"
        );
        for target_bytes in [limit - 1, limit, limit + 1] {
            let available = target_bytes - empty_result.to_string().len();
            let text = "\"".repeat(available / 2) + &"x".repeat(available % 2);
            let observed = if is_agent {
                agent(&text)
            } else {
                json!({"shell": {"exitCode": 0, "output": text, "complete": true}})
            };
            let scenario = request(
                &source,
                json!({}),
                json!([fixture(&[], "op", 1, observed.clone())]),
            );
            let simulated = simulate(&scenario);
            let live = live_step(
                &scenario,
                &mut ReplayPrefix::default(),
                "op",
                observed,
                is_agent.then_some("checkpoint"),
            );
            let expected = if target_bytes <= limit {
                EvaluationStatus::Completed
            } else {
                EvaluationStatus::Unknown
            };
            assert_eq!(
                live.status, expected,
                "{declaration}, {target_bytes}: {:?}",
                live.diagnostics
            );
            assert_eq!(simulated.evaluation.status, expected);
            assert_eq!(live.result, (target_bytes <= limit).then(|| json!("done")));
            assert_eq!(
                live.operations[0]
                    .trace
                    .result
                    .as_ref()
                    .map(|value| value.to_string().len()),
                (target_bytes <= limit).then_some(target_bytes)
            );
        }
    }
}

#[test]
fn incomplete_evidence_is_still_typed_to_the_action_that_produced_it() {
    for wrong_kind in [
        agent(" "),
        json!({"shell": {"exitCode": 1, "output": "", "complete": true}}),
    ] {
        let run = simulate(&request(
            REVIEW_LOOP,
            json!({"topic": "test"}),
            json!([
                fixture(&[], "write", 1, agent("ok")),
                fixture(&[], "review", 1, wrong_kind)
            ]),
        ));
        assert_eq!(run.response.status, WorkflowSimulationStatus::Invalid);
        assert_eq!(codes(&run.response), ["observation-rejected"]);
        assert!(operation(&run.response, "sim/2").attempts.is_empty());
    }
}

#[test]
fn retries_follow_definite_failure_and_unknown_never_buys_a_new_attempt() {
    let scenario = review_scenario();
    let mut prefix = ReplayPrefix::default();
    let failed = live_step(&scenario, &mut prefix, "write", failure("x"), None);
    assert_eq!(failed.status, EvaluationStatus::Failed);
    let write = &failed.operations[0];
    assert_eq!(write.trace.status, WorkflowOperationStatus::Failed);
    assert_eq!(write.next_attempt, 2);
    assert!(write.accepts.contains(&WorkflowObservationKind::Agent));
    let retried = live_step(
        &scenario,
        &mut prefix,
        "write",
        agent("A"),
        Some("checkpoint-a2"),
    );
    let write = &retried.operations[0];
    assert_eq!(write.trace.status, WorkflowOperationStatus::Completed);
    let attempts: Vec<(u32, WorkflowOperationStatus)> = write
        .trace
        .attempts
        .iter()
        .map(|attempt| (attempt.number, attempt.status))
        .collect();
    assert_eq!(
        attempts,
        [
            (1, WorkflowOperationStatus::Failed),
            (2, WorkflowOperationStatus::Completed)
        ]
    );
    assert_eq!(
        write
            .checkpoint
            .as_ref()
            .map(|checkpoint| checkpoint.attempt),
        Some(2)
    );
    assert_eq!(retried.status, EvaluationStatus::Waiting);

    let mut unknown_prefix = ReplayPrefix::default();
    let uncertain = live_step(
        &scenario,
        &mut unknown_prefix,
        "write",
        unknown("lost reply"),
        None,
    );
    assert_eq!(uncertain.status, EvaluationStatus::Unknown);
    let write = &uncertain.operations[0];
    assert_eq!(write.next_attempt, 1);
    assert_eq!(
        write.accepts,
        [
            WorkflowObservationKind::Agent,
            WorkflowObservationKind::Failure
        ]
    );
    let mut second_attempt = unknown_prefix.clone();
    second_attempt.journal.push(JournalEntry {
        attempt: 2,
        observation: observation(agent("A")),
        checkpoint: Some("checkpoint-a".to_owned()),
        ..unknown_prefix.journal[0].clone()
    });
    let refused = replay(&scenario, live(), &second_attempt);
    assert_eq!(refused.status, EvaluationStatus::Invalid);
    let reconciled = live_step(
        &scenario,
        &mut unknown_prefix,
        "write",
        agent("A"),
        Some("checkpoint-a"),
    );
    let attempts: Vec<(u32, WorkflowOperationStatus)> = reconciled.operations[0]
        .trace
        .attempts
        .iter()
        .map(|attempt| (attempt.number, attempt.status))
        .collect();
    assert_eq!(attempts, [(1, WorkflowOperationStatus::Completed)]);
}

#[test]
fn settled_and_stopped_operations_refuse_further_observations() {
    let decided = request(
        REVIEW_LOOP,
        json!({ "topic": "synthetic" }),
        json!([
            fixture(&[], "write", 1, agent("A")),
            fixture(
                &[],
                "review",
                1,
                decision("changes_requested", json!({ "feedback": "1" }))
            ),
            fixture(&[], "review", 1, decision("approved", json!({}))),
        ]),
    );
    let run = simulate(&decided);
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(codes(&run.response), ["observation-rejected"]);

    let stopped = request(
        REVIEW_LOOP,
        json!({ "topic": "synthetic" }),
        json!([
            fixture(
                &[],
                "write",
                1,
                json!({ "stopped": { "message": "stopped by a user" } })
            ),
            fixture(&[], "write", 1, agent("late")),
        ]),
    );
    let run = simulate(&stopped);
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(
        operation(&run.response, "sim/1").status,
        WorkflowOperationStatus::Stopped
    );
    assert_eq!(ids(&run.response), ["sim/1"]);

    let only_stopped = request(
        REVIEW_LOOP,
        json!({ "topic": "synthetic" }),
        json!([fixture(
            &[],
            "write",
            1,
            json!({ "stopped": { "message": "stopped" } })
        )]),
    );
    assert_status(
        &simulate(&only_stopped).response,
        WorkflowSimulationStatus::Stopped,
    );
}

#[test]
fn a_long_review_run_replays_within_its_budget() {
    let passes = 249u32;
    let mut scenario = vec![fixture(&[], "write", 1, agent("draft 0"))];
    for pass in 1..=passes {
        scenario.push(fixture(
            &[],
            "review",
            pass,
            decision(
                "changes_requested",
                json!({ "feedback": format!("pass {pass}") }),
            ),
        ));
        scenario.push(fixture(&[], "fix", pass, agent(&format!("draft {pass}"))));
    }
    scenario.push(fixture(
        &[],
        "review",
        passes + 1,
        decision("approved", json!({})),
    ));
    let long = request_with_limit(
        REVIEW_LOOP,
        json!({ "topic": "synthetic" }),
        json!(scenario),
        1_000,
    );
    let started = Instant::now();
    let run = simulate(&long);
    let simulated = started.elapsed();
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(run.response.trace.len(), 2 * passes as usize + 2);
    let started = Instant::now();
    let replayed = replay(&long, Domain::Simulation, &run.prefix);
    let replay_time = started.elapsed();
    assert_same_history(&run.evaluation, &replayed);
    let bytes = serde_json::to_string(&run.response)
        .map(|text| text.len())
        .unwrap_or(0);
    println!(
        "{} operations: simulate {simulated:?}, full replay {replay_time:?}, response {bytes} bytes",
        run.response.trace.len()
    );
    assert!(replay_time.as_secs() < 10);
}
