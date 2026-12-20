use std::collections::BTreeMap;
use std::time::Instant;

use garcon_contract::{
    chat_id::ChatId,
    workflows::{
        WorkflowBundle, WorkflowObservation, WorkflowObservationKind, WorkflowOperationStatus,
        WorkflowSimulateRequest, WorkflowSimulationStatus,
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
            let partial = replay_boundary(&scenario, &run.prefix, boundary);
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
writer = agent(name="write", prompt="Draft.")
fixer = agent(name="fix", prompt="Fix.")

async def run(wf, inputs):
    log = []
    latest = None

    async def a(branch):
        nonlocal latest
        latest = await branch.run(writer, {"part": "a"})
        log.append("a")

    async def b(branch):
        nonlocal latest
        latest = await branch.run(writer, {"part": "b"})
        log.append("b")

    await wf.parallel({"a": a, "b": b})
    order = ",".join(log)
    fixed = await wf.fork(fixer, latest["checkpoint"], {"order": order})
    return {"order": order, "fixed": fixed["text"]}

workflow(name="Sample", run=run)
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
            let replayed = replay_boundary(scenario, &run.prefix, boundary);
            let pending = replayed
                .frontier()
                .map(|op| op.trace.id.as_str())
                .collect::<Vec<_>>();
            let last = run.evaluation.operations[2]
                .trace
                .fork_from
                .as_deref()
                .unwrap();
            let expected = match boundary {
                0 => vec!["sim/1:a/1", "sim/1:b/1"],
                1 => vec![last],
                2 => vec!["sim/2"],
                _ => vec![],
            };
            assert_eq!(pending, expected, "boundary {boundary}");
            if boundary == 2 {
                let fix = &replayed.operations[2];
                assert_eq!(fix.trace.fork_from.as_deref(), Some(last));
                assert_eq!(
                    fix.trace.data["order"],
                    run.response.result.as_ref().unwrap()["order"]
                );
            }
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
            run_defaults: None,
            entry: "main.py".into(),
            semantics_version: original.bundle.semantics_version,
            files: [("main.py".to_owned(), changed_source)].into(),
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
        agent_chat_id: observed
            .get("agent")
            .map(|_| ChatId::parse_str("1700000000000001").unwrap()),
        observation: observation(observed),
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
        agent_chat_id: Some(ChatId::parse_str("1700000000000001").unwrap()),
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
fn agent_identity_and_fork_without_source_list() {
    let source = r#"
writer = agent(name="write", prompt="Draft.")
reviewer = agent(name="review", prompt="Review.")

async def run(wf, inputs):
    draft = await wf.run(writer)
    if inputs["fork"]:
        return (await wf.fork(reviewer, draft["checkpoint"]))["text"]
    return {"text": draft["text"], "chat_id": draft["chat_id"], "run_id": wf.run_id}

workflow(name="Sample", run=run, inputs={"fork":"boolean"})
"#;
    let fixture = fixture(&[], "write", 1, agent("Drafted"));
    let plain = simulate(&request(source, json!({"fork": false}), json!([fixture])));
    assert_status(&plain.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        plain.response.result,
        Some(json!({"text":"Drafted","chat_id":"sim:sim/1:1","run_id":"sim"}))
    );

    let forking = request(source, json!({"fork": true}), json!([]));
    let next = live_step(
        &forking,
        &mut ReplayPrefix::default(),
        "write",
        agent("Drafted"),
        Some("checkpoint-a"),
    );
    assert_eq!(next.status, EvaluationStatus::Waiting);
    assert_eq!(
        next.operations[1].trace.fork_from.as_deref(),
        Some("run/run-1/1")
    );
}

const NAMED_FORK: &str = r#"
writer = agent(name="write", prompt="Draft.")
reviewer = agent(name="review", prompt="Review.")

async def run(wf, inputs):
    first = await wf.run(writer, {"phase":"first"})
    second = await wf.run(writer, {"phase":"second"})
    fork = await wf.fork(reviewer, first["checkpoint"])
    return {"run_id": wf.run_id, "first": first["chat_id"], "second": second["chat_id"], "fork": fork["chat_id"]}

workflow(name="Sample", run=run)
"#;

#[test]
fn simulation_has_distinct_synthetic_addresses_and_exact_forks() {
    let scenario = request(
        NAMED_FORK,
        json!({}),
        json!([
            fixture(&[], "write", 1, agent("First")),
            fixture(&[], "write", 2, agent("Second")),
            fixture(&[], "review", 1, agent("Review")),
        ]),
    );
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
fn live_replay_requires_and_returns_the_recorded_chat_ids() {
    let scenario = request(NAMED_FORK, json!({}), json!([]));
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
fn signal_helpers_keep_each_producers_intake_order() {
    let source = r#"
research = agent(name="research", prompt="Find claims.", signals={"finding": {"claim": "text"}})
verifier = agent(name="verify", prompt="Verify the finding.")

async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.run(verifier, item["data"]))["text"]
    batch = await wf.collect_signals(research, "finding", {})
    checked = await wf.each_signal(research, "finding", {}, check)
    return {"batch": batch, "checked": checked}

workflow(name="Sample", run=run)
"#;
    let scenario = request(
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
fn timers_and_workspace_reads_only_consume_replayed_evidence() {
    let source = r#"


async def run(wf, inputs):
    await wf.sleep_until("2025-01-02T02:00:00+02:00")
    chats = await wf.list_chats({"filter":"synthetic", "limit":1})
    item = chats["items"][0]
    return {"title": item["title"], "chat_id": item["chat_id"], "more": chats["page"]["has_more"]}

workflow(name="Sample", run=run)
"#;
    let scenario = request(source, json!({}), json!([]));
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
    let mut scenario = scenario;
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
fn workspace_checkpoint_replays_as_an_opaque_exact_fork_point() {
    let source = r#"
review = agent(name="review", prompt="Check.")

async def run(wf, inputs):
    point = await wf.checkpoint("1700000000000001")
    return (await wf.fork(review, point))["text"]

workflow(name="Sample", run=run)
"#;
    let scenario = request(source, json!({}), json!([]));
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
fn schedules_replay_typed_receipts_without_accepting_queue_or_recurrence() {
    let source = |options: &str| {
        format!(
            r#"


async def run(wf, inputs):
    saved = await wf.schedule("1700000000000001", {{"after":"4h",{options},"body":"Check the sample."}})
    return saved["schedule_id"]

workflow(name="Sample", run=run)
"#
        )
    };
    let schedule_id = "00000000-0000-4000-8000-000000000001";
    let scenario = |options, outcome| {
        request(
            &source(options),
            json!({}),
            json!([fixture(
                &[],
                "workspace:schedule",
                1,
                json!({"workspace":{"result":{"kind":"schedulePrompt","chatId":"1700000000000001","outcome":outcome}}})
            )]),
        )
    };
    let receipt = json!({"status":"scheduled","receipt":{
        "schedule_id":schedule_id,"next_run_at":"2026-12-12T20:00:00.000Z","busy":"skip",
    }});
    let done = simulate(&scenario("'busy':'skip'", receipt.clone()));
    assert_status(&done.response, WorkflowSimulationStatus::Completed);
    assert_eq!(done.response.result, Some(json!(schedule_id)));
    for options in ["'busy':'queue'", "'busy':'skip','every':'1d'"] {
        let refused = simulate(&scenario(options, receipt.clone()));
        assert_status(&refused.response, WorkflowSimulationStatus::Error);
        assert!(refused.response.trace.is_empty());
    }
    let unknown = simulate(&scenario(
        "'busy':'skip'",
        json!({"status":"uncertain","scheduleId":schedule_id}),
    ));
    assert_status(&unknown.response, WorkflowSimulationStatus::Unknown);
    assert!(unknown.response.result.is_none());
}

#[test]
fn simulated_admission_and_completion_addresses_chain_through_workspace_fixtures() {
    let source = r#"
worker = agent(name="worker", prompt="Inspect the sample.")

async def run(wf, inputs):
    started = await wf.start_chat(worker)
    stopped = await wf.stop_chat(started["chat_id"], started["turn_id"])
    finished = await wf.run(worker)
    window = await wf.read_chat(finished["chat_id"], {"limit": 1})
    point = await wf.checkpoint(window["chat_id"])
    forked = await wf.fork(worker, point)
    sent = await wf.send_message([started["chat_id"], forked["chat_id"]], "Synthetic message.")
    resumed = await wf.resume_chat(forked["chat_id"], "Continue.")
    saved = await wf.schedule(resumed["chat_id"], {"after":"4h", "busy":"skip", "body":"Synthetic reminder."})
    return {"stopped":stopped["outcome"], "view":window["transcript_view_id"], "forked":forked["chat_id"], "destination":sent["recipients"][1]["chat_id"], "schedule":saved["schedule_id"]}

workflow(name="Sample", run=run)
"#;
    let observed = |action, occurrence, result| {
        fixture(
            &[],
            action,
            occurrence,
            json!({"workspace":{"result":result}}),
        )
    };
    let schedule_id = "00000000-0000-4000-8000-000000000001";
    let scenario = request(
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
fn workspace_calls_refuse_unissued_simulated_ids_and_cross_chat_turns() {
    for expression in [
        "read_chat('sim:sim/1:1', {'limit':1})",
        "send_message(['1700000000000001', 'sim:sim/1:1'], 'synthetic')",
        "stop_chat('sim:sim/1:1', 'sim-turn:sim/1:1')",
        "resume_chat('sim:sim/1:1', 'synthetic')",
        "checkpoint('sim:sim/1:1')",
        "schedule('sim:sim/1:1', {'after':'1h','busy':'skip','body':'synthetic'})",
    ] {
        let source = format!(
            "async def run(wf, inputs):\n    return await wf.{expression}\nworkflow(name='Forged', run=run)"
        );
        let scenario = request(&source, json!({}), json!([]));
        let simulated = simulate(&scenario);
        assert_status(&simulated.response, WorkflowSimulationStatus::Error);
        assert!(simulated.response.trace.is_empty(), "{expression}");
        let live = replay(&scenario, live(), &ReplayPrefix::default());
        assert_eq!(live.status, EvaluationStatus::Error, "{expression}");
        assert!(live.operations.is_empty(), "{expression}");
    }

    let source = r#"
worker = agent(name="worker", prompt="Inspect the sample.")

async def run(wf, inputs):
    first = await wf.start_chat(worker)
    second = await wf.start_chat(worker)
    return await wf.stop_chat(first["chat_id"], second["turn_id"])

workflow(name="Sample", run=run)
"#;
    let scenario = request(
        source,
        json!({}),
        json!([
            fixture(&[], "worker", 1, json!({"agentStarted":{}})),
            fixture(&[], "worker", 2, json!({"agentStarted":{}})),
        ]),
    );
    let simulated = simulate(&scenario);
    assert_status(&simulated.response, WorkflowSimulationStatus::Error);
    assert_eq!(codes(&simulated.response), ["runtime"]);
    assert_eq!(simulated.evaluation.applied, 2);
    assert_eq!(simulated.prefix.journal.len(), 2);
    assert!(simulated.evaluation.frontier().next().is_none());
    assert!(simulated.response.trace.is_empty());
}

#[test]
fn ticket_create_needs_an_explicit_project_and_replays_the_receipt() {
    let source = |project: &str| {
        format!(
            r#"


async def run(wf, inputs):
    receipt = await wf.tickets.create({{"title":"Synthetic ticket"{project}}})
    return {{"ticket":receipt["ticket_id"], "revision":receipt["revision"]}}

workflow(name="Sample", run=run)
"#
        )
    };
    let scenario = |project| {
        request(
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
        )
    };
    let completed = simulate(&scenario(r#", "project":"synthetic""#));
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
fn transcript_read_replays_only_the_requested_view() {
    let source = r#"


async def run(wf, inputs):
    window = await wf.read_chat("1700000000000001", {"limit":1, "transcript_view_id":"sample-view"})
    return {"view": window["transcript_view_id"], "count":len(window["messages"])}

workflow(name="Sample", run=run)
"#;
    let scenario = |view| {
        request(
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
        )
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
fn admission_only_uses_synthetic_receipts_and_no_checkpoint() {
    let scenario = request(
        r#"
worker = agent(name="worker", prompt="Inspect the sample.")

async def run(wf, inputs):
    admitted = await wf.start_chat(worker)
    return {"chat":admitted["chat_id"], "turn":admitted["turn_id"], "settled":"checkpoint" in admitted}

workflow(name="Sample", run=run)
"#,
        json!({}),
        json!([fixture(&[], "worker", 1, json!({"agentStarted": {}}))]),
    );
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
fn bug_hunt_fixture_streams_checks_before_the_report() {
    let source = include_str!("../fixtures/bug-hunt.py");
    let scenario = request(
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
            r#"agent(name="op", prompt="Write.")"#,
            json!({"text": "", "chat_id":"1700000000000001"}),
        ),
        (
            false,
            r#"shell(name="op", script="true")"#,
            json!({"exit_code": 0, "output": "", "complete": true}),
        ),
    ] {
        let source = format!(
            "op = {declaration}\nasync def run(wf, inputs):\n    await wf.run(op)\n    return 'done'\nworkflow(name='Bound', run=run)"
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
            let mut simulation = scenario.clone();
            if is_agent {
                let padding = "1700000000000001".len() - "sim:sim/1:1".len();
                simulation.scenario = request(
                    &source,
                    json!({}),
                    json!([fixture(
                        &[],
                        "op",
                        1,
                        agent(&(text.clone() + &"x".repeat(padding)))
                    )]),
                )
                .scenario;
            }
            let simulated = simulate(&simulation);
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
        agent_chat_id: Some(ChatId::parse_str("1700000000000001").unwrap()),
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

fn replay_boundary(
    scenario: &WorkflowSimulateRequest,
    complete: &ReplayPrefix,
    boundary: usize,
) -> Evaluation {
    let mut truncated = scenario.clone();
    truncated.scenario.truncate(boundary);
    let partial = simulate(&truncated);
    assert_eq!(partial.prefix.journal, complete.journal[..boundary]);
    let replayed = replay(scenario, Domain::Simulation, &partial.prefix);
    assert_eq!(replayed.applied, boundary);
    assert_same_history(&partial.evaluation, &replayed);
    replayed
}

#[test]
fn replay_rejects_future_intents_changed_arguments_and_wrong_attempts() {
    let mut scenario = review_scenario();
    let complete = simulate(&scenario);
    let mut future = complete.prefix.clone();
    future.journal.truncate(1);
    let mut wrong = complete.prefix.clone();
    wrong.journal[0].attempt = 2;
    for (prefix, expected) in [
        (future, "history-mismatch"),
        (wrong, "observation-rejected"),
    ] {
        let refused = replay(&scenario, Domain::Simulation, &prefix);
        assert_eq!(refused.status, EvaluationStatus::Invalid);
        assert_eq!(refused.diagnostics[0].code, expected);
    }
    scenario.inputs.insert("topic".into(), json!("changed"));
    let refused = replay(&scenario, Domain::Simulation, &complete.prefix);
    assert_eq!(refused.status, EvaluationStatus::Invalid);
    assert_eq!(refused.applied, 0);
    assert_eq!(refused.diagnostics[0].code, "history-mismatch");
}

#[test]
fn nested_same_action_branches_keep_their_own_sequence_and_occurrence() {
    let source = r#"
writer = agent(name="write", prompt="Draft.")

async def run(wf, inputs):
    async def leaf(branch):
        first = await branch.run(writer)
        second = await branch.run(writer, {"prior": first["text"]})
        return second["text"]

    async def nested(branch):
        return await branch.parallel({"inner": leaf})

    return await wf.parallel({"z": leaf, "a": nested})

workflow(name="Nested", run=run)
"#;
    let inner = ["1:a", "1:inner"];
    let outer = ["1:z"];
    let scenario = request(
        source,
        json!({}),
        json!([
            fixture(&outer, "write", 1, agent("z")),
            fixture(&inner, "write", 1, agent("a")),
            fixture(&inner, "write", 2, agent("A")),
            fixture(&outer, "write", 2, agent("Z"))
        ]),
    );
    let run = simulate(&scenario);
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        run.response.result,
        Some(json!({"a":{"inner":"A"},"z":"Z"}))
    );
    for (id, prior) in [("sim/1:a/1:inner/2", "a"), ("sim/1:z/2", "z")] {
        let op = operation(&run.response, id);
        assert_eq!(op.occurrence, 2);
        assert_eq!(op.data["prior"], json!(prior));
    }
    for boundary in 0..=4 {
        replay_boundary(&scenario, &run.prefix, boundary);
    }
}

#[test]
fn failed_or_unknown_member_stays_parked_while_its_sibling_finishes() {
    for (problem, expected) in [
        (failure("failed"), EvaluationStatus::Failed),
        (unknown("uncertain"), EvaluationStatus::Unknown),
    ] {
        let scenario = request(
            SHARED_CAPTURES,
            json!({}),
            json!([
                fixture(&["1:a"], "write", 1, problem),
                fixture(&["1:b"], "write", 1, agent("b"))
            ]),
        );
        let run = simulate(&scenario);
        assert_eq!(run.evaluation.status, expected);
        assert_eq!(run.evaluation.applied, 2);
        assert_eq!(ids(&run.response), ["sim/1:a/1", "sim/1:b/1"]);
        assert_eq!(
            operation(&run.response, "sim/1:b/1").status,
            WorkflowOperationStatus::Completed
        );
        assert!(run.response.result.is_none());
        let waiting = replay_boundary(&scenario, &run.prefix, 1);
        assert_eq!(waiting.status, EvaluationStatus::Waiting);
        assert_eq!(
            waiting
                .frontier()
                .filter(|op| op.trace.status == WorkflowOperationStatus::Pending)
                .map(|op| op.trace.id.as_str())
                .collect::<Vec<_>>(),
            ["sim/1:b/1"]
        );
        assert_same_history(
            &run.evaluation,
            &replay(&scenario, Domain::Simulation, &run.prefix),
        );
    }
}

#[test]
fn manually_supplied_signal_after_producer_completion_needs_an_occurrence_and_open_intake() {
    let scenario = request(FAN_OUT, json!({"topic":"synthetic"}), json!([]));
    let mut prefix = ReplayPrefix::default();
    let pending = live_step(
        &scenario,
        &mut prefix,
        "research",
        agent("done"),
        Some("producer-point"),
    );
    let producer = &pending.operations[0];
    assert_eq!(
        producer.accepts,
        [
            WorkflowObservationKind::Signal,
            WorkflowObservationKind::Close
        ]
    );
    let item = JournalEntry {
        operation: producer.key.clone(),
        intent: producer.intent.clone(),
        attempt: 1,
        observation: observation(signal("finding", "manual", json!({"claim":"sample"}))),
        occurrence_id: Some("manual-1".into()),
        agent_chat_id: None,
        admitted_turn_id: None,
        checkpoint: None,
    };
    let mut missing = prefix.clone();
    missing.journal.push(JournalEntry {
        occurrence_id: None,
        ..item.clone()
    });
    let rejected = replay(&scenario, live(), &missing);
    assert_eq!(rejected.status, EvaluationStatus::Invalid);
    assert_eq!(rejected.diagnostics[0].code, "observation-rejected");
    prefix.journal.push(item.clone());
    let closed = live_step(&scenario, &mut prefix, "research", close("finding"), None);
    assert_eq!(closed.status, EvaluationStatus::Waiting);
    assert_eq!(closed.deliveries.len(), 2);
    for delivery in &closed.deliveries {
        assert_eq!(delivery.occurrence_id, "manual-1");
        assert!(!delivery.settled);
    }
    let mut late = prefix.clone();
    late.journal.push(JournalEntry {
        observation: observation(signal("finding", "late", json!({"claim":"late"}))),
        occurrence_id: Some("manual-2".into()),
        ..item
    });
    let rejected = replay(&scenario, live(), &late);
    assert_eq!(rejected.status, EvaluationStatus::Invalid);
    assert_eq!(rejected.diagnostics[0].code, "observation-rejected");
    live_step(
        &scenario,
        &mut prefix,
        "verify",
        agent("verified"),
        Some("verified-point"),
    );
    let joined = live_step(
        &scenario,
        &mut prefix,
        "audit",
        agent("audited"),
        Some("audited-point"),
    );
    assert!(joined.deliveries.iter().all(|delivery| delivery.settled));
    let summary = joined.frontier().next().unwrap();
    assert_eq!(summary.request.action_id, "summary");
    assert_eq!(
        summary.request.data["verified"],
        json!([{"key":"manual","value":"verified"}])
    );
    assert_eq!(
        summary.request.data["audited"],
        json!([{"key":"manual","value":"audited"}])
    );
}
