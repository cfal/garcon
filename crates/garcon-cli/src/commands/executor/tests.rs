use std::{cell::Cell, collections::VecDeque};

use garcon_contract::{
    cli_runtime_paths::RuntimeSelection,
    executors::{CreateExecutorRequest, UpdateExecutorRequest},
};
use http::Method;
use serde_json::{Value, json};

use crate::{
    args::connection_options::CliConnectionOptions,
    client::fake_runtime::{FakeRuntime, Recorded, Reply, amended, failure},
};

use super::*;

const REMOTE_ID: &str = "22222222-2222-4222-8222-222222222222";
const SPARE_ID: &str = "33333333-3333-4333-8333-333333333333";
const LETTERED_ID: &str = "aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa";
const CONNECTION_URL: &str = "wss://controller.example.test/executor?secret=synthetic";
const UNKNOWN_OUTCOME: &str = "executor configuration outcome is unknown; inspect executors and provider assignments before retrying. No automatic retry was made.";

fn services(available: bool) -> Value {
    json!({
        "files": available,
        "git": available,
        "gh": available,
        "terminals": available,
        "directoryCreation": available,
        "browser": available,
        "scriptEvaluation": available,
    })
}

fn local() -> Value {
    json!({
        "id": "local",
        "label": "Local",
        "kind": "local",
        "enabled": true,
        "direction": null,
        "availability": "ready",
        "bulk": null,
        "instanceId": "worker-1",
        "projectBasePath": "/work",
        "lastError": null,
        "executorServices": services(true),
        "allowControllerCli": true,
        "allowExecutorManagement": true,
    })
}

fn remote(id: &str, label: &str, enabled: bool, availability: &str, last_error: Value) -> Value {
    json!({
        "id": id,
        "label": label,
        "kind": "remote",
        "enabled": enabled,
        "direction": "executor-connects",
        "availability": availability,
        "bulk": { "availability": "connecting", "lastError": null },
        "instanceId": null,
        "projectBasePath": null,
        "lastError": last_error,
        "executorServices": services(false),
        "allowControllerCli": false,
        "allowExecutorManagement": false,
    })
}

fn worker(availability: &str) -> Value {
    remote(REMOTE_ID, "Worker", true, availability, Value::Null)
}

fn listing(executors: &[Value]) -> Reply {
    Reply::ok(json!({ "executors": executors }))
}

fn provider_listing(assigned: &[&str]) -> Value {
    json!({
        "providers": [
            { "id": "profile-1", "label": "Profile One" },
            { "id": "profile-2", "label": "Two" },
        ],
        "assignments": {
            "revision": 3,
            "assignments": { "local": ["profile-2"], REMOTE_ID: assigned },
        },
    })
}

fn providers(assigned: &[&str]) -> Reply {
    Reply::ok(provider_listing(assigned))
}

fn connection() -> Value {
    json!({ "connectionUrl": CONNECTION_URL, "noTls": false, "allowUnverifiedTls": false })
}

struct Run {
    result: Result<(), GarconClientError>,
    stdout: String,
    stderr: String,
    requests: Vec<Recorded>,
    submissions: usize,
}

async fn run_with(
    operation: ExecutorOperation,
    json: bool,
    signal: Option<&CancellationToken>,
    handler: impl FnMut(&Recorded) -> Reply,
) -> Run {
    let command = ExecutorCliCommand {
        connection: CliConnectionOptions {
            config_dir: "/config".into(),
            runtime: RuntimeSelection::Controller,
        },
        operation,
        json,
        reads_connection_from_stdin: false,
    };
    let submissions = Cell::new(0);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut output = CliOutput::new(&mut stdout, &mut stderr, false);
    let (result, requests) = runtime
        .serve_with(
            handler,
            run_executor_command(&command, &client, &mut output, signal, || {
                submissions.set(submissions.get() + 1)
            }),
        )
        .await;
    Run {
        result,
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
        requests,
        submissions: submissions.get(),
    }
}

async fn run(
    operation: ExecutorOperation,
    json: bool,
    replies: impl IntoIterator<Item = Reply>,
) -> Run {
    let mut replies = replies.into_iter().collect::<VecDeque<_>>();
    run_with(operation, json, None, move |request| {
        replies
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected request {} {}", request.method, request.target))
    })
    .await
}

fn words(line: &str) -> Vec<&str> {
    line.split_whitespace().collect()
}

#[tokio::test]
async fn lists_executors_as_a_table_with_their_status_and_grants() {
    let spare = remote(SPARE_ID, "Spare", false, "offline", Value::Null);
    let run = run(
        ExecutorOperation::List,
        false,
        [listing(&[local(), worker("offline"), spare])],
    )
    .await;
    run.result.unwrap();
    assert_eq!(run.requests[0].method, Method::GET);
    assert_eq!(run.requests[0].target, "/api/v1/executors");
    let lines = run.stdout.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 5);
    assert_eq!(
        words(lines[0]),
        ["ID", "LABEL", "STATUS", "BULK", "CLI", "MANAGEMENT"]
    );
    assert_eq!(
        words(lines[2]),
        ["local", "Local", "ready", "-", "true", "true"]
    );
    assert_eq!(
        words(lines[3]),
        [
            REMOTE_ID,
            "Worker",
            "offline",
            "connecting",
            "false",
            "false"
        ]
    );
    assert_eq!(
        words(lines[4]),
        [
            SPARE_ID,
            "Spare",
            "disabled",
            "connecting",
            "false",
            "false"
        ]
    );
}

#[tokio::test]
async fn lists_executors_as_json_exactly_as_received() {
    let executors = [local(), worker("ready")];
    let run = run(ExecutorOperation::List, true, [listing(&executors)]).await;
    run.result.unwrap();
    assert_eq!(
        run.stdout,
        format!("{}\n", json!({ "executors": executors }))
    );
}

#[tokio::test]
async fn shows_one_executor_or_reports_it_missing() {
    let show = || ExecutorOperation::Show {
        id: REMOTE_ID.into(),
    };
    let run_found = run(show(), false, [listing(&[local(), worker("ready")])]).await;
    run_found.result.unwrap();
    assert_eq!(run_found.stdout, format!("{}\n", worker("ready")));

    let missing = run(show(), false, [listing(&[local()])]).await;
    assert_eq!(
        failure(missing.result),
        (
            CliErrorPhase::Executors,
            format!("executor not found: {REMOTE_ID}"),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn lists_provider_assignments_as_text_or_json() {
    let text = run(
        ExecutorOperation::Providers,
        false,
        [providers(&["profile-1"])],
    )
    .await;
    text.result.unwrap();
    assert_eq!(text.requests[0].target, "/api/v1/api-provider-assignments");
    let lines = text.stdout.lines().collect::<Vec<_>>();
    assert_eq!(words(lines[0]), ["ID", "LABEL", "EXECUTORS"]);
    assert!(lines[2].starts_with("profile-1") && lines[2].ends_with(REMOTE_ID));
    assert!(lines[2].contains("Profile One"));
    assert_eq!(words(lines[3]), ["profile-2", "Two", "local"]);

    let json = run(
        ExecutorOperation::Providers,
        true,
        [providers(&["profile-1"])],
    )
    .await;
    json.result.unwrap();
    assert_eq!(
        garcon_js::json::from_str::<Value>(&json.stdout).unwrap(),
        json!({
            "providers": [
                { "id": "profile-1", "label": "Profile One", "executorIds": [REMOTE_ID] },
                { "id": "profile-2", "label": "Two", "executorIds": ["local"] },
            ],
        })
    );
}

fn wait(timeout_ms: u64) -> ExecutorOperation {
    ExecutorOperation::Wait {
        id: REMOTE_ID.into(),
        timeout_ms,
    }
}

#[tokio::test]
async fn waits_until_the_executor_is_ready_across_transient_read_failures() {
    let run = run(
        wait(10_000),
        true,
        [
            listing(&[worker("reconnecting")]),
            Reply::error(503, "SERVICE_BUSY", "Busy"),
            listing(&[worker("ready")]),
        ],
    )
    .await;
    run.result.unwrap();
    assert_eq!(run.requests.len(), 3);
    assert_eq!(run.stdout, format!("{}\n", worker("ready")));
}

#[tokio::test]
async fn stops_waiting_on_a_disabled_executor_or_lost_authority() {
    let disabled = run(
        wait(10_000),
        true,
        [listing(&[remote(
            REMOTE_ID,
            "Worker",
            false,
            "ready",
            Value::Null,
        )])],
    )
    .await;
    assert_eq!(failure(disabled.result).1, "executor is disabled");

    let refused = run(
        wait(10_000),
        true,
        [Reply::error(403, "CLI_FORBIDDEN", "Denied")],
    )
    .await;
    assert_eq!(refused.requests.len(), 1);
    assert_eq!(
        failure(refused.result),
        (
            CliErrorPhase::Authentication,
            "Denied (HTTP 403, CLI_FORBIDDEN)".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn reports_the_last_executor_error_when_the_wait_times_out() {
    let last_error = json!({ "code": "CONNECT_FAILED", "message": "Worker unreachable" });
    let run = run_with(wait(2_000), true, None, |_| {
        listing(&[remote(
            REMOTE_ID,
            "Worker",
            true,
            "offline",
            last_error.clone(),
        )])
    })
    .await;
    assert!(!run.requests.is_empty());
    assert!(run.stdout.is_empty());
    assert_eq!(
        failure(run.result),
        (
            CliErrorPhase::Executors,
            "timed out waiting for executor readiness: Worker unreachable".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn reveals_a_connection_on_stdout_or_into_a_new_private_file() {
    let reveal = |output_path: Option<String>| ExecutorOperation::Connection {
        id: REMOTE_ID.into(),
        output_path,
    };
    let text = run(reveal(None), false, [Reply::ok(connection())]).await;
    text.result.unwrap();
    assert_eq!(
        text.requests[0].target,
        format!("/api/v1/executors/{REMOTE_ID}/connection")
    );
    assert_eq!(text.stdout, format!("{CONNECTION_URL}\n"));

    let json = run(reveal(None), true, [Reply::ok(connection())]).await;
    json.result.unwrap();
    assert_eq!(json.stdout, format!("{}\n", connection()));

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connection.txt");
    let path = path.to_str().unwrap().to_owned();
    let file = run(reveal(Some(path.clone())), true, [Reply::ok(connection())]).await;
    file.result.unwrap();
    assert!(file.stdout.is_empty());
    assert_eq!(
        file.stderr,
        format!("Connection credential written to {path}\n")
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{CONNECTION_URL}\n")
    );

    let existing = run(reveal(Some(path.clone())), false, []).await;
    assert!(existing.requests.is_empty());
    assert_eq!(
        failure(existing.result),
        (
            CliErrorPhase::Arguments,
            format!("output already exists; choose a new output path: {path}"),
            CliExitCode::InvalidArguments
        )
    );
}

fn create_request() -> CreateExecutorRequest {
    serde_json::from_value(json!({ "label": "Build", "direction": "executor-connects" })).unwrap()
}

fn create() -> ExecutorOperation {
    ExecutorOperation::Create {
        request: create_request(),
    }
}

#[tokio::test]
async fn creates_an_executor_once_and_prints_only_its_id() {
    let mut created = connection();
    created["id"] = json!(REMOTE_ID);
    let text = run(create(), false, [Reply::ok(created.clone())]).await;
    text.result.unwrap();
    assert_eq!(text.submissions, 1);
    assert_eq!(text.stdout, format!("{REMOTE_ID}\n"));
    assert_eq!(text.requests[0].method, Method::POST);
    assert_eq!(text.requests[0].target, "/api/v1/executors");
    assert_eq!(
        text.requests[0].body,
        serde_json::to_value(create_request()).unwrap()
    );

    let json = run(create(), true, [Reply::ok(created)]).await;
    json.result.unwrap();
    assert_eq!(json.stdout, format!("{}\n", json!({ "id": REMOTE_ID })));
}

#[tokio::test]
async fn submits_nothing_after_cancellation() {
    let signal = CancellationToken::new();
    signal.cancel();
    let run = run_with(create(), false, Some(&signal), |request| {
        panic!("unexpected request {}", request.target)
    })
    .await;
    assert_eq!(run.submissions, 0);
    assert!(run.requests.is_empty());
    assert_eq!(
        failure(run.result),
        (
            CliErrorPhase::Executors,
            "terminal interrupted".into(),
            CliExitCode::Interrupted
        )
    );
}

#[tokio::test]
async fn keeps_definite_refusals_and_reports_other_failures_as_unknown_outcomes() {
    let refused = run(
        create(),
        false,
        [Reply::error(
            409,
            "EXECUTOR_LABEL_CONFLICT",
            "The label is taken",
        )],
    )
    .await;
    assert_eq!(
        failure(refused.result).1,
        "The label is taken (HTTP 409, EXECUTOR_LABEL_CONFLICT)"
    );

    for reply in [
        Reply::hang_up(),
        Reply::text(409, ""),
        Reply::error(500, "INTERNAL_ERROR", "Failed"),
        Reply::ok(json!({ "id": REMOTE_ID })),
    ] {
        let unknown = run(create(), false, [reply]).await;
        assert_eq!(unknown.requests.len(), 1);
        assert_eq!(
            failure(unknown.result),
            (
                CliErrorPhase::Executors,
                UNKNOWN_OUTCOME.into(),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

fn cause(result: Result<(), GarconClientError>) -> String {
    let error = result.unwrap_err();
    assert_eq!(error.diagnostic().message, UNKNOWN_OUTCOME);
    error.diagnostic().cause.as_ref().unwrap().to_string()
}

#[tokio::test]
async fn deletes_an_executor_only_when_the_listing_confirms_it() {
    let delete = || ExecutorOperation::Delete {
        id: REMOTE_ID.into(),
    };
    let deleted = run(delete(), false, [listing(&[local()])]).await;
    deleted.result.unwrap();
    assert_eq!(deleted.requests[0].method, Method::DELETE);
    assert_eq!(
        deleted.requests[0].target,
        format!("/api/v1/executors/{REMOTE_ID}")
    );
    assert_eq!(
        deleted.stdout,
        format!("{}\n", json!({ "id": REMOTE_ID, "deleted": true }))
    );

    let remaining = run(delete(), false, [listing(&[local(), worker("ready")])]).await;
    assert_eq!(
        cause(remaining.result),
        "executor deletion was not confirmed"
    );
}

#[tokio::test]
async fn changes_provider_assignments_only_when_the_reply_confirms_them() {
    let assign = run(
        ExecutorOperation::AssignProvider {
            id: REMOTE_ID.into(),
            provider_id: "profile-1".into(),
        },
        false,
        [providers(&["profile-1"])],
    )
    .await;
    assign.result.unwrap();
    assert_eq!(assign.requests[0].method, Method::PUT);
    assert_eq!(
        assign.requests[0].target,
        format!("/api/v1/api-provider-assignments?executorId={REMOTE_ID}&apiProviderId=profile-1")
    );
    assert_eq!(
        assign.stdout,
        format!(
            "{}\n",
            json!({ "executorId": REMOTE_ID, "providerId": "profile-1", "assigned": true })
        )
    );

    let unassign = run(
        ExecutorOperation::UnassignProvider {
            id: REMOTE_ID.into(),
            provider_id: "profile-1".into(),
        },
        false,
        [providers(&["profile-1"])],
    )
    .await;
    assert_eq!(unassign.requests[0].method, Method::DELETE);
    assert_eq!(
        cause(unassign.result),
        "provider assignment was not confirmed"
    );
}

#[tokio::test]
async fn enables_disables_and_updates_through_one_patch() {
    for (operation, body) in [
        (
            ExecutorOperation::Enable {
                id: REMOTE_ID.into(),
            },
            json!({ "enabled": true }),
        ),
        (
            ExecutorOperation::Disable {
                id: REMOTE_ID.into(),
            },
            json!({ "enabled": false }),
        ),
        (
            ExecutorOperation::Update {
                id: REMOTE_ID.into(),
                request: serde_json::from_value::<UpdateExecutorRequest>(
                    json!({ "label": "Renamed" }),
                )
                .unwrap(),
            },
            json!({ "label": "Renamed" }),
        ),
    ] {
        let run = run(operation, false, [listing(&[local(), worker("ready")])]).await;
        run.result.unwrap();
        assert_eq!(run.submissions, 1);
        assert_eq!(run.requests[0].method, Method::PATCH);
        assert_eq!(
            run.requests[0].target,
            format!("/api/v1/executors/{REMOTE_ID}")
        );
        assert_eq!(run.requests[0].body, body);
        assert_eq!(run.stdout, format!("{}\n", worker("ready")));
    }
}

const INVALID_REPLY: &str = "server returned an invalid executor management response";

fn assert_invalid_reply(outcome: Run, case: &str) {
    assert!(outcome.stdout.is_empty(), "{case}");
    assert_eq!(
        failure(outcome.result),
        (
            CliErrorPhase::Executors,
            INVALID_REPLY.into(),
            CliExitCode::ConnectionFailure
        ),
        "{case}"
    );
}

#[tokio::test]
async fn refuses_listings_the_snapshot_rules_refuse_and_prints_the_rest_as_received() {
    let ready = worker("ready");
    let bulk = json!({ "availability": "ready", "lastError": null });
    let positional_services = services(true)
        .as_object()
        .unwrap()
        .values()
        .cloned()
        .collect::<Vec<_>>();
    for (case, executors) in [
        ("duplicate", json!([local(), local()])),
        ("keyed", json!({ "local": local() })),
        (
            "unknown member",
            json!([amended(&local(), "/secret", Some(json!("hidden")))]),
        ),
        (
            "positional services",
            json!([amended(
                &ready,
                "/executorServices",
                Some(Value::Array(positional_services))
            )]),
        ),
        (
            "object-form availability",
            json!([amended(
                &ready,
                "/availability",
                Some(json!({ "ready": null }))
            )]),
        ),
        (
            "absent last error",
            json!([amended(&ready, "/lastError", None)]),
        ),
        (
            "local bulk",
            json!([amended(&local(), "/bulk", Some(bulk))]),
        ),
        (
            "remote without bulk",
            json!([amended(&ready, "/bulk", Some(Value::Null))]),
        ),
        (
            "long instance",
            json!([amended(
                &local(),
                "/instanceId",
                Some(json!("x".repeat(129)))
            )]),
        ),
        (
            "blank label",
            json!([amended(&ready, "/label", Some(json!(" ")))]),
        ),
    ] {
        let reply = Reply::ok(json!({ "executors": executors }));
        assert_invalid_reply(run(ExecutorOperation::List, true, [reply]).await, case);
    }
    for (case, body) in [("absent", json!({})), ("bare", json!([local()]))] {
        let reply = Reply::ok(body);
        assert_invalid_reply(run(ExecutorOperation::List, true, [reply]).await, case);
    }
    let extended = json!({ "executors": [local(), ready.clone()], "revision": 7 });
    let read = run(ExecutorOperation::List, true, [Reply::ok(extended)]).await;
    read.result.unwrap();
    assert_eq!(
        read.stdout,
        format!("{}\n", json!({ "executors": [local(), ready] }))
    );
}

#[tokio::test]
async fn refuses_provider_assignments_the_old_reader_refused_and_reads_the_rest_unchanged() {
    let base = provider_listing(&["profile-1"]);
    for (member, replacement) in [
        ("/assignments/revision", Some(json!(-1))),
        ("/assignments/revision", Some(json!(1.5))),
        (
            "/assignments/revision",
            Some(json!(9_007_199_254_740_992_u64)),
        ),
        ("/assignments/revision", Some(json!("3"))),
        ("/assignments/revision", None),
        ("/assignments/assignments", Some(json!([]))),
        (
            "/assignments/assignments/worker",
            Some(json!(["profile-1"])),
        ),
        (
            "/assignments/assignments/local",
            Some(json!(["profile-2", "profile-2"])),
        ),
        ("/assignments/assignments/local", Some(json!(["Profile-2"]))),
        ("/assignments/assignments/local", Some(json!("profile-2"))),
        ("/providers/0/id", Some(json!("Profile-1"))),
        ("/providers/0/label", Some(json!(" "))),
        ("/providers/0/label", None),
        ("/providers/1/id", Some(json!("profile-1"))),
        ("/providers", Some(json!({}))),
        ("/assignments", None),
    ] {
        let reply = Reply::ok(amended(&base, member, replacement));
        assert_invalid_reply(
            run(ExecutorOperation::Providers, true, [reply]).await,
            member,
        );
    }
    let tolerated = amended(
        &amended(
            &amended(&base, "/assignments/revision", Some(json!(3.0))),
            "/providers/0/endpoints",
            Some(json!([])),
        ),
        "/etag",
        Some(json!("synthetic")),
    );
    let read = run(ExecutorOperation::Providers, true, [Reply::ok(tolerated)]).await;
    read.result.unwrap();
    assert_eq!(
        garcon_js::json::from_str::<Value>(&read.stdout).unwrap(),
        json!({
            "providers": [
                { "id": "profile-1", "label": "Profile One", "executorIds": [REMOTE_ID] },
                { "id": "profile-2", "label": "Two", "executorIds": ["local"] },
            ],
        })
    );
}

#[tokio::test]
async fn refuses_connection_replies_the_old_reader_refused_and_prints_the_rest_unchanged() {
    let reveal = || ExecutorOperation::Connection {
        id: REMOTE_ID.into(),
        output_path: None,
    };
    for (member, replacement) in [
        ("/connectionUrl", Some(json!(""))),
        ("/connectionUrl", Some(json!("u".repeat(4097)))),
        ("/connectionUrl", Some(Value::Null)),
        ("/connectionUrl", None),
        ("/noTls", Some(json!("false"))),
        ("/allowUnverifiedTls", None),
    ] {
        let reply = Reply::ok(amended(&connection(), member, replacement));
        assert_invalid_reply(run(reveal(), true, [reply]).await, member);
    }
    let positional = Reply::ok(json!([CONNECTION_URL, false, false]));
    assert_invalid_reply(run(reveal(), true, [positional]).await, "positional");
    let extended = Reply::ok(amended(&connection(), "/id", Some(json!(REMOTE_ID))));
    let read = run(reveal(), true, [extended]).await;
    read.result.unwrap();
    assert_eq!(read.stdout, format!("{}\n", connection()));
}

#[tokio::test]
async fn reports_an_unreadable_creation_reply_as_an_unknown_outcome() {
    let created = amended(&connection(), "/id", Some(json!(REMOTE_ID)));
    for (member, replacement) in [
        ("/id", Some(json!("local"))),
        ("/id", Some(json!(LETTERED_ID.to_uppercase()))),
        ("/id", None),
        ("/connectionUrl", Some(json!(""))),
        ("/allowUnverifiedTls", None),
    ] {
        let reply = Reply::ok(amended(&created, member, replacement));
        let unknown = run(create(), false, [reply]).await;
        assert_eq!(unknown.submissions, 1, "{member}");
        assert_eq!(cause(unknown.result), INVALID_REPLY, "{member}");
    }
    let extended = Reply::ok(amended(&created, "/label", Some(json!("Build"))));
    let read = run(create(), false, [extended]).await;
    read.result.unwrap();
    assert_eq!(read.stdout, format!("{REMOTE_ID}\n"));
    let lettered = Reply::ok(amended(&created, "/id", Some(json!(LETTERED_ID))));
    let read = run(create(), false, [lettered]).await;
    read.result.unwrap();
    assert_eq!(read.stdout, format!("{LETTERED_ID}\n"));
}
