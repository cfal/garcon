use std::collections::{BTreeSet, HashMap};

use garcon_chats::script_invocations::{MAX_COMMANDS_PER_INPUT, ScriptAdmission, ScriptReplyChain};
use garcon_contract::{
    chat_command_contracts::ChatStartOrigin,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatMessage,
    script_result::ScriptResultStatus,
};
use garcon_execution::{
    control_state::StoredQueueEntryStatus,
    managed_operation::{
        ManagedAttemptFence, ManagedChatStart, ManagedSignalIntake, ManagedStartKind,
        ManagedTurnEvent, ManagedTurnEvidence, ManagedTurnKey, dispatch::ManagedOperations,
        observer::ManagedTurnObserver,
    },
    start_commands::ChatStartInput,
};
use garcon_interface::producer::{AgentFinalResponse, AgentRunOutcome};
use garcon_ledger::{
    contracts::{LedgerRow, LedgerUserInputDetail},
    presentation::ledger_row_to_message,
    service::AppendInput,
};

use crate::workflows::test_support::{ManagedExecution, ManagedExecutionAdapter};

use super::{
    provider::HeldRun,
    script_policy_denials::{
        command_limit_notices, disable_local_scripts, enable_workspace_scripts,
        publish_active_batch, script_notices, script_request, steerable_provider,
    },
    *,
};

const LIMIT: usize = MAX_COMMANDS_PER_INPUT;
const LIMIT_CODE: &str = "COMMAND_LIMIT_REACHED";
const LIMIT_MESSAGE: &str = "Not run: 25 commands used since the last message. Sum up what is done, name open helper chats, and wait for a new message. Further blocks get no answer. Watch notices and workflow reports still arrive, but allow no further blocks.";

fn activity_store(f: &Fixture) -> Rc<garcon_chats::script_activities::ScriptActivityStore> {
    f.controller.chats().script_activities.clone()
}

async fn wait_until(mut condition: impl FnMut() -> bool) {
    timeout(WAIT, async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("expected condition was not reached");
}

async fn publish_blocks(f: &Fixture, range: std::ops::RangeInclusive<usize>) {
    let contents = range
        .map(|index| script_request(&format!("return {index}")))
        .collect::<Vec<_>>();
    for chunk in contents.chunks(5) {
        publish_active_batch(f, chunk);
        let activities = activity_store(f);
        wait_until(|| activities.is_empty()).await;
        f.ledger.drain_commit_notifications().await;
    }
}

async fn open_limit_fixture() -> (Fixture, Rc<Provider>, HeldRun, String) {
    let root = tempfile::tempdir().unwrap();
    enable_workspace_scripts(root.path()).await;
    let provider = steerable_provider();
    let (held_tx, held_rx) = oneshot::channel();
    provider.held_terminal.set(Some(held_tx));
    let f = Fixture::open_in(root, true, provider.clone(), None, None).await;
    let (status, _, body) = f
        .http(
            "POST",
            "run",
            json!({
                "chatId": CHAT,
                "transcriptViewId": f.view.as_str(),
                "clientRequestId": "limit-run",
                "clientMessageId": "limit-prompt",
                "command": "Synthetic limit prompt",
            }),
        )
        .await;
    assert_eq!(status, 202, "{body}");
    let run = body["turnId"].as_str().unwrap().to_owned();
    let held = timeout(WAIT, held_rx).await.unwrap().unwrap();
    held.steerable().unwrap();
    assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(run.as_str()));
    (f, provider, held, run)
}

fn outcome_rows_for(f: &Fixture, chat: &str) -> Vec<LedgerRow> {
    let rows = f.rows(chat).unwrap();
    script_notices(&rows, "script-outcome")
        .into_iter()
        .cloned()
        .collect()
}

fn outcome_rows(f: &Fixture) -> Vec<LedgerRow> {
    outcome_rows_for(f, CHAT)
}

fn limit_outcome_rows_for(f: &Fixture, chat: &str) -> Vec<LedgerRow> {
    outcome_rows_for(f, chat)
        .into_iter()
        .filter(|row| notice_value(row).unwrap()["code"] == json!(LIMIT_CODE))
        .collect()
}

fn limit_outcome_rows(f: &Fixture) -> Vec<LedgerRow> {
    outcome_rows(f)
        .into_iter()
        .filter(|row| notice_value(row).unwrap()["code"] == json!(LIMIT_CODE))
        .collect()
}

fn invocation_id(row: &LedgerRow) -> String {
    notice_value(row).unwrap()["invocationId"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn agent_inputs_with(provider: &Provider, needle: &str) -> Vec<String> {
    let steers = provider.steers.borrow();
    let resumed = provider.resumed.borrow();
    steers
        .iter()
        .map(|steer| steer.input.clone())
        .chain(resumed.iter().cloned())
        .filter(|input| input.contains(needle))
        .collect()
}

fn assert_limit_agent_input(input: &str) -> u64 {
    assert!(input.contains(LIMIT_MESSAGE), "{input}");
    let json = input
        .split("<garcon-script-result>\n")
        .nth(1)
        .and_then(|rest| rest.split("\n</garcon-script-result>").next())
        .expect("script result frame");
    let value: Value = garcon_js::json::from_str(json).unwrap();
    assert_eq!(value["status"], json!("error"));
    assert_eq!(value["chatDataStatus"], json!("unchanged"));
    assert_eq!(value["error"]["phase"], json!("limit"));
    assert_eq!(value["error"]["code"], json!(LIMIT_CODE));
    assert_eq!(value["error"]["message"], json!(LIMIT_MESSAGE));
    assert_eq!(value["effects"], json!([]));
    value["requestOrdinal"].as_u64().unwrap()
}

fn assert_limit_outcome(row: &LedgerRow, request: &LedgerRow) {
    let detail = notice_value(row).unwrap();
    assert_eq!(detail["code"], json!(LIMIT_CODE));
    assert_eq!(detail["status"], json!("error"));
    assert_eq!(
        detail["invocationId"],
        notice_value(request).unwrap()["invocationId"]
    );
    assert_eq!(detail["requestOrdinal"], json!(request.ordinal));
    assert_eq!(detail["returnKind"], json!("silent"));
    assert_eq!(detail["effectCount"], json!(0));
    let ChatMessage::ToolResult(result) = ledger_row_to_message(CHAT, row).unwrap() else {
        panic!("expected a script tool result");
    };
    let content = result.script_result_content().unwrap();
    assert_eq!(content.code.as_deref(), Some(LIMIT_CODE));
    assert_eq!(content.status, ScriptResultStatus::Error);
    assert_eq!(content.request_ordinal, request.ordinal);
}

fn chat_mutation_lock(f: &Fixture) -> Rc<garcon_base::keyed_lock::KeyedLock> {
    f.controller
        .chats()
        .execution
        .start_commands
        .support
        .chat_mutation_lock
        .clone()
}

async fn hold_chat_mutation_lock(
    f: &Fixture,
    chat: &str,
) -> (tokio::task::JoinHandle<()>, oneshot::Sender<()>) {
    let lock = chat_mutation_lock(f);
    let lock_key = format!("chat:{chat}");
    let (locked_tx, locked_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let task = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &lock_key,
            || async move {
                let _ = locked_tx.send(());
                let _ = release_rx.await;
            },
            None,
        )
        .await
        .unwrap();
    });
    timeout(WAIT, locked_rx).await.unwrap().unwrap();
    (task, release_tx)
}

async fn release_lock(
    f: &Fixture,
    task: tokio::task::JoinHandle<()>,
    release: oneshot::Sender<()>,
) {
    release.send(()).unwrap();
    task.await.unwrap();
    settle(f).await;
}

async fn settle(f: &Fixture) {
    chat_mutation_lock(f)
        .run_exclusive(&format!("chat:{CHAT}"), || async {}, None)
        .await
        .unwrap();
    f.ledger.drain_commit_notifications().await;
}

async fn wait_control_drained_and_idle(f: &Fixture, chat: &str) {
    timeout(WAIT, async {
        loop {
            let control = f
                .execution()
                .read_chat_execution_control(chat)
                .await
                .unwrap();
            let queued_user = control
                .entries
                .iter()
                .any(|entry| entry.status == StoredQueueEntryStatus::Queued);
            if control.control_entries.is_empty()
                && !queued_user
                && f.ledger.active_run_id(chat).is_none()
                && !f.execution().owns_execution(chat)
                && activity_store(f).is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("control queue drained and chat became idle");
    timeout(WAIT, f.execution().wait_for_dispatches())
        .await
        .unwrap()
        .unwrap();
}

fn commit_person_input(f: &Fixture, tag: &str) {
    let ChatMessage::User(input) =
        message("user-message", AT, &format!("Synthetic person input {tag}"))
    else {
        panic!("expected user message");
    };
    f.with_writer(CHAT, || {
        f.ledger.append_input_and_compose(
            CHAT,
            AppendInput {
                view_id: &f.view,
                detail: &LedgerUserInputDetail {
                    client_message_id: Some(format!("synthetic-limit-input-{tag}")),
                    message: input,
                    attachments: vec![],
                    steer: false,
                    preamble_boundary: None,
                    preamble_prefix_receipt: None,
                },
                excluded_ordinals: None,
                preamble_boundary: None,
                preambles: &[],
            },
        )
    })
    .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Revocation {
    BudgetReset,
    ScriptsOff,
    Fenced,
    Archived,
    Stopped,
}

const REVOCATIONS: [Revocation; 5] = [
    Revocation::BudgetReset,
    Revocation::ScriptsOff,
    Revocation::Fenced,
    Revocation::Archived,
    Revocation::Stopped,
];

async fn apply_revocation(f: &Fixture, run: &str, revocation: Revocation) {
    match revocation {
        Revocation::BudgetReset => commit_person_input(f, "budget-reset"),
        Revocation::ScriptsOff => {
            let settings = f.controller.chats().settings.clone();
            let mut policy = settings.script_policy().unwrap();
            policy.local_script.limit = serde_json::from_value(json!("off")).unwrap();
            settings.set_script_policy(policy).await.unwrap();
        }
        Revocation::Fenced => f
            .controller
            .chats()
            .execution
            .runtime
            .registry
            .runtime_sessions()
            .fence_script_producer(CHAT, run),
        Revocation::Archived => {
            let settings = f.controller.chats().settings.clone();
            timeout(WAIT, settings.toggle_archive(CHAT))
                .await
                .unwrap()
                .unwrap();
            assert!(settings.is_archived(CHAT));
        }
        Revocation::Stopped => {
            timeout(WAIT, f.execution().stop_active_turn(CHAT))
                .await
                .unwrap()
                .unwrap();
        }
    }
}

#[tokio::test]
async fn limit_refusal_answers_agent_once_and_stays_silent_until_new_input() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, _held, _run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=LIMIT).await;
            assert_eq!(outcome_rows(&f).len(), LIMIT);
            assert!(command_limit_notices(&f.rows(CHAT).unwrap()).is_empty());

            publish_blocks(&f, LIMIT + 1..=LIMIT + 1).await;
            wait_until(|| {
                limit_outcome_rows(&f).len() == 1
                    && agent_inputs_with(&provider, LIMIT_CODE).len() == 1
            })
            .await;
            publish_blocks(&f, LIMIT + 2..=LIMIT + 5).await;
            settle(&f).await;

            let (status, _, reply) = f
                .http(
                    "POST",
                    "steer",
                    json!({
                        "chatId": CHAT,
                        "clientRequestId": "limit-reset",
                        "clientMessageId": "limit-reset-message",
                        "content": "Synthetic new input",
                        "transcriptViewId": f.view.as_str(),
                    }),
                )
                .await;
            assert_eq!(status, 202, "{reply}");

            publish_blocks(&f, LIMIT + 6..=2 * LIMIT + 5).await;
            publish_blocks(&f, 2 * LIMIT + 6..=2 * LIMIT + 6).await;
            publish_blocks(&f, 2 * LIMIT + 7..=2 * LIMIT + 10).await;
            wait_until(|| {
                outcome_rows(&f).len() == 2 * LIMIT + 2
                    && limit_outcome_rows(&f).len() == 2
                    && agent_inputs_with(&provider, LIMIT_CODE).len() == 2
            })
            .await;
            settle(&f).await;

            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            assert_eq!(requests.len(), 2 * LIMIT + 10);
            let outcomes = outcome_rows(&f);
            let answered_ordinals: BTreeSet<u64> = outcomes
                .iter()
                .map(|row| {
                    notice_value(row).unwrap()["requestOrdinal"]
                        .as_u64()
                        .unwrap()
                })
                .collect();
            assert_eq!(answered_ordinals.len(), outcomes.len());
            let expected_ordinals: BTreeSet<u64> = requests
                .iter()
                .enumerate()
                .filter(|(index, _)| {
                    let position = index + 1;
                    !(LIMIT + 2..=LIMIT + 5).contains(&position)
                        && !(2 * LIMIT + 7..=2 * LIMIT + 10).contains(&position)
                })
                .map(|(_, row)| row.ordinal)
                .collect();
            assert_eq!(answered_ordinals, expected_ordinals);
            let limits = limit_outcome_rows(&f);
            assert_limit_outcome(&limits[0], requests[LIMIT]);
            assert_limit_outcome(&limits[1], requests[2 * LIMIT + 5]);
            let input_ordinals: BTreeSet<u64> = agent_inputs_with(&provider, LIMIT_CODE)
                .iter()
                .map(|input| assert_limit_agent_input(input))
                .collect();
            assert_eq!(
                input_ordinals,
                BTreeSet::from([requests[LIMIT].ordinal, requests[2 * LIMIT + 5].ordinal])
            );
            assert_eq!(command_limit_notices(&rows).len(), 2);
            f.close().await;
            assert_eq!(agent_inputs_with(&provider, LIMIT_CODE).len(), 2);
        })
        .await;
}

#[tokio::test]
async fn limit_answer_waits_behind_full_queue_without_overtaking_accepted_blocks() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, _held, _run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=(LIMIT - 8)).await;
            assert_eq!(outcome_rows(&f).len(), LIMIT - 8);

            let (holder, release) = hold_chat_mutation_lock(&f, CHAT).await;
            let waiting: Vec<String> = ((LIMIT - 7)..=LIMIT)
                .map(|index| script_request(&format!("return {index}")))
                .collect();
            assert_eq!(waiting.len(), 8);
            publish_active_batch(&f, &waiting);
            wait_until(|| activity_store(&f).len() == 8).await;

            publish_active_batch(&f, &[script_request(&format!("return {}", LIMIT + 1))]);
            wait_until(|| command_limit_notices(&f.rows(CHAT).unwrap()).len() == 1).await;
            wait_until(|| activity_store(&f).len() == 9).await;

            release_lock(&f, holder, release).await;
            wait_until(|| {
                activity_store(&f).is_empty()
                    && outcome_rows(&f).len() == LIMIT + 1
                    && agent_inputs_with(&provider, LIMIT_CODE).len() == 1
            })
            .await;
            settle(&f).await;

            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            assert_eq!(requests.len(), LIMIT + 1);
            let outcomes = outcome_rows(&f);
            let by_invocation: HashMap<String, u64> = outcomes
                .iter()
                .map(|row| (invocation_id(row), row.ordinal))
                .collect();
            let limit_ordinal = limit_outcome_rows(&f)[0].ordinal;
            for request in &requests[(LIMIT - 8)..LIMIT] {
                let outcome_ordinal = by_invocation[&invocation_id(request)];
                assert!(
                    outcome_ordinal < limit_ordinal,
                    "an accepted block outcome must commit before the limit answer"
                );
            }
            let limits = limit_outcome_rows(&f);
            assert_limit_outcome(&limits[0], requests[LIMIT]);
            assert_eq!(
                assert_limit_agent_input(&agent_inputs_with(&provider, LIMIT_CODE)[0]),
                requests[LIMIT].ordinal
            );
            assert_eq!(command_limit_notices(&rows).len(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn limit_answer_follows_five_accepted_blocks_from_one_message() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, _held, _run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=(LIMIT - 5)).await;

            let (holder, release) = hold_chat_mutation_lock(&f, CHAT).await;
            let batch: Vec<String> = ((LIMIT - 4)..=(LIMIT + 1))
                .map(|index| script_request(&format!("return {index}")))
                .collect();
            assert_eq!(batch.len(), 6);
            publish_active_batch(&f, &batch);
            wait_until(|| {
                command_limit_notices(&f.rows(CHAT).unwrap()).len() == 1
                    && activity_store(&f).len() == 6
            })
            .await;
            release_lock(&f, holder, release).await;
            wait_until(|| {
                activity_store(&f).is_empty()
                    && outcome_rows(&f).len() == LIMIT + 1
                    && agent_inputs_with(&provider, LIMIT_CODE).len() == 1
            })
            .await;
            settle(&f).await;

            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            let outcomes = outcome_rows(&f);
            let by_invocation: HashMap<String, u64> = outcomes
                .iter()
                .map(|row| (invocation_id(row), row.ordinal))
                .collect();
            let limits = limit_outcome_rows(&f);
            assert_eq!(limits.len(), 1);
            assert_limit_outcome(&limits[0], requests[LIMIT]);
            for request in &requests[(LIMIT - 5)..LIMIT] {
                assert!(by_invocation[&invocation_id(request)] < limits[0].ordinal);
            }
            assert_eq!(command_limit_notices(&rows).len(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn committed_blocks_count_through_first_refusal_when_queue_is_full() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, _held, _run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=(LIMIT - 9)).await;
            assert_eq!(outcome_rows(&f).len(), LIMIT - 9);

            let (holder, release) = hold_chat_mutation_lock(&f, CHAT).await;
            let waiting: Vec<String> = ((LIMIT - 8)..=(LIMIT - 1))
                .map(|index| script_request(&format!("return {index}")))
                .collect();
            assert_eq!(waiting.len(), 8);
            publish_active_batch(&f, &waiting);
            wait_until(|| activity_store(&f).len() == 8).await;

            publish_active_batch(
                &f,
                &[
                    script_request(&format!("return {LIMIT}")),
                    script_request(&format!("return {}", LIMIT + 1)),
                ],
            );
            wait_until(|| command_limit_notices(&f.rows(CHAT).unwrap()).len() == 1).await;
            wait_until(|| activity_store(&f).len() == 9).await;
            release_lock(&f, holder, release).await;
            wait_until(|| activity_store(&f).is_empty()).await;
            settle(&f).await;

            publish_blocks(&f, LIMIT + 2..=(LIMIT + 2)).await;
            settle(&f).await;

            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            assert_eq!(requests.len(), LIMIT + 2);
            let outcomes = outcome_rows(&f);
            assert_eq!(outcomes.len(), LIMIT);
            let answered: BTreeSet<u64> = outcomes
                .iter()
                .map(|row| {
                    notice_value(row).unwrap()["requestOrdinal"]
                        .as_u64()
                        .unwrap()
                })
                .collect();
            let mut expected: BTreeSet<u64> = requests[..(LIMIT - 1)]
                .iter()
                .map(|row| row.ordinal)
                .collect();
            expected.insert(requests[LIMIT].ordinal);
            assert_eq!(
                answered, expected,
                "25 failed to enqueue, 26 hit the limit, 27 was refused"
            );
            assert_eq!(command_limit_notices(&rows).len(), 1);
            let limits = limit_outcome_rows(&f);
            assert_limit_outcome(&limits[0], requests[LIMIT]);
            assert_eq!(
                assert_limit_agent_input(&agent_inputs_with(&provider, LIMIT_CODE)[0]),
                requests[LIMIT].ordinal
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn limit_answer_drops_before_publish_when_state_revokes_while_it_waits() {
    for revocation in REVOCATIONS {
        LocalSet::new()
            .run_until(async move {
                let (f, provider, _held, run) = open_limit_fixture().await;
                publish_blocks(&f, 1..=LIMIT).await;
                let (holder, release) = hold_chat_mutation_lock(&f, CHAT).await;
                publish_active_batch(&f, &[script_request(&format!("return {}", LIMIT + 1))]);
                wait_until(|| {
                    command_limit_notices(&f.rows(CHAT).unwrap()).len() == 1
                        && activity_store(&f).len() == 1
                })
                .await;
                timeout(WAIT, apply_revocation(&f, &run, revocation))
                    .await
                    .expect("revocation applies while limit answer waits on publish lock");

                release_lock(&f, holder, release).await;
                wait_until(|| activity_store(&f).is_empty()).await;
                settle(&f).await;
                assert_eq!(
                    limit_outcome_rows(&f).len(),
                    0,
                    "{revocation:?} must suppress publication while limit answer waits"
                );
                assert_eq!(
                    outcome_rows(&f).len(),
                    LIMIT,
                    "{revocation:?} must not publish an outcome for the refused block"
                );
                f.close().await;
                assert!(
                    agent_inputs_with(&provider, LIMIT_CODE).is_empty(),
                    "{revocation:?} must suppress delivery before publish"
                );
            })
            .await;
    }
}

#[tokio::test]
async fn queued_limit_answer_delivers_after_run_finishes_without_revocation() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, held, _run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=LIMIT).await;
            provider.steer_available.set(false);
            publish_blocks(&f, LIMIT + 1..=LIMIT + 1).await;
            wait_until(|| limit_outcome_rows(&f).len() == 1 && activity_store(&f).is_empty()).await;
            settle(&f).await;
            assert!(agent_inputs_with(&provider, LIMIT_CODE).is_empty());

            held.finish().unwrap();
            wait_until(|| agent_inputs_with(&provider, LIMIT_CODE).len() == 1).await;
            let expected_ordinal =
                script_notices(&f.rows(CHAT).unwrap(), "script-request")[LIMIT].ordinal;
            assert_eq!(
                assert_limit_agent_input(&agent_inputs_with(&provider, LIMIT_CODE)[0]),
                expected_ordinal
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn limit_answer_drops_at_delivery_when_state_revokes_after_publish() {
    for revocation in REVOCATIONS {
        LocalSet::new()
            .run_until(async move {
                let (f, provider, held, run) = open_limit_fixture().await;
                publish_blocks(&f, 1..=LIMIT).await;
                provider.steer_available.set(false);
                publish_blocks(&f, LIMIT + 1..=LIMIT + 1).await;
                wait_until(|| limit_outcome_rows(&f).len() == 1 && activity_store(&f).is_empty())
                    .await;
                settle(&f).await;
                assert_eq!(limit_outcome_rows(&f).len(), 1);
                assert!(
                    agent_inputs_with(&provider, LIMIT_CODE).is_empty(),
                    "{revocation:?} precondition: answer is queued, not delivered yet"
                );

                timeout(WAIT, apply_revocation(&f, &run, revocation))
                    .await
                    .expect("revocation applies while answer is queued for delivery");
                if matches!(revocation, Revocation::Stopped) {
                    let control = super::http_queue::control(&f).await;
                    if let Some(pause) = control["queue"]["pause"].as_object() {
                        let (status, _, body) = f
                            .http(
                                "POST",
                                "queue/resume",
                                json!({"chatId": CHAT, "pauseId": pause["id"]}),
                            )
                            .await;
                        assert_eq!(status, 200, "{body}");
                    }
                }
                held.finish().unwrap();
                wait_control_drained_and_idle(&f, CHAT).await;
                assert_eq!(limit_outcome_rows(&f).len(), 1);
                assert!(
                    agent_inputs_with(&provider, LIMIT_CODE).is_empty(),
                    "{revocation:?} must drop the already-published answer before delivery"
                );
                f.close().await;
                assert!(
                    agent_inputs_with(&provider, LIMIT_CODE).is_empty(),
                    "{revocation:?} must keep silence after close"
                );
            })
            .await;
    }
}

const CHILD_FINAL_TEXT: &str = "Synthetic workflow child final answer";

fn managed_adapter(f: &Fixture) -> (ManagedExecutionAdapter, Rc<ManagedTurnObserver>) {
    let chats = f.controller.chats();
    let runtime = &chats.execution.runtime;
    let observer = ManagedTurnObserver::new(
        chats.registry(),
        f.ledger.clone(),
        runtime.coordinator.as_ref(),
    );
    let managed = ManagedExecutionAdapter::new(
        Rc::new(ManagedOperations {
            start: chats.execution.start_commands.clone(),
            fork: chats.fork_handoff.fork.clone(),
            ledger: runtime.command_ledger.clone(),
            execution: runtime.coordinator.clone(),
        }),
        observer.clone(),
        chats.script_activities.clone(),
    );
    (managed, observer)
}

async fn start_managed_child(
    f: &Fixture,
    managed: &ManagedExecutionAdapter,
    key: &ManagedTurnKey,
    label: &str,
) -> Rc<ScriptReplyChain> {
    let chats = f.controller.chats();
    let project_path = chats
        .registry()
        .get_chat(CHAT)
        .unwrap()
        .project_path
        .clone();
    let turn_for_dispatch = managed
        .start(ManagedChatStart {
            turn_id: key.turn_id.clone(),
            input: ChatStartInput {
                origin: ChatStartOrigin::Scheduled,
                title: Some("Synthetic workflow child".to_owned()),
                client_request_id: format!("child-start-{label}"),
                client_message_id: format!("child-message-{label}"),
                chat_id: key.chat_id.clone(),
                parent_chat_id: None,
                agent_id: AGENT.to_owned(),
                project_path: project_path.clone(),
                executor_id: None,
                model: MODEL.to_owned(),
                routing: garcon_contract::chat_command_contracts::CommandRoutingOverrides {
                    api_provider_id: garcon_js::OptionalNullable::from(None),
                    model_endpoint_id: garcon_js::OptionalNullable::from(None),
                    model_protocol: garcon_js::OptionalNullable::from(None),
                },
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                agent_settings: Some(settings()),
                command: "Synthetic workflow child task".to_owned(),
                images: None,
                tags: Vec::new(),
                user_message_presentation: None,
                ordered_preamble_ids: None,
            },
            approved_project_path: project_path,
            script_profile: garcon_contract::script_permissions::ScriptTurnProfile::Interactive,
            script_permissions: None,
            kind: ManagedStartKind::Agent,
            fence: ManagedAttemptFence::default(),
        })
        .await
        .unwrap();
    assert_eq!(&turn_for_dispatch.turn, key);
    let child_id = key.chat_id.to_string();
    let turn_id = key.turn_id.clone();
    wait_until(|| f.ledger.active_run_id(&child_id).as_deref() == Some(turn_id.as_str())).await;
    let producer_origin = chats
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .script_producer_origin(&child_id, &turn_id)
        .expect("managed child script producer bound");
    let chain = Rc::new(ScriptReplyChain::default());
    let seeded = chain.clone();
    producer_origin.reserve_reply_chain(move || Some(seeded));
    for _ in 0..LIMIT {
        assert!(matches!(chain.admit(), ScriptAdmission::Run));
    }
    chain
}

fn child_sink(f: &Fixture, chat_id: &str) -> Rc<garcon_ledger::producer_lease::ProducerLease> {
    f.controller
        .chats()
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(chat_id)
        .expect("child producer lease")
}

fn finish_child_run(f: &Fixture, chat_id: &str, run_id: &str) {
    child_sink(f, chat_id)
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: run_id.to_owned(),
            outcome: AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: CHILD_FINAL_TEXT.to_owned(),
                }),
            },
            working_directory: None,
        })
        .unwrap();
}

fn child_key(chat: &str, run: &str) -> ManagedTurnKey {
    ManagedTurnKey {
        chat_id: ChatId::parse_str(chat).unwrap(),
        turn_id: run.to_owned(),
    }
}

fn assert_normal_child_evidence(evidence: ManagedTurnEvidence) {
    match evidence {
        ManagedTurnEvidence::AgentText { text }
        | ManagedTurnEvidence::AgentSucceeded { text, .. } => assert_eq!(text, CHILD_FINAL_TEXT),
        other => panic!("expected normal workflow child completion without gap, got {other:?}"),
    }
}

#[tokio::test]
async fn limit_drop_before_publish_keeps_workflow_child_watch_successful() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, _held, _run) = open_limit_fixture().await;
            let (managed, observer) = managed_adapter(&f);
            let key = child_key("1796000000999101", "workflow-child-run-before");
            let mut watch = managed
                .watch(key.clone(), ManagedSignalIntake::None)
                .unwrap();
            let chain = start_managed_child(&f, &managed, &key, "before-publish").await;
            let child_chat = key.chat_id.to_string();
            assert_eq!(key.turn_id, "workflow-child-run-before");

            let (holder, release) = hold_chat_mutation_lock(&f, &child_chat).await;
            child_sink(&f, &child_chat)
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: message("assistant-message", AT, &script_request("return 26")),
                        provider_meta: None,
                    }],
                })
                .unwrap();
            wait_until(|| command_limit_notices(&f.rows(&child_chat).unwrap()).len() == 1).await;
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            let request_ordinal =
                script_notices(&f.rows(&child_chat).unwrap(), "script-request")[0].ordinal;
            assert!(
                observer
                    .script(&child_chat, &key.turn_id, request_ordinal)
                    .is_some(),
                "limit answer must be tracked as a managed script in the child watch"
            );
            chain.restart_budget();

            release.send(()).unwrap();
            holder.await.unwrap();
            wait_until(|| {
                observer
                    .script(&child_chat, &key.turn_id, request_ordinal)
                    .is_none()
            })
            .await;
            finish_child_run(&f, &child_chat, &key.turn_id);
            wait_control_drained_and_idle(&f, &child_chat).await;
            f.ledger.drain_commit_notifications().await;
            let evidence = timeout(WAIT, async {
                loop {
                    match watch.next().await {
                        Some(ManagedTurnEvent::Settled { evidence }) => break evidence,
                        Some(_) => continue,
                        None => panic!("workflow child watch closed before settling"),
                    }
                }
            })
            .await
            .unwrap();
            assert_normal_child_evidence(evidence);
            assert!(limit_outcome_rows_for(&f, &child_chat).is_empty());
            assert!(agent_inputs_with(&provider, LIMIT_CODE).is_empty());
            observer.close();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn limit_drop_after_queueing_keeps_workflow_child_watch_successful() {
    for (index, revocation) in [Revocation::BudgetReset, Revocation::Archived]
        .into_iter()
        .enumerate()
    {
        LocalSet::new()
            .run_until(async move {
                let (f, provider, _held, _run) = open_limit_fixture().await;
                let (managed, observer) = managed_adapter(&f);
                let key = child_key(
                    &format!("17960000009992{index:02}"),
                    &format!("workflow-child-run-after-{index}"),
                );
                let mut watch = managed
                    .watch(key.clone(), ManagedSignalIntake::None)
                    .unwrap();
                let chain = start_managed_child(&f, &managed, &key, "after-queue").await;
                let child_chat = key.chat_id.to_string();
                provider.steer_available.set(false);

                child_sink(&f, &child_chat)
                    .sink()
                    .publish(AgentProducerEvent::Rows {
                        rows: vec![AgentProducedRow {
                            message: message("assistant-message", AT, &script_request("return 26")),
                            provider_meta: None,
                        }],
                    })
                    .unwrap();
                wait_until(|| {
                    limit_outcome_rows_for(&f, &child_chat).len() == 1
                        && activity_store(&f).is_empty()
                })
                .await;
                f.ledger.drain_commit_notifications().await;
                let request_ordinal =
                    script_notices(&f.rows(&child_chat).unwrap(), "script-request")[0].ordinal;
                assert!(
                    observer
                        .script(&child_chat, &key.turn_id, request_ordinal)
                        .is_some(),
                    "{revocation:?} precondition: queued limit ManagedScript still tracked"
                );
                assert!(agent_inputs_with(&provider, LIMIT_CODE).is_empty());

                match revocation {
                    Revocation::BudgetReset => chain.restart_budget(),
                    Revocation::Archived => {
                        let settings = f.controller.chats().settings.clone();
                        timeout(WAIT, settings.toggle_archive(&child_chat))
                            .await
                            .unwrap()
                            .unwrap();
                        assert!(settings.is_archived(&child_chat));
                    }
                    _ => unreachable!(),
                }
                finish_child_run(&f, &child_chat, &key.turn_id);
                wait_control_drained_and_idle(&f, &child_chat).await;
                f.ledger.drain_commit_notifications().await;
                let evidence = timeout(WAIT, async {
                    loop {
                        match watch.next().await {
                            Some(ManagedTurnEvent::Settled { evidence }) => break evidence,
                            Some(_) => continue,
                            None => panic!("workflow child watch closed before settling"),
                        }
                    }
                })
                .await
                .unwrap();
                assert_normal_child_evidence(evidence);
                assert_eq!(limit_outcome_rows_for(&f, &child_chat).len(), 1);
                assert!(agent_inputs_with(&provider, LIMIT_CODE).is_empty());
                observer.close();
                f.close().await;
            })
            .await;
    }
}

#[tokio::test]
async fn scripts_off_at_limit_sends_nothing_even_after_the_run_ends() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            enable_workspace_scripts(root.path()).await;
            let provider = steerable_provider();
            let (held_tx, held_rx) = oneshot::channel();
            provider.held_terminal.set(Some(held_tx));
            let f = Fixture::open_in(root, true, provider.clone(), None, None).await;
            disable_local_scripts(&f).await;
            let (status, _, body) = f
                .http(
                    "POST",
                    "run",
                    json!({
                        "chatId": CHAT,
                        "transcriptViewId": f.view.as_str(),
                        "clientRequestId": "off-limit-run",
                        "clientMessageId": "off-limit-prompt",
                        "command": "Synthetic limit prompt",
                    }),
                )
                .await;
            assert_eq!(status, 202, "{body}");
            let held = timeout(WAIT, held_rx).await.unwrap().unwrap();
            held.steerable().unwrap();
            publish_blocks(&f, 1..=(LIMIT + 5)).await;
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(command_limit_notices(&rows).len(), 1);
            assert_eq!(script_notices(&rows, "script-outcome").len(), LIMIT);
            assert!(agent_inputs_with(&provider, "<garcon-script-result>").is_empty());
            held.finish().unwrap();
            f.close().await;
            assert!(agent_inputs_with(&provider, "<garcon-script-result>").is_empty());
            assert!(agent_inputs_with(&provider, "did not run").is_empty());
            assert_eq!(provider.start_count.get(), 0);
        })
        .await;
}
