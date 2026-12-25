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
async def write_draft(wf, data):
    return await wf.start_chat_blocking("Draft.", name="write", data=data)

async def run(wf, inputs):
    log = []
    latest = None

    async def a(branch):
        nonlocal latest
        latest = await write_draft(branch, {"part": "a"})
        log.append("a")

    async def b(branch):
        nonlocal latest
        latest = await write_draft(branch, {"part": "b"})
        log.append("b")

    await wf.parallel({"a": a, "b": b})
    order = ",".join(log)
    fixed = await wf.fork(latest["checkpoint"], "Fix.", name="fix", data={"order": order})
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
                    fix.trace.data["data"]["order"],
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

fn completed_chat(chat: &str, turn: &str, text: &str, checkpoint: Option<&str>) -> Value {
    json!({"turn":{"result":{"kind":"chat","chatId":chat,"turnId":turn,"delivery":"started",
        "status":"completed","text":text,"checkpoint":checkpoint,"error":null}}})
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
    let observed = match observed["agent"]["text"].as_str() {
        Some(text) if target.accepts.contains(&WorkflowObservationKind::Turn) => completed_chat(
            "1700000000000001",
            &format!("turn-{}", prefix.journal.len()),
            text,
            checkpoint,
        ),
        _ => observed,
    };
    prefix.journal.push(JournalEntry {
        operation: target.key.clone(),
        intent: target.intent.clone(),
        attempt: target.next_attempt,
        agent_chat_id: observed
            .get("agent")
            .map(|_| ChatId::parse_str("1700000000000001").unwrap()),
        admitted_turn_id: observed
            .get("agent")
            .map(|_| format!("turn-{}", prefix.journal.len())),
        observation: observation(observed),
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
        observation: observation(completed_chat(
            "1700000000000001",
            "turn-0",
            "A",
            Some("checkpoint-a"),
        )),
        agent_chat_id: Some(ChatId::parse_str("1700000000000001").unwrap()),
        admitted_turn_id: Some("turn-0".into()),
        checkpoint: Some("different-point".into()),
        occurrence_id: None,
    });
    let refused = replay(&scenario, live(), &missing);
    assert_eq!(refused.status, EvaluationStatus::Invalid);
    assert_eq!(refused.diagnostics[0].code, "observation-rejected");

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
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write")
    if inputs["fork"]:
        return (await wf.fork(draft["checkpoint"], "Review.", name="review"))["text"]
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

#[test]
fn explicit_empty_and_whitespace_fork_replies_survive_simulation_and_live_replay() {
    let source = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write")
    reply = await wf.fork(draft["checkpoint"], "Review.", name="review")
    return [reply["status"], reply["text"]]

workflow(name="Review", run=run)
"#;
    for text in ["", "  \n"] {
        let scenario = request(
            source,
            json!({}),
            json!([
                fixture(&[], "write", 1, agent("Draft")),
                fixture(&[], "review", 1, agent(text))
            ]),
        );
        let simulated = simulate(&scenario);
        assert_status(&simulated.response, WorkflowSimulationStatus::Completed);
        assert_eq!(simulated.response.result, Some(json!(["completed", text])));
        assert_same_history(
            &simulated.evaluation,
            &replay(&scenario, Domain::Simulation, &simulated.prefix),
        );

        let mut prefix = ReplayPrefix::default();
        live_step(
            &scenario,
            &mut prefix,
            "write",
            agent("Draft"),
            Some("point-a"),
        );
        let completed = live_step(
            &scenario,
            &mut prefix,
            "review",
            agent(text),
            Some("point-b"),
        );
        assert_eq!(completed.status, EvaluationStatus::Completed);
        assert_eq!(completed.result, simulated.response.result);
        assert_same_history(&completed, &replay(&scenario, live(), &prefix));
    }
}

const NAMED_FORK: &str = r#"
async def write_draft(wf, data):
    return await wf.start_chat_blocking("Draft.", name="write", data=data)

async def run(wf, inputs):
    first = await write_draft(wf, {"phase":"first"})
    second = await write_draft(wf, {"phase":"second"})
    fork = await wf.fork(first["checkpoint"], "Review.", name="review")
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
            observation: observation(if position == 2 {
                agent("Synthetic")
            } else {
                completed_chat(
                    chat_id,
                    &format!("turn-{position}"),
                    "Synthetic",
                    Some(&format!("point-{position}")),
                )
            }),
            agent_chat_id: Some(ChatId::parse_str(chat_id).unwrap()),
            admitted_turn_id: Some(format!("turn-{position}")),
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
    prefix.journal[2].agent_chat_id = None;
    let refused = replay(&scenario, live(), &prefix);
    assert_eq!(refused.status, EvaluationStatus::Invalid);
    assert_eq!(refused.diagnostics[0].code, "observation-rejected");
}

#[test]
fn signal_helpers_keep_each_producers_intake_order() {
    let source = r#"
async def run(wf, inputs):
    async def check(branch, item):
        return (await branch.start_chat_blocking("Verify the finding.", name="verify", data=item["data"]))["text"]
    batch = await wf.collect_signals("Find claims.", name='collect', signal="finding", schema={"claim": "text"}, data={})
    checked = await wf.each_signal("Find claims.", name="research", signal="finding", schema={"claim": "text"}, callback=check, data={})
    return {"batch": batch, "checked": checked}

workflow(name="Sample", run=run)
"#;
    let scenario = request(
        source,
        json!({}),
        json!([
            fixture(
                &[],
                "collect",
                1,
                signal("finding", "B", json!({"claim": "b"}))
            ),
            fixture(
                &[],
                "collect",
                1,
                signal("finding", "A", json!({"claim": "a"}))
            ),
            fixture(&[], "collect", 1, agent("First search")),
            fixture(&[], "collect", 1, close("finding")),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "A", json!({"claim": "independent"}))
            ),
            fixture(
                &[],
                "research",
                1,
                signal("finding", "B", json!({"claim": "also independent"}))
            ),
            fixture(&["2:item:B"], "verify", 1, agent("Second completed first")),
            fixture(&["2:item:A"], "verify", 1, agent("First completed second")),
            fixture(&[], "research", 1, agent("Second search")),
            fixture(&[], "research", 1, close("finding")),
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
    return {"title": item["title"], "chat_id": item["chat_id"], "phase": item["phase"], "total": chats["total"], "more": "next_offset" in chats}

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
        Some(
            json!({"title":"Synthetic","chat_id":"1700000000000001","phase":"idle","total":1,"more":false})
        )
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
async def run(wf, inputs):
    point = await wf.checkpoint("1700000000000001")
    return (await wf.fork(point, "Check.", name="review"))["text"]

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
async def run(wf, inputs):
    started = await wf.start_chat("Inspect the sample.", name="worker")
    stopped = await wf.stop_chat(started["chat_id"], started["turn_id"])
    finished = await wf.start_chat_blocking("Inspect the sample.", name='run')
    window = await wf.read_chat(finished["chat_id"], {"limit": 1})
    point = await wf.checkpoint(window["chat_id"])
    forked = await wf.fork(point, "Inspect the sample.", name='fork')
    resumed = await wf.resume_chat(forked["chat_id"], "Continue.", name="resume")
    sent = await wf.resume_chat(resumed["chat_id"], "Synthetic message.", allow_steer=True, name="steer")
    saved = await wf.schedule(resumed["chat_id"], {"after":"4h", "busy":"skip", "body":"Synthetic reminder."})
    return {"stopped":stopped["outcome"], "view":window["transcript_view_id"], "forked":forked["chat_id"], "destination":sent["chat_id"], "schedule":saved["schedule_id"]}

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
            fixture(
                &[],
                "worker",
                1,
                receipt("sim:sim/1:1", "sim-turn:sim/1:1", "started", "one")
            ),
            observed(
                "workspace:stop_agent",
                1,
                json!({"kind":"stopAgent", "chatId":"sim:sim/1:1",
            "turnId":"sim-turn:sim/1:1", "outcome":"interrupt-requested"})
            ),
            fixture(&[], "run", 1, agent("synthetic completion")),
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
            fixture(&[], "fork", 1, agent("synthetic fork")),
            fixture(
                &[],
                "resume",
                1,
                receipt("sim:sim/6:1", "sim-turn:sim/7:1", "started", "resume")
            ),
            fixture(
                &[],
                "steer",
                1,
                receipt("sim:sim/6:1", "sim-turn:sim/7:1", "steered", "steer")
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
async def start_inspection(wf):
    return await wf.start_chat("Inspect the sample.", name="worker")

async def run(wf, inputs):
    first = await start_inspection(wf)
    second = await start_inspection(wf)
    return await wf.stop_chat(first["chat_id"], second["turn_id"])

workflow(name="Sample", run=run)
"#;
    let scenario = request(
        source,
        json!({}),
        json!([
            fixture(
                &[],
                "worker",
                1,
                receipt("sim:sim/1:1", "sim-turn:sim/1:1", "started", "one")
            ),
            fixture(
                &[],
                "worker",
                2,
                receipt("sim:sim/2:1", "sim-turn:sim/2:1", "started", "two")
            ),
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
async def run(wf, inputs):
    admitted = await wf.start_chat("Inspect the sample.", name="worker")
    return {"chat":admitted["chat_id"], "turn":admitted["turn_id"], "settled":"checkpoint" in admitted}

workflow(name="Sample", run=run)
"#,
        json!({}),
        json!([fixture(
            &[],
            "worker",
            1,
            receipt("sim:sim/1:1", "sim-turn:sim/1:1", "started", "one")
        )]),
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
    for (declaration, field) in [
        (r#"wf.start_chat_blocking("Write.", name="op")"#, "text"),
        (r#"wf.run_shell_blocking("true", name="op")"#, "output"),
    ] {
        let source = format!(
            "async def run(wf, inputs):\n    await {declaration}\n    return 'done'\nworkflow(name='Bound', run=run)"
        );
        for target_bytes in [limit - 1, limit, limit + 1] {
            for (domain, chat) in [
                (live(), "1700000000000001"),
                (Domain::Simulation, "sim:sim/1:1"),
            ] {
                let mut observed = if field == "text" {
                    completed_chat(chat, "turn", "", None)
                } else {
                    json!({"turn":{"result":{"kind":"shell","chatId":chat,"turnId":"turn","delivery":"started","status":"completed","error":null,"exitCode":0,"output":"","complete":true}}})
                };
                let result = &mut observed["turn"]["result"];
                let available = target_bytes - result.to_string().len();
                result[field] = json!("\"".repeat(available / 2) + &"x".repeat(available % 2));
                assert_eq!(result.to_string().len(), target_bytes);
                let scenario = request(
                    &source,
                    json!({}),
                    json!([fixture(&[], "op", 1, observed.clone())]),
                );
                let outcome = if domain == Domain::Simulation {
                    simulate(&scenario).evaluation
                } else {
                    live_step(
                        &scenario,
                        &mut ReplayPrefix::default(),
                        "op",
                        observed,
                        None,
                    )
                };
                let expected = if target_bytes <= limit {
                    EvaluationStatus::Completed
                } else {
                    EvaluationStatus::Invalid
                };
                assert_eq!(
                    outcome.status, expected,
                    "{declaration}, {target_bytes}: {:?}",
                    outcome.diagnostics
                );
                assert_eq!(
                    outcome.result,
                    (target_bytes <= limit).then(|| json!("done"))
                );
                assert_eq!(
                    outcome.operations[0]
                        .trace
                        .turn
                        .as_ref()
                        .map(|turn| json!(turn).to_string().len()),
                    (target_bytes <= limit).then_some(target_bytes)
                );
            }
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
    assert!(write.accepts.contains(&WorkflowObservationKind::Turn));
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
            WorkflowObservationKind::Turn,
            WorkflowObservationKind::Failure
        ]
    );
    let mut second_attempt = unknown_prefix.clone();
    second_attempt.journal.push(JournalEntry {
        attempt: 2,
        agent_chat_id: Some(ChatId::parse_str("1700000000000001").unwrap()),
        observation: observation(completed_chat(
            "1700000000000001",
            "turn-0",
            "A",
            Some("checkpoint-a"),
        )),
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
async def write_draft(wf, data):
    return await wf.start_chat_blocking("Draft.", name="write", data=data)

async def run(wf, inputs):
    async def leaf(branch):
        first = await write_draft(branch, {})
        second = await write_draft(branch, {"prior": first["text"]})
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
        assert_eq!(op.data["data"]["prior"], json!(prior));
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
        summary.request.data["data"]["verified"],
        json!([{"key":"manual","value":"verified"}])
    );
    assert_eq!(
        summary.request.data["data"]["audited"],
        json!([{"key":"manual","value":"audited"}])
    );
}

const ROLE_REVIEW: &str = r#"
async def run(wf, inputs):
    if inputs["has_quota"]:
        return await wf.start_chat_blocking("Review", name="primary", model=inputs["first"], data={"task":inputs["task"]})
    if inputs["task"] == "audit":
        return await wf.start_chat_blocking("Audit", name="audit", model=create_model_spec(executor_id="remote-b", agent_id="fixed", model="audit", reasoning_effort="low"))
    return await wf.start_chat_blocking("Review", name="backup", model=inputs["second"], agent_id="fixed", data={"task":inputs["task"]})
workflow(name="Review", inputs={"task":"text","has_quota":"boolean","first":"model","second":"model"}, run=run)
"#;

fn role_request(has_quota: bool) -> WorkflowSimulateRequest {
    let selected = if has_quota { "primary" } else { "backup" };
    let mut scenario = request(
        ROLE_REVIEW,
        json!({
            "task":"review", "has_quota":has_quota,
            "first":{"kind":"model","executorId":"remote-a","agentId":"chosen","model":"routed","apiProviderId":"provider","modelEndpointId":"endpoint","thinkingMode":"high"},
            "second":{"kind":"model","executorId":"remote-b","agentId":"fixed","model":"native","apiProviderId":null,"modelEndpointId":null,"thinkingMode":null}
        }),
        json!([fixture(&[], selected, 1, agent("done"))]),
    );
    scenario.bundle.run_defaults = Some(serde_json::from_value(json!({
        "modelSpec":{"kind":"model","executorId":"remote-a","agentId":"saved","model":"old","apiProviderId":"old-provider","modelEndpointId":"old-endpoint","thinkingMode":null},
        "permissionMode":"plan","scriptPermissions":"off",
        "inputDefaults":{"first":{"kind":"model","executorId":"remote-a","agentId":"prefill","model":"prefill","apiProviderId":null,"modelEndpointId":null,"thinkingMode":null}}
    })).unwrap());
    scenario
}

#[test]
fn role_preview_requires_explicit_inputs_and_preserves_declaration_constraints() {
    use garcon_contract::workflows::WorkflowValidateRequest;
    let scenario = role_request(true);
    let request = WorkflowValidateRequest {
        draft_revision: 1,
        bundle: scenario.bundle,
    };
    let interrupt = Interrupt::new();
    let inspected = garcon_workflows::validate(&request, &interrupt)
        .program
        .unwrap();
    let first = &inspected.actions[0];
    assert!(first.settings.dynamic_model);
    assert!(first.settings.model.is_none());
    assert_eq!(
        inspected.actions[2].settings.agent_id.as_deref(),
        Some("fixed")
    );
    let target = serde_json::from_value(json!({
        "agentId":"temporary","executorId":"local","projectPath":"/project",
        "modelSpec":{
            "kind":"model","executorId":"local","agentId":"temporary","model":"temporary",
            "apiProviderId":null,"modelEndpointId":null,"thinkingMode":null
        }
    }))
    .unwrap();
    let preview = garcon_workflows::validate_for_target(
        &request,
        Some(target),
        Some(&scenario.inputs),
        &interrupt,
    )
    .program
    .unwrap();
    assert!(preview.actions[0].settings.dynamic_model);
    assert!(preview.actions[2].settings.dynamic_model);
    assert_eq!(
        preview.actions[2].settings.agent_id.as_deref(),
        Some("fixed")
    );
    let audit = &preview.actions[1].settings;
    assert_eq!(audit.executor_id.as_deref(), Some("remote-b"));
    assert_eq!(audit.model.as_deref(), Some("audit"));
    assert_eq!(json!(audit.thinking_mode), "low");
    assert_eq!(
        garcon_workflows::validate(&request, &interrupt).program,
        Some(inspected)
    );
}

#[test]
fn role_quota_branch_dispatches_only_the_selected_declaration_and_replays_frozen_choices() {
    for (has_quota, selected, role) in [(true, "primary", "first"), (false, "backup", "second")] {
        let mut scenario = role_request(has_quota);
        let simulation = simulate(&scenario);
        assert_eq!(
            simulation.response.status,
            WorkflowSimulationStatus::Completed,
            "{:?}",
            simulation.response.diagnostics
        );
        assert_eq!(simulation.response.trace.len(), 1);
        assert_eq!(simulation.response.trace[0].action_id, selected);
        let mut prefix = ReplayPrefix::default();
        let completed = live_step(
            &scenario,
            &mut prefix,
            selected,
            agent("done"),
            Some("point"),
        );
        assert_eq!(completed.status, EvaluationStatus::Completed);
        assert_eq!(completed.operations.len(), 1);
        assert_eq!(
            completed.operations[0].request.data["model"],
            scenario.inputs[role]
        );
        assert_same_history(&completed, &replay(&scenario, live(), &prefix));
        let frozen = bundle_for(&scenario).with_inputs(&scenario.inputs);
        scenario.inputs.get_mut(role).unwrap()["model"] = json!("changed");
        assert_eq!(
            replay(&scenario, live(), &prefix).status,
            EvaluationStatus::Invalid
        );
        let changed = garcon_workflows::evaluate_approved(
            EvaluationRequest {
                bundle: &frozen,
                inputs: &scenario.inputs,
                domain: live(),
                prefix: &prefix,
                limits: &Limits::SERVER,
                interrupt: &Interrupt::new(),
            },
            completed.program.as_ref().unwrap(),
        );
        assert_eq!(changed.status, EvaluationStatus::Invalid);
        assert!(changed.operations.is_empty());
    }
}

#[test]
fn role_launch_checks_unused_branches_and_never_uses_saved_prefills() {
    for (key, value) in [
        ("first", None),
        (
            "second",
            Some(json!({"agentId":"different","model":"native"})),
        ),
        (
            "second",
            Some(json!({"agentId":"fixed","model":"native","executorId":"local"})),
        ),
        (
            "second",
            Some(json!({"agentId":"fixed","model":"native","thinkingMode":null})),
        ),
    ] {
        let mut scenario = role_request(true);
        scenario.inputs.remove(key);
        if let Some(value) = value {
            scenario.inputs.insert(key.into(), value);
        }
        let preview = garcon_workflows::validate_for_target(
            &garcon_contract::workflows::WorkflowValidateRequest {
                draft_revision: 1,
                bundle: scenario.bundle.clone(),
            },
            None,
            Some(&scenario.inputs),
            &Interrupt::new(),
        );
        assert!(preview.program.is_none(), "{key}");
        assert!(preview.diagnostics[0].message.contains(key));
        let run = simulate(&scenario);
        assert_eq!(run.response.status, WorkflowSimulationStatus::Invalid);
        assert!(run.response.trace.is_empty());
    }
}

#[test]
fn turn_snapshots_are_independent_and_replay_only_the_receipted_turn() {
    let source = r#"
async def run(wf, inputs):
    receipt = await wf.start_chat("Review", name="launch")
    snapshot = await wf.get_turn(receipt, wait=False, name="snapshot")
    final = await wf.get_turn(receipt, name="answer")
    return [receipt["kind"], receipt["receipt_id"], snapshot["status"], snapshot["text"] is None, final["text"]]

workflow(name="Review", run=run)
"#;
    let chat = "sim:sim/1:1";
    let turn = "sim-turn:sim/1:1";
    let result = |turn_id: &str, status: &str, text: Option<&str>| {
        json!({"turn":{"result":{"kind":"chat","chatId":chat,"turnId":turn_id,
            "delivery":"started","status":status,"text":text,"error":null,"checkpoint":null}}})
    };
    let mut scenario = request(
        source,
        json!({}),
        json!([
            fixture(&[], "launch", 1, receipt(chat, turn, "started", "review")),
            fixture(&[], "snapshot", 1, result(turn, "running", None)),
            fixture(&[], "answer", 1, result(turn, "completed", Some("done")))
        ]),
    );
    let run = simulate(&scenario);
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        run.response.result,
        Some(json!(["chat", "review", "running", true, "done"]))
    );
    assert_same_history(
        &run.evaluation,
        &replay(&scenario, Domain::Simulation, &run.prefix),
    );
    scenario.scenario[2].observation =
        observation(result("sim-turn:sim/2:1", "completed", Some("wrong")));
    let refused = simulate(&scenario);
    assert_status(&refused.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(codes(&refused.response), ["observation-rejected"]);
}

#[test]
fn failed_shell_turn_stops_by_default_and_returns_verified_details_when_unchecked() {
    for check in ["", ", check=False"] {
        let source = format!(
            r#"
async def run(wf, inputs):
    receipt = await wf.run_shell("exit 7", name="launch")
    result = await wf.get_turn(receipt, name="read"{check})
    return [result["kind"], result["status"], result["exit_code"], result["output"], result["complete"], result["error"]]

workflow(name="Command", run=run)
"#
        );
        let mut accepted = receipt("sim:sim/1:1", "sim-turn:sim/1:1", "started", "command");
        accepted["receipt"]["receipt"]["kind"] = json!("shell");
        let outcome = json!({"turn":{"result":{"kind":"shell","chatId":"sim:sim/1:1","turnId":"sim-turn:sim/1:1",
            "delivery":"started","status":"failed","exitCode":7,"output":"failed","complete":true,"error":"exit 7"}}});
        let scenario = request(
            &source,
            json!({}),
            json!([
                fixture(&[], "launch", 1, accepted),
                fixture(&[], "read", 1, outcome)
            ]),
        );
        let run = simulate(&scenario);
        if check.is_empty() {
            assert_status(&run.response, WorkflowSimulationStatus::Failed);
            assert!(run.response.result.is_none());
        } else {
            assert_status(&run.response, WorkflowSimulationStatus::Completed);
            assert_eq!(
                run.response.result,
                Some(json!(["shell", "failed", 7, "failed", true, "exit 7"]))
            );
        }
        assert_same_history(
            &run.evaluation,
            &replay(&scenario, Domain::Simulation, &run.prefix),
        );
    }
}

#[test]
fn later_model_and_project_answers_feed_the_same_invocation_on_replay() {
    let source = r#"
async def run(wf, inputs):
    fields = await wf.ask("Select", name="select", fields={"reviewer":"model", "repo":{"type":"project", "allow_new":True}})
    reviewer = fields["reviewer"]
    repo = fields["repo"]
    result = await wf.start_chat_blocking("Review", name="review", model=reviewer, project=repo)
    return [executor_of(reviewer), repo["project_path"], reviewer["provider_id"] is None, result["text"]]
workflow(name="Later choices", run=run)
"#;
    let fields = json!({
        "reviewer":{"kind":"model","executorId":"remote","agentId":"writer","model":"native","apiProviderId":null,"modelEndpointId":null,"thinkingMode":null},
        "repo":{"kind":"project","executorId":"remote","projectPath":"/repo"}
    });
    let scenario = request(
        source,
        json!({}),
        json!([
            fixture(&[], "select", 1, decision("", fields.clone())),
            fixture(&[], "review", 1, agent("done"))
        ]),
    );
    let run = simulate(&scenario);
    assert_status(&run.response, WorkflowSimulationStatus::Completed);
    assert_eq!(
        run.response.result,
        Some(json!(["remote", "/repo", true, "done"]))
    );
    let invocation = &run.evaluation.operations[1].request.data;
    assert_eq!(invocation["model"], fields["reviewer"]);
    assert_eq!(invocation["project"], fields["repo"]);
    assert_same_history(
        &run.evaluation,
        &replay(&scenario, Domain::Simulation, &run.prefix),
    );
    let mut mismatched = fields;
    mismatched["repo"]["executorId"] = json!("other");
    let rejected = simulate(&request(
        source,
        json!({}),
        json!([fixture(&[], "select", 1, decision("", mismatched))]),
    ));
    assert_status(&rejected.response, WorkflowSimulationStatus::Error);
    assert_eq!(rejected.evaluation.applied, 1);
    assert!(rejected.evaluation.frontier().next().is_none());
}

#[test]
fn modified_receipts_cannot_read_another_submission() {
    let source = r#"
async def run(wf, inputs):
    receipt = await wf.start_chat("Review", name="launch")
    receipt[inputs["key"]] = inputs["replacement"]
    return await wf.get_turn(receipt, name="read")
workflow(name="Changed receipt", run=run, inputs={"key":"text", "replacement":"text"})
"#;
    for (key, replacement) in [
        ("chat_id", "sim:sim/2:1"),
        ("turn_id", "sim-turn:sim/2:1"),
        ("receipt_id", "different"),
        ("kind", "shell"),
        ("delivery", "steered"),
    ] {
        let scenario = request(
            source,
            json!({"key":key,"replacement":replacement}),
            json!([fixture(
                &[],
                "launch",
                1,
                receipt("sim:sim/1:1", "sim-turn:sim/1:1", "started", "review")
            )]),
        );
        let run = simulate(&scenario);
        assert_status(&run.response, WorkflowSimulationStatus::Error);
        assert_eq!(run.evaluation.applied, 1);
        assert!(run.evaluation.frontier().next().is_none());
    }
}

#[test]
fn refused_resumes_can_steer_on_retry_in_simulation_and_live_replay() {
    let chat = "1700000000000001";
    let mut completed = completed_chat(chat, "active", "answer", None);
    completed["turn"]["result"]["delivery"] = json!("steered");
    for (method, accepted) in [
        ("resume_chat", receipt(chat, "active", "steered", "retry")),
        ("resume_chat_blocking", completed),
    ] {
        let source = format!(
            r#"
async def run(wf, inputs):
    result = await wf.{method}("{chat}", "Continue", allow_steer=True, name="resume")
    return [result["delivery"], result["turn_id"]]

workflow(name="Resume", run=run)
"#
        );
        let refused = json!({"refused":{"message":"Unavailable"}});
        let scenario = request(
            &source,
            json!({}),
            json!([
                fixture(&[], "resume", 1, refused.clone()),
                fixture(&[], "resume", 1, accepted.clone())
            ]),
        );
        let run = simulate(&scenario);
        assert_status(&run.response, WorkflowSimulationStatus::Completed);
        assert_same_history(
            &run.evaluation,
            &replay(&scenario, Domain::Simulation, &run.prefix),
        );
        let mut prefix = ReplayPrefix::default();
        assert_eq!(
            live_step(&scenario, &mut prefix, "resume", refused, None).status,
            EvaluationStatus::Failed
        );
        let retried = live_step(&scenario, &mut prefix, "resume", accepted, None);
        for evaluation in [&run.evaluation, &retried] {
            assert_eq!(evaluation.status, EvaluationStatus::Completed);
            assert_eq!(evaluation.result, Some(json!(["steered", "active"])));
            let attempts = &evaluation.operations[0].trace.attempts;
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[0].status, WorkflowOperationStatus::Failed);
            assert_eq!(attempts[1].number, 2);
            assert_eq!(attempts[1].status, WorkflowOperationStatus::Completed);
        }
    }
}

#[test]
fn a_failed_started_resume_stays_idle_only_even_after_a_later_refusal() {
    let source = r#"
async def run(wf, inputs):
    result = await wf.resume_chat_blocking("1700000000000001", "Continue", allow_steer=True, name="resume")
    return result["delivery"]

workflow(name="Resume", run=run)
"#;
    let chat = "1700000000000001";
    let failed = json!({"turn":{"result":{"kind":"chat","chatId":chat,"turnId":"first","delivery":"started",
        "status":"failed","text":null,"checkpoint":null,"error":"Failed"}}});
    let refused = json!({"refused":{"message":"Busy"}});
    for (delivery, expected) in [
        ("steered", EvaluationStatus::Invalid),
        ("started", EvaluationStatus::Completed),
    ] {
        let mut retried = completed_chat(chat, "next", "answer", None);
        retried["turn"]["result"]["delivery"] = json!(delivery);
        let scenario = request(
            source,
            json!({}),
            json!([
                fixture(&[], "resume", 1, failed.clone()),
                fixture(&[], "resume", 1, refused.clone()),
                fixture(&[], "resume", 1, retried.clone())
            ]),
        );
        let run = simulate(&scenario);
        let mut prefix = ReplayPrefix::default();
        for (observation, expected_turn) in
            [(failed.clone(), Some("first")), (refused.clone(), None)]
        {
            let attempt = live_step(&scenario, &mut prefix, "resume", observation, None);
            assert_eq!(attempt.status, EvaluationStatus::Failed);
            assert_eq!(
                attempt.operations[0]
                    .trace
                    .turn
                    .as_ref()
                    .map(|result| result.turn_id()),
                expected_turn
            );
        }
        let replayed = live_step(&scenario, &mut prefix, "resume", retried, None);
        for evaluation in [&run.evaluation, &replayed] {
            assert_eq!(evaluation.status, expected);
            if expected == EvaluationStatus::Invalid {
                assert_eq!(evaluation.diagnostics[0].code, "observation-rejected");
                assert_eq!(evaluation.applied, 2);
            } else {
                assert_eq!(evaluation.result, Some(json!("started")));
            }
        }
    }
}

#[test]
fn blocking_resume_reconciles_only_the_uncertain_retry_turn() {
    let source = r#"
async def run(wf, inputs):
    result = await wf.resume_chat_blocking("1700000000000001", "Continue", allow_steer=True, name="resume")
    return result["turn_id"]

workflow(name="Resume", run=run)
"#;
    let chat = "1700000000000001";
    let failed = json!({"turn":{"result":{"kind":"chat","chatId":chat,"turnId":"first","delivery":"started",
        "status":"failed","text":null,"checkpoint":null,"error":"Failed"}}});
    let mut identified = failed.clone();
    identified["turn"]["result"]["status"] = json!("unknown");
    identified["turn"]["result"]["turnId"] = json!("second");
    for (uncertain, turn, delivery, expected) in [
        (
            unknown("Delivery uncertain"),
            "second",
            "started",
            EvaluationStatus::Completed,
        ),
        (
            unknown("Delivery uncertain"),
            "second",
            "steered",
            EvaluationStatus::Invalid,
        ),
        (
            identified.clone(),
            "second",
            "started",
            EvaluationStatus::Completed,
        ),
        (identified, "other", "started", EvaluationStatus::Invalid),
    ] {
        let mut completed = completed_chat(chat, turn, "answer", None);
        completed["turn"]["result"]["delivery"] = json!(delivery);
        let scenario = request(
            source,
            json!({}),
            json!([
                fixture(&[], "resume", 1, failed.clone()),
                fixture(&[], "resume", 1, uncertain.clone()),
                fixture(&[], "resume", 1, completed.clone())
            ]),
        );
        let run = simulate(&scenario);
        let mut prefix = ReplayPrefix::default();
        assert_eq!(
            live_step(&scenario, &mut prefix, "resume", failed.clone(), None).status,
            EvaluationStatus::Failed
        );
        let expected_turn = uncertain.get("turn").map(|_| "second");
        let pending = live_step(&scenario, &mut prefix, "resume", uncertain, None);
        let mut partial = scenario.clone();
        partial.scenario.truncate(2);
        let simulated = simulate(&partial);
        for evaluation in [&pending, &simulated.evaluation] {
            assert_eq!(evaluation.status, EvaluationStatus::Unknown);
            let trace = &evaluation.operations[0].trace;
            assert_eq!(trace.attempts.last().unwrap().number, 2);
            assert_eq!(
                trace.turn.as_ref().map(|result| result.turn_id()),
                expected_turn
            );
        }
        let replayed = live_step(&scenario, &mut prefix, "resume", completed, None);
        for evaluation in [&run.evaluation, &replayed] {
            assert_eq!(evaluation.status, expected);
            if expected == EvaluationStatus::Invalid {
                assert_eq!(evaluation.applied, 2);
                assert_eq!(evaluation.diagnostics[0].code, "observation-rejected");
            } else {
                assert_eq!(evaluation.result, Some(json!("second")));
                let attempts = &evaluation.operations[0].trace.attempts;
                assert_eq!(attempts.len(), 2);
                assert_eq!(attempts[0].status, WorkflowOperationStatus::Failed);
                assert_eq!(attempts[1].number, 2);
                assert_eq!(attempts[1].status, WorkflowOperationStatus::Completed);
            }
        }
    }
}
