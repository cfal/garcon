use std::collections::BTreeSet;

use garcon_chats::script_invocations::MAX_COMMANDS_PER_INPUT;
use garcon_contract::{chat_types::ChatMessage, script_result::ScriptResultStatus};
use garcon_ledger::presentation::ledger_row_to_message;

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
const LIMIT_MESSAGE: &str = "Not run: 25 commands used since the last message. Sum up what is done, name open helper chats, and wait for a new message. Further blocks get no answer. Watch notices and workflow reports still arrive.";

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

fn outcome_rows(f: &Fixture) -> Vec<LedgerRow> {
    let rows = f.rows(CHAT).unwrap();
    script_notices(&rows, "script-outcome")
        .into_iter()
        .cloned()
        .collect()
}

fn limit_outcome_rows(f: &Fixture) -> Vec<LedgerRow> {
    outcome_rows(f)
        .into_iter()
        .filter(|row| notice_value(row).unwrap()["code"] == json!(LIMIT_CODE))
        .collect()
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

fn parse_limit_agent_input(input: &str) -> Value {
    let json = input
        .split("<garcon-script-result>\n")
        .nth(1)
        .and_then(|rest| rest.split("\n</garcon-script-result>").next())
        .expect("script result frame");
    garcon_js::json::from_str(json).unwrap()
}

fn assert_limit_agent_input(input: &str) -> u64 {
    assert!(input.contains(LIMIT_MESSAGE), "{input}");
    let value = parse_limit_agent_input(input);
    assert_eq!(value["status"], json!("error"));
    assert_eq!(value["persistStatus"], json!("unchanged"));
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
) -> (tokio::task::JoinHandle<()>, oneshot::Sender<()>) {
    let lock = chat_mutation_lock(f);
    let (locked_tx, locked_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let task = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &format!("chat:{CHAT}"),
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
async fn limit_answer_survives_a_full_waiting_queue() {
    LocalSet::new()
        .run_until(async {
            let (f, provider, _held, _run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=LIMIT - 8).await;
            assert_eq!(activity_store(&f).len(), 0);

            let (holder, release) = hold_chat_mutation_lock(&f).await;
            let waiting: Vec<String> = ((LIMIT - 7)..=LIMIT)
                .map(|index| script_request(&format!("return {index}")))
                .collect();
            assert_eq!(waiting.len(), 8);
            publish_active_batch(&f, &waiting);
            wait_until(|| activity_store(&f).len() == 8).await;

            publish_active_batch(&f, &[script_request(&format!("return {}", LIMIT + 1))]);
            wait_until(|| command_limit_notices(&f.rows(CHAT).unwrap()).len() == 1).await;
            assert_eq!(
                activity_store(&f).len(),
                8,
                "the limit answer must bypass the full eight-block queue"
            );

            release_lock(&f, holder, release).await;
            wait_until(|| {
                limit_outcome_rows(&f).len() == 1
                    && agent_inputs_with(&provider, LIMIT_CODE).len() == 1
            })
            .await;
            settle(&f).await;

            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            assert_eq!(requests.len(), LIMIT + 1);
            let limits = limit_outcome_rows(&f);
            assert_limit_outcome(&limits[0], requests[LIMIT]);
            let inputs = agent_inputs_with(&provider, LIMIT_CODE);
            assert_eq!(
                assert_limit_agent_input(&inputs[0]),
                requests[LIMIT].ordinal
            );
            assert_eq!(command_limit_notices(&rows).len(), 1);
            wait_until(|| activity_store(&f).is_empty()).await;
            f.close().await;
        })
        .await;
}

enum Revocation {
    ScriptsOff,
    Fenced,
}

async fn assert_suppressed_limit_after_revocation(revocation: Revocation) {
    LocalSet::new()
        .run_until(async move {
            let (f, provider, _held, run) = open_limit_fixture().await;
            publish_blocks(&f, 1..=LIMIT).await;
            let (holder, release) = hold_chat_mutation_lock(&f).await;
            publish_active_batch(&f, &[script_request(&format!("return {}", LIMIT + 1))]);
            wait_until(|| command_limit_notices(&f.rows(CHAT).unwrap()).len() == 1).await;
            match revocation {
                Revocation::ScriptsOff => disable_local_scripts(&f).await,
                Revocation::Fenced => f
                    .controller
                    .chats()
                    .execution
                    .runtime
                    .registry
                    .runtime_sessions()
                    .fence_script_producer(CHAT, &run),
            }
            release_lock(&f, holder, release).await;
            assert!(limit_outcome_rows(&f).is_empty());
            assert!(agent_inputs_with(&provider, LIMIT_CODE).is_empty());
            assert_eq!(provider.start_count.get(), 0);
            f.close().await;
            assert!(agent_inputs_with(&provider, LIMIT_CODE).is_empty());
            assert_eq!(provider.start_count.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn limit_answer_is_not_sent_when_scripts_turn_off_before_delivery() {
    assert_suppressed_limit_after_revocation(Revocation::ScriptsOff).await;
}

#[tokio::test]
async fn limit_answer_is_not_sent_when_producer_rights_are_fenced_before_delivery() {
    assert_suppressed_limit_after_revocation(Revocation::Fenced).await;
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
            publish_blocks(&f, 1..=LIMIT + 5).await;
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
