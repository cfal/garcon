use garcon_base::subscription::Subscription;
use garcon_chats::script_invocations::MAX_COMMANDS_PER_INPUT;
use garcon_contract::script_permissions::DenialCause;
use garcon_ledger::{
    contracts::LedgerNoticeDetail,
    presentation::ledger_row_to_message,
    producer_lease::ProducerLease,
    service::{TranscriptCommitEvent, TranscriptCommitWork},
};

use super::*;

pub(super) async fn enable_workspace_scripts(root: &std::path::Path) {
    tokio::fs::create_dir_all(root.join("workspace"))
        .await
        .unwrap();
    tokio::fs::write(
        root.join("workspace/workspace-version.json"),
        json!({"version": 10}).to_string(),
    )
    .await
    .unwrap();
    tokio::fs::write(
        root.join("workspace/api-provider-assignments.json"),
        json!({"version": 1, "revision": 0, "assignments": {}}).to_string(),
    )
    .await
    .unwrap();
    tokio::fs::write(
        root.join("workspace/project-settings.json"),
        json!({
            "scriptPermissions": garcon_contract::script_permissions::WorkspaceScriptPermissions::default()
        })
        .to_string(),
    )
    .await
    .unwrap();
}

pub(super) async fn disable_local_scripts(f: &Fixture) {
    let path = "/script-permissions/workspace";
    let (status, mut policy) =
        super::http_runs::request_json_at(&f.controller, "GET", path, &Value::Null).await;
    assert_eq!(status, 200, "{policy}");
    policy["localScript"]["limit"] = json!("off");
    let (status, updated) =
        super::http_runs::request_json_at(&f.controller, "PUT", path, &policy).await;
    assert_eq!(status, 200, "{updated}");
}

pub(super) fn script_request(source: &str) -> String {
    format!("<garcon-script>{source}</garcon-script>")
}

fn script_rows(contents: &[String]) -> Vec<AgentProducedRow> {
    contents
        .iter()
        .map(|content| AgentProducedRow {
            message: message("assistant-message", AT, content),
            provider_meta: None,
        })
        .collect()
}

fn active_producer(f: &Fixture) -> Rc<ProducerLease> {
    f.controller
        .chats()
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(CHAT)
        .unwrap()
}

pub(super) fn publish_active_batch(f: &Fixture, contents: &[String]) {
    active_producer(f)
        .sink()
        .publish(AgentProducerEvent::Rows {
            rows: script_rows(contents),
        })
        .unwrap();
}

fn publish_with_lease(producer: &Rc<ProducerLease>, contents: &[String]) {
    producer
        .sink()
        .publish(AgentProducerEvent::Rows {
            rows: script_rows(contents),
        })
        .unwrap();
}

fn is_script_notice(row: &LedgerRow, kind: &str) -> bool {
    matches!(
        &row.data,
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::Other(detail),
            ..
        } if detail.as_value()["type"].as_str() == Some(kind)
    )
}

pub(super) fn script_notices<'a>(rows: &'a [LedgerRow], kind: &str) -> Vec<&'a LedgerRow> {
    rows.iter()
        .filter(|row| is_script_notice(row, kind))
        .collect()
}

const COMMAND_LIMIT_NOTICE: (&str, &str) = (
    "Agent commands",
    "Garcon did not run this agent command. An agent can run 25 commands before the chat receives a new message.",
);
const LIMIT: usize = MAX_COMMANDS_PER_INPUT;

pub(super) fn command_limit_notices(rows: &[LedgerRow]) -> Vec<&LedgerRow> {
    rows.iter()
        .filter(|row| {
            matches!(
                &row.data,
                LedgerRowData::Notice {
                    message,
                    detail: LedgerNoticeDetail::Other(detail),
                } if *message == COMMAND_LIMIT_NOTICE.1
                    && detail.as_value()["title"] == COMMAND_LIMIT_NOTICE.0
            )
        })
        .collect()
}

fn command_counts(f: &Fixture) -> (usize, usize, usize) {
    let rows = f.rows(CHAT).unwrap();
    (
        script_notices(&rows, "script-request").len(),
        script_notices(&rows, "script-outcome").len(),
        command_limit_notices(&rows).len(),
    )
}

async fn publish_requests(f: &Fixture, requests: std::ops::RangeInclusive<usize>) {
    let contents = requests
        .map(|index| script_request(&format!("return {index}")))
        .collect::<Vec<_>>();
    publish_active_batch(f, &contents);
    wait_for_notifications(f).await;
}

fn assert_agent_is_not_told(f: &Fixture) {
    let steers = f.provider.steers.borrow();
    assert!(
        f.provider
            .resumed
            .borrow()
            .iter()
            .chain(steers.iter().map(|steer| &steer.input))
            .all(|input| !input.contains("did not run")
                && !input.contains("COMMAND_LIMIT_REACHED")
                && !input.contains("commands used since the last message")),
        "the agent must not be told about the limit"
    );
}

pub(super) fn steerable_provider() -> Rc<Provider> {
    let provider = Rc::new(Provider::default());
    provider.steering_enabled.set(true);
    provider.steer_available.set(true);
    provider
}

async fn exhausted_run() -> (Fixture, String, oneshot::Sender<()>) {
    let f = Fixture::open_using(true, steerable_provider()).await;
    disable_local_scripts(&f).await;
    let (run, release) = super::http_queue::start_held_run(&f).await;
    publish_requests(&f, 1..=LIMIT + 1).await;
    assert_eq!(command_counts(&f), (LIMIT + 1, LIMIT, 1));
    (f, run, release)
}

async fn enabled_run() -> (Fixture, String, oneshot::Sender<()>) {
    let root = tempfile::tempdir().unwrap();
    enable_workspace_scripts(root.path()).await;
    let f = Fixture::open_in(root, true, Rc::new(Provider::default()), None, None).await;
    let (run, release) = super::http_queue::start_held_run(&f).await;
    (f, run, release)
}

struct OutcomeBatches {
    batches: Rc<RefCell<Vec<Vec<LedgerRow>>>>,
    _subscription: Subscription,
}

fn record_outcome_batches(f: &Fixture) -> OutcomeBatches {
    let batches = Rc::new(RefCell::new(Vec::new()));
    let captured = batches.clone();
    let subscription = f.ledger.subscribe(Rc::new(move |event| {
        if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref() {
            let outcomes = rows
                .iter()
                .filter(|row| is_script_notice(row, "script-outcome"))
                .cloned()
                .collect::<Vec<_>>();
            if !outcomes.is_empty() {
                captured.borrow_mut().push(outcomes);
            }
        }
        TranscriptCommitWork::Complete(Ok(()))
    }));
    OutcomeBatches {
        batches,
        _subscription: subscription,
    }
}

async fn wait_for_notifications(f: &Fixture) {
    f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
}

fn assert_denial_outcome(
    outcome: &LedgerRow,
    request: &LedgerRow,
    view: &TranscriptViewId,
    cause: DenialCause,
) {
    let request_detail = notice_value(request).unwrap();
    let detail = notice_value(outcome).unwrap();
    assert_eq!(detail["type"], "script-outcome");
    assert_eq!(detail["invocationId"], request_detail["invocationId"]);
    assert_eq!(detail["requestViewId"], view.as_str());
    assert_eq!(detail["requestOrdinal"], request.ordinal);
    assert_eq!(detail["status"], "error");
    assert_eq!(detail["code"], "PERMISSION_DENIED");
    assert_eq!(detail["denialCause"], cause.as_str());
    assert_eq!(detail["returnKind"], "silent");
    assert_eq!(detail["effectCount"], 0);
    assert!(detail.get("executorId").is_none());
    assert_eq!(detail["nativeResultInput"], Value::Null);
    let ChatMessage::ToolResult(result) = ledger_row_to_message(CHAT, outcome).unwrap() else {
        panic!("expected a script tool result");
    };
    let content = result.script_result_content().unwrap();
    assert_eq!(content.denial_cause, Some(cause));
    assert_eq!(content.code.as_deref(), Some("PERMISSION_DENIED"));
    assert_eq!(content.effect_count, 0);
}

#[tokio::test]
async fn executor_disabled_batch_commits_one_notification_with_ordered_denials() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            disable_local_scripts(&f).await;
            let (run, release) = super::http_queue::start_held_run(&f).await;
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(run.as_str()));
            let observed = record_outcome_batches(&f);
            let contents = [
                script_request("return 1"),
                script_request("return 2"),
                script_request("return 3"),
            ];
            publish_active_batch(&f, &contents);
            wait_for_notifications(&f).await;
            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            let outcomes = script_notices(&rows, "script-outcome");
            assert_eq!(requests.len(), 3);
            assert_eq!(outcomes.len(), 3);
            for (outcome, request) in outcomes.iter().zip(requests.iter()) {
                assert_denial_outcome(outcome, request, &f.view, DenialCause::Rule);
            }
            {
                let batches = observed.batches.borrow();
                assert_eq!(batches.len(), 1);
                assert_eq!(batches[0].len(), 3);
                assert_eq!(
                    batches[0].iter().map(|row| row.ordinal).collect::<Vec<_>>(),
                    outcomes.iter().map(|row| row.ordinal).collect::<Vec<_>>()
                );
            }
            assert_eq!(f.provider.start_count.get(), 0);
            assert!(
                f.provider
                    .resumed
                    .borrow()
                    .iter()
                    .all(|prompt| !prompt.contains("garcon-script") && !prompt.contains("return"))
            );
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn live_executor_denial_batch_commits_one_notification_with_ordered_denials() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            enable_workspace_scripts(root.path()).await;
            let f = Fixture::open_in(root, true, Rc::new(Provider::default()), None, None).await;
            disable_local_scripts(&f).await;
            let (run, release) = super::http_queue::start_held_run(&f).await;
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(run.as_str()));
            let observed = record_outcome_batches(&f);
            let contents = [
                script_request("return 1"),
                script_request("return 2"),
                script_request("return 3"),
            ];
            publish_active_batch(&f, &contents);
            wait_for_notifications(&f).await;
            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            let outcomes = script_notices(&rows, "script-outcome");
            assert_eq!(requests.len(), 3);
            assert_eq!(outcomes.len(), 3);
            for (outcome, request) in outcomes.iter().zip(requests.iter()) {
                assert_denial_outcome(outcome, request, &f.view, DenialCause::Rule);
            }
            {
                let batches = observed.batches.borrow();
                assert_eq!(batches.len(), 1);
                assert_eq!(batches[0].len(), 3);
                assert_eq!(
                    batches[0].iter().map(|row| row.ordinal).collect::<Vec<_>>(),
                    outcomes.iter().map(|row| row.ordinal).collect::<Vec<_>>()
                );
            }
            assert_eq!(f.provider.start_count.get(), 0);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn disabled_batch_runs_scripts_up_to_the_input_limit_and_notifies_once() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            disable_local_scripts(&f).await;
            let (run, release) = super::http_queue::start_held_run(&f).await;
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(run.as_str()));
            let observed = record_outcome_batches(&f);
            publish_requests(&f, 1..=LIMIT + 1).await;
            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            let outcomes = script_notices(&rows, "script-outcome");
            assert_eq!(requests.len(), LIMIT + 1);
            assert_eq!(outcomes.len(), LIMIT);
            for (outcome, request) in outcomes.iter().zip(requests.iter().take(LIMIT)) {
                assert_denial_outcome(outcome, request, &f.view, DenialCause::Rule);
            }
            let refused_id = notice_value(requests[LIMIT]).unwrap()["invocationId"]
                .as_str()
                .unwrap()
                .to_owned();
            let outcome_ids = outcomes
                .iter()
                .map(|row| {
                    notice_value(row).unwrap()["invocationId"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
                .collect::<Vec<_>>();
            assert!(!outcome_ids.contains(&refused_id));
            {
                let batches = observed.batches.borrow();
                assert_eq!(batches.len(), 1);
                assert_eq!(batches[0].len(), LIMIT);
            }
            let [notice] = command_limit_notices(&rows)[..] else {
                panic!("the first refused command must add exactly one notice");
            };
            let ChatMessage::Notice(shown) = ledger_row_to_message(CHAT, notice).unwrap() else {
                panic!("expected a transcript notice");
            };
            assert_eq!(shown.title.as_deref(), Some(COMMAND_LIMIT_NOTICE.0));
            assert_eq!(shown.content, COMMAND_LIMIT_NOTICE.1);
            assert!(shown.detail.is_none());
            assert_agent_is_not_told(&f);
            publish_requests(&f, LIMIT + 2..=LIMIT + 2).await;
            assert_eq!(
                command_counts(&f),
                (LIMIT + 2, LIMIT, 1),
                "the next refused command must not add a notice"
            );
            assert_eq!(observed.batches.borrow().len(), 1);
            assert_eq!(f.provider.start_count.get(), 0);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn real_input_in_the_same_run_restarts_the_command_limit() {
    LocalSet::new()
        .run_until(async {
            let (f, run, release) = exhausted_run().await;
            let (status, _, reply) = f
                .http(
                    "POST",
                    "steer",
                    json!({
                        "chatId": CHAT, "clientRequestId": "command-limit",
                        "clientMessageId": "command-limit-message",
                        "content": "Synthetic new input", "transcriptViewId": f.view.as_str(),
                    }),
                )
                .await;
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["turnId"], run.as_str());
            publish_requests(&f, LIMIT + 2..=2 * LIMIT + 2).await;
            assert_eq!(
                command_counts(&f),
                (2 * LIMIT + 2, 2 * LIMIT, 2),
                "real input must restart the command limit"
            );
            assert_agent_is_not_told(&f);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn a_fenced_run_stays_silent_at_the_command_limit() {
    LocalSet::new()
        .run_until(async {
            let (f, run, release) = enabled_run().await;
            f.controller
                .chats()
                .execution
                .runtime
                .registry
                .runtime_sessions()
                .fence_script_producer(CHAT, &run);
            for index in 0..=LIMIT {
                publish_requests(&f, index..=index).await;
            }
            assert_eq!(
                command_counts(&f),
                (LIMIT + 1, 0, 0),
                "a fenced run must stay silent"
            );
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn malformed_rejected_frames_commit_no_policy_denial() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            disable_local_scripts(&f).await;
            let (run, release) = super::http_queue::start_held_run(&f).await;
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(run.as_str()));
            let observed = record_outcome_batches(&f);
            let contents = [
                "<garcon-script></garcon-script>".to_owned(),
                script_request("return 2"),
            ];
            publish_active_batch(&f, &contents);
            wait_for_notifications(&f).await;
            let rows = f.rows(CHAT).unwrap();
            let requests = script_notices(&rows, "script-request");
            let outcomes = script_notices(&rows, "script-outcome");
            assert_eq!(requests.len(), 2);
            assert_eq!(outcomes.len(), 1);
            assert_denial_outcome(outcomes[0], requests[1], &f.view, DenialCause::Rule);
            let rejected = notice_value(requests[0]).unwrap();
            assert_eq!(rejected["source"]["unavailable"], "rejected");
            assert_eq!(rejected["source"]["code"], "INVALID_SCRIPT_FRAME");
            {
                let batches = observed.batches.borrow();
                assert_eq!(batches.len(), 1);
                assert_eq!(batches[0].len(), 1);
                assert_eq!(batches[0][0].ordinal, outcomes[0].ordinal);
            }
            assert_eq!(f.provider.start_count.get(), 0);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn script_request_without_an_active_run_commits_no_denial() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            f.publish("<garcon-script>return 1</garcon-script>");
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(script_notices(&rows, "script-request").len(), 1);
            assert_eq!(script_notices(&rows, "script-outcome").len(), 0);
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn script_request_outside_a_bound_producer_run_commits_no_denial() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let producer = f.producer().unwrap();
            f.ledger.begin_run(CHAT, Some("synthetic-run")).unwrap();
            publish_with_lease(&producer, &[script_request("return 1")]);
            producer.close().unwrap();
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(script_notices(&rows, "script-request").len(), 1);
            assert_eq!(script_notices(&rows, "script-outcome").len(), 0);
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn stopped_or_fenced_producer_commits_no_denial() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            disable_local_scripts(&f).await;
            let (run, release) = super::http_queue::start_held_run(&f).await;
            f.controller
                .chats()
                .execution
                .runtime
                .registry
                .runtime_sessions()
                .fence_script_producer(CHAT, &run);
            let observed = record_outcome_batches(&f);
            let contents = [script_request("return 1"), script_request("return 2")];
            publish_active_batch(&f, &contents);
            wait_for_notifications(&f).await;
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(script_notices(&rows, "script-request").len(), 2);
            assert_eq!(script_notices(&rows, "script-outcome").len(), 0);
            assert!(observed.batches.borrow().is_empty());
            assert_eq!(f.provider.start_count.get(), 0);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn enabled_workspace_without_an_active_run_does_not_commit_a_policy_denial() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            enable_workspace_scripts(root.path()).await;
            let f = Fixture::open_in(root, false, Rc::new(Provider::default()), None, None).await;
            f.publish("<garcon-script>return 1</garcon-script>");
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(notice_value(&rows[0]).unwrap()["type"], "script-request");
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}
