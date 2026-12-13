use std::cell::{Cell, RefCell};

use garcon_cli::{
    args::{
        browser::{BrowserCliCommand, BrowserOperation, apply_browser_stdin, read_browser_stdin},
        connection_options::CliConnectionOptions,
    },
    client::{GarconClientError, GarconHttpError, GarconTransportError},
    commands::browser::{BrowserCommandClient, run_browser_command},
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::CliOutput,
};
use garcon_contract::{
    browser::{
        BrowserAgentAutomationResponse, BrowserAgentList, BrowserAgentTabResponse,
        BrowserAutomateHttpRequest, BrowserAutomationAction, BrowserCloseHttpRequest,
        BrowserCloseResponse, BrowserControlHttpRequest, BrowserDialogHttpRequest,
        BrowserMouseButton, BrowserNavigateHttpRequest, BrowserOpenHttpRequest,
    },
    cli_runtime_paths::RuntimeSelection,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const ORIGIN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

enum Reply {
    Ok(Value),
    Transport,
    Rejected(u16, &'static str),
}

struct FakeBrowser {
    reply: RefCell<Option<Reply>>,
    requests: RefCell<Vec<(&'static str, Value)>>,
}

impl FakeBrowser {
    fn replying(reply: Reply) -> Self {
        Self {
            reply: RefCell::new(Some(reply)),
            requests: RefCell::default(),
        }
    }

    fn answer<T: serde::de::DeserializeOwned>(
        &self,
        operation: &'static str,
        request: Value,
    ) -> Result<T, GarconClientError> {
        self.requests.borrow_mut().push((operation, request));
        let failure = |message: &str| {
            CliError::new(
                CliErrorPhase::Browser,
                message,
                CliExitCode::ConnectionFailure,
            )
        };
        match self
            .reply
            .borrow_mut()
            .take()
            .expect("one request per command")
        {
            Reply::Ok(value) => Ok(serde_json::from_value(value).unwrap()),
            Reply::Transport => Err(GarconTransportError(failure(
                "no confirmed response from the Garcon server",
            ))
            .into()),
            Reply::Rejected(status, code) => Err(Box::new(GarconHttpError {
                diagnostic: failure(&format!("Synthetic rejection (HTTP {status}, {code})")),
                status,
                error_code: Some(code.into()),
                retryable: false,
                retry_after_ms: None,
                response_error: Some("Synthetic rejection".into()),
            })
            .into()),
        }
    }
}

#[async_trait::async_trait(?Send)]
impl BrowserCommandClient for FakeBrowser {
    fn default_executor_id(&self) -> &str {
        ORIGIN
    }
    async fn list_browser_tabs(
        &self,
        executor_id: &str,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserAgentList, GarconClientError> {
        self.answer("list", json!({ "executorId": executor_id }))
    }
    async fn open_browser_tab(
        &self,
        request: &BrowserOpenHttpRequest,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.answer("open", json!(request))
    }
    async fn close_browser_tab(
        &self,
        request: &BrowserCloseHttpRequest,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserCloseResponse, GarconClientError> {
        self.answer("close", json!(request))
    }
    async fn navigate_browser_tab(
        &self,
        request: &BrowserNavigateHttpRequest,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.answer("navigate", json!(request))
    }
    async fn control_browser_tab(
        &self,
        request: &BrowserControlHttpRequest,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.answer("control", json!(request))
    }
    async fn answer_browser_dialog(
        &self,
        request: &BrowserDialogHttpRequest,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserAgentTabResponse, GarconClientError> {
        self.answer("dialog", json!(request))
    }
    async fn automate_browser_tab(
        &self,
        request: &BrowserAutomateHttpRequest,
        _: Option<&CancellationToken>,
    ) -> Result<BrowserAgentAutomationResponse, GarconClientError> {
        self.answer("automate", json!(request))
    }
}

fn tab() -> Value {
    json!({"tabId": "t1", "holder": "agent", "dialogId": null})
}

fn automation(result: Value) -> Reply {
    Reply::Ok(json!({"runtimeId": "runtime", "tab": tab(), "result": result}))
}

fn command(executor_id: Option<&str>, operation: BrowserOperation) -> BrowserCliCommand {
    BrowserCliCommand {
        connection: CliConnectionOptions {
            config_dir: "/synthetic".into(),
            runtime: RuntimeSelection::Executor,
        },
        executor_id: executor_id.map(str::to_owned),
        operation,
        json: false,
        reads_stdin: false,
    }
}

struct Run {
    result: Result<(), GarconClientError>,
    stdout: String,
    stderr: String,
    submitted: bool,
}

async fn run(command: &BrowserCliCommand, client: &FakeBrowser, cwd: &str) -> Run {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let submitted = Cell::new(false);
    let result = run_browser_command(
        command,
        client,
        &mut CliOutput::new(&mut stdout, &mut stderr, false),
        cwd,
        None,
        || submitted.set(true),
    )
    .await;
    Run {
        result,
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
        submitted: submitted.get(),
    }
}

fn upload(paths: &[&str]) -> BrowserOperation {
    BrowserOperation::Automate {
        tab_id: "t1".into(),
        action: BrowserAutomationAction::Upload {
            reference: "e1".into(),
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        },
    }
}

#[tokio::test]
async fn an_omitted_executor_targets_the_cli_origin_and_an_explicit_one_is_kept() {
    for (explicit, expected) in [
        (None, ORIGIN),
        (Some(OTHER), OTHER),
        (Some("local"), "local"),
    ] {
        let client = FakeBrowser::replying(Reply::Ok(json!({
            "runtimeId": "runtime", "available": true, "unavailableReason": null,
            "maxTabs": 8, "tabs": [tab()],
        })));
        let outcome = run(&command(explicit, BrowserOperation::Tabs), &client, "/work").await;
        outcome.result.unwrap();
        assert_eq!(
            client.requests.take(),
            [("list", json!({"executorId": expected}))]
        );
        assert!(
            outcome.stdout.contains("t1   agent   -"),
            "{}",
            outcome.stdout
        );
        assert!(!outcome.submitted);
    }
}

#[tokio::test]
#[cfg_attr(windows, ignore = "The fixture uses POSIX paths")]
async fn uploads_resolve_relative_paths_only_on_the_cli_executor() {
    let client = FakeBrowser::replying(automation(json!({"kind": "done"})));
    let outcome = run(
        &command(None, upload(&["report.pdf", "/srv/data.csv"])),
        &client,
        "/work/project",
    )
    .await;
    outcome.result.unwrap();
    assert_eq!(
        client.requests.take()[0].1["paths"],
        json!(["/work/project/report.pdf", "/srv/data.csv"])
    );

    let client = FakeBrowser::replying(automation(json!({"kind": "done"})));
    let outcome = run(
        &command(Some(OTHER), upload(&["/srv/a.txt"])),
        &client,
        "/work",
    )
    .await;
    outcome.result.unwrap();
    assert_eq!(client.requests.take()[0].1["paths"], json!(["/srv/a.txt"]));

    let client = FakeBrowser::replying(automation(json!({"kind": "done"})));
    let outcome = run(&command(Some(OTHER), upload(&["a.txt"])), &client, "/work").await;
    let error = outcome.result.unwrap_err();
    assert_eq!(error.diagnostic().exit_code, CliExitCode::InvalidArguments);
    assert!(client.requests.take().is_empty());
    assert!(!outcome.submitted);
}

#[tokio::test]
async fn actions_print_the_tab_state_and_are_submitted_once() {
    let client = FakeBrowser::replying(automation(json!({"kind": "done"})));
    let click = BrowserOperation::Automate {
        tab_id: "t1".into(),
        action: BrowserAutomationAction::Click {
            reference: "e2".into(),
            button: BrowserMouseButton::Left,
            click_count: 1,
        },
    };
    let outcome = run(&command(None, click), &client, "/work").await;
    outcome.result.unwrap();
    assert!(outcome.submitted);
    assert_eq!(outcome.stdout, "tab: t1\nholder: agent\n");
    assert_eq!(
        client.requests.take(),
        [(
            "automate",
            json!({"executorId": ORIGIN, "runtimeId": null, "tabId": "t1",
                "action": "click", "ref": "e2", "button": "left", "clickCount": 1})
        )]
    );
}

#[tokio::test]
async fn dialog_forwards_the_exact_id_and_displays_the_next_one() {
    let client = FakeBrowser::replying(Reply::Ok(
        json!({"runtimeId":"runtime","tab":{"tabId":"t1","holder":"agent","dialogId":"next"}}),
    ));
    let operation = BrowserOperation::Dialog {
        tab_id: "t1".into(),
        dialog_id: "Exact-ID".into(),
        accept: true,
        prompt_text: Some("answer".into()),
    };
    let outcome = run(&command(None, operation), &client, "/work").await;
    outcome.result.unwrap();
    assert!(outcome.stdout.contains("dialogId: next"));
    assert_eq!(
        client.requests.take(),
        [(
            "dialog",
            json!({"executorId":ORIGIN,"runtimeId":null,"tabId":"t1","dialogId":"Exact-ID","accept":true,"promptText":"answer"})
        )]
    );
}

#[tokio::test]
async fn rejected_selection_is_definitive_and_never_replayed() {
    let client = FakeBrowser::replying(Reply::Rejected(422, "BROWSER_ACTION_FAILED"));
    let operation = BrowserOperation::Automate {
        tab_id: "t1".into(),
        action: BrowserAutomationAction::Select {
            reference: "e1".into(),
            values: vec!["missing".into()],
        },
    };
    let error = run(&command(None, operation), &client, "/work")
        .await
        .result
        .unwrap_err();
    assert!(!error.diagnostic().message.contains("Inspect the tab"));
    assert!(
        matches!(error,GarconClientError::Http(http) if http.error_code.as_deref()==Some("BROWSER_ACTION_FAILED"))
    );
    assert_eq!(client.requests.take().len(), 1);
}

#[tokio::test]
async fn partial_actions_warn_before_retrying_but_preflight_refusals_do_not() {
    for (status, code) in [
        (422, "BROWSER_ACTION_PARTIAL"),
        (422, "BROWSER_ACTION_FAILED"),
        (403, "BROWSER_SITE_DENIED"),
        (501, "BROWSER_UNSUPPORTED"),
    ] {
        let client = FakeBrowser::replying(Reply::Rejected(status, code));
        let operation = BrowserOperation::Automate {
            tab_id: "t1".into(),
            action: BrowserAutomationAction::Type {
                reference: "e1".into(),
                text: "value".into(),
                submit: true,
            },
        };
        let error = run(&command(None, operation), &client, "/work")
            .await
            .result
            .unwrap_err();
        assert_eq!(client.requests.take().len(), 1);
        if code == "BROWSER_ACTION_PARTIAL" {
            let diagnostic = error.diagnostic();
            assert!(diagnostic.message.contains("Inspect the tab"));
            assert!(diagnostic.message.contains("before retrying"));
        } else {
            assert!(
                matches!(error, GarconClientError::Http(http) if http.error_code.as_deref() == Some(code))
            );
        }
    }
}

#[tokio::test]
async fn uncertain_mutations_report_an_unknown_outcome_but_confirmed_rejections_do_not() {
    let release = || BrowserOperation::Release {
        tab_id: "t1".into(),
    };
    let client = FakeBrowser::replying(Reply::Transport);
    let outcome = run(&command(None, release()), &client, "/work").await;
    let error = outcome.result.unwrap_err();
    assert!(outcome.submitted);
    assert_eq!(error.diagnostic().exit_code, CliExitCode::ConnectionFailure);
    assert!(
        error
            .diagnostic()
            .message
            .contains("the browser action may have run")
            && error
                .diagnostic()
                .message
                .contains("No automatic retry was made"),
        "{}",
        error.diagnostic().message
    );
    assert_eq!(client.requests.take().len(), 1);

    let client = FakeBrowser::replying(Reply::Rejected(409, "BROWSER_USER_IN_CONTROL"));
    let error = run(&command(None, release()), &client, "/work")
        .await
        .result
        .unwrap_err();
    assert!(matches!(&error, GarconClientError::Http(error)
        if error.error_code.as_deref() == Some("BROWSER_USER_IN_CONTROL")));
}

#[tokio::test]
async fn snapshots_submit_and_print_the_tree_with_truncation_on_stderr() {
    let client = FakeBrowser::replying(automation(json!({
        "kind": "snapshot", "text": "- button \"Sign in\" [ref=e1]", "truncated": true, "refCount": 1,
    })));
    let snapshot = BrowserOperation::Automate {
        tab_id: "t1".into(),
        action: BrowserAutomationAction::Snapshot,
    };
    let outcome = run(&command(None, snapshot), &client, "/work").await;
    outcome.result.unwrap();
    assert!(outcome.submitted);
    assert!(
        outcome
            .stdout
            .ends_with("holder: agent\n\n- button \"Sign in\" [ref=e1]\n"),
        "{}",
        outcome.stdout
    );
    assert!(outcome.stderr.contains("truncated"));
    assert!(!outcome.stderr.contains("scroll"));
}

#[tokio::test]
async fn lost_direct_and_forwarded_automation_replies_warn_without_retrying() {
    let dir = tempfile::tempdir().unwrap();
    for operation in [
        BrowserOperation::Automate {
            tab_id: "t1".into(),
            action: BrowserAutomationAction::Snapshot,
        },
        BrowserOperation::Automate {
            tab_id: "t1".into(),
            action: BrowserAutomationAction::Wait {
                text: Some("ready".into()),
                url_includes: None,
                timeout_ms: 1000,
            },
        },
        BrowserOperation::Screenshot {
            tab_id: "t1".into(),
            output_path: dir.path().join("lost.png").display().to_string(),
            force: false,
        },
    ] {
        for reply in [
            Reply::Transport,
            Reply::Rejected(503, "CLI_OUTCOME_UNKNOWN"),
        ] {
            let client = FakeBrowser::replying(reply);
            let outcome = run(&command(None, operation.clone()), &client, "/work").await;
            assert!(outcome.submitted && operation.mutates());
            assert!(
                outcome
                    .result
                    .unwrap_err()
                    .diagnostic()
                    .message
                    .contains("may have run")
            );
            assert_eq!(client.requests.take().len(), 1);
        }
    }
}

#[tokio::test]
async fn screenshots_are_written_atomically_and_never_overwrite_without_force() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.png");
    let screenshot = |force| BrowserOperation::Screenshot {
        tab_id: "t1".into(),
        output_path: path.to_str().unwrap().to_owned(),
        force,
    };
    let reply = || {
        automation(json!({"kind": "screenshot", "pngBase64": PNG_BASE64, "width": 1, "height": 1}))
    };
    let client = FakeBrowser::replying(reply());
    let outcome = run(&command(None, screenshot(false)), &client, "/work").await;
    outcome.result.unwrap();
    let png = std::fs::read(&path).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(
        outcome.stdout.starts_with("screenshot: "),
        "{}",
        outcome.stdout
    );

    let client = FakeBrowser::replying(reply());
    let outcome = run(&command(None, screenshot(false)), &client, "/work").await;
    assert!(!outcome.submitted);
    let error = outcome.result.unwrap_err();
    assert_eq!(error.diagnostic().exit_code, CliExitCode::InvalidArguments);
    assert!(client.requests.take().is_empty());

    let client = FakeBrowser::replying(reply());
    let mut overwrite = command(None, screenshot(true));
    overwrite.json = true;
    let outcome = run(&overwrite, &client, "/work").await;
    outcome.result.unwrap();
    let output: Value = garcon_js::json::from_str(&outcome.stdout).unwrap();
    assert_eq!(output["tab"], tab());
    assert!(output.get("result").is_none());
    assert_eq!(std::fs::read(&path).unwrap(), png);

    let client = FakeBrowser::replying(automation(
        json!({"kind": "screenshot", "pngBase64": "bm90IGEgcG5n", "width": 1, "height": 1}),
    ));
    let other = dir.path().join("other.png");
    let mut invalid = command(None, screenshot(false));
    invalid.operation = BrowserOperation::Screenshot {
        tab_id: "t1".into(),
        output_path: other.to_str().unwrap().to_owned(),
        force: false,
    };
    assert!(run(&invalid, &client, "/work").await.result.is_err());
    assert!(!other.exists());
}

#[tokio::test]
async fn screenshots_refuse_a_directory_and_report_why_a_write_failed() {
    let dir = tempfile::tempdir().unwrap();
    let reply = || {
        automation(json!({"kind": "screenshot", "pngBase64": PNG_BASE64, "width": 1, "height": 1}))
    };
    let screenshot = |output_path: String, force| BrowserOperation::Screenshot {
        tab_id: "t1".into(),
        output_path,
        force,
    };
    let directory = format!("{}/", dir.path().to_str().unwrap());
    for force in [false, true] {
        let client = FakeBrowser::replying(reply());
        let error = run(
            &command(None, screenshot(directory.clone(), force)),
            &client,
            "/work",
        )
        .await
        .result
        .unwrap_err();
        let diagnostic = error.diagnostic();
        assert_eq!(diagnostic.exit_code, CliExitCode::InvalidArguments);
        assert_eq!(
            diagnostic.message,
            format!("output is a directory; give a file path for the screenshot: {directory}")
        );
        assert!(client.requests.take().is_empty());
    }

    let missing = dir.path().join("missing").join("page.png");
    let parent_file = dir.path().join("file");
    std::fs::write(&parent_file, []).unwrap();
    for path in [&missing, &parent_file.join("page.png")] {
        for force in [false, true] {
            let client = FakeBrowser::replying(reply());
            let operation = screenshot(path.to_str().unwrap().to_owned(), force);
            assert!(
                run(&command(None, operation), &client, "/work")
                    .await
                    .result
                    .is_err()
            );
            assert!(client.requests.take().is_empty());
        }
    }
    let client = FakeBrowser::replying(reply());
    let error = run(
        &command(
            None,
            screenshot(missing.to_str().unwrap().to_owned(), false),
        ),
        &client,
        "/work",
    )
    .await
    .result
    .unwrap_err();
    let diagnostic = error.diagnostic();
    assert!(
        diagnostic.message.starts_with(&format!(
            "failed to write screenshot: {}: No such file or directory",
            missing.display()
        )),
        "{}",
        diagnostic.message
    );
}

#[tokio::test]
async fn evaluate_prints_undefined_apart_from_a_string() {
    for (value_json, printed) in [
        (Value::Null, "undefined"),
        (json!("\"undefined\""), "\"undefined\""),
    ] {
        let client = FakeBrowser::replying(automation(
            json!({"kind": "evaluated", "valueJson": value_json, "truncated": false}),
        ));
        let evaluate = BrowserOperation::Automate {
            tab_id: "t1".into(),
            action: BrowserAutomationAction::Evaluate {
                expression: "value".into(),
            },
        };
        let outcome = run(&command(None, evaluate), &client, "/work").await;
        outcome.result.unwrap();
        assert!(
            outcome.stdout.ends_with(&format!("\nvalue: {printed}\n")),
            "{}",
            outcome.stdout
        );
    }
}

#[tokio::test]
async fn empty_stdin_is_reported_as_empty_and_long_stdin_as_long() {
    let automate = |action| {
        let mut command = command(
            None,
            BrowserOperation::Automate {
                tab_id: "t1".into(),
                action,
            },
        );
        command.reads_stdin = true;
        command
    };
    let evaluate = || {
        automate(BrowserAutomationAction::Evaluate {
            expression: String::new(),
        })
    };
    let typing = || {
        automate(BrowserAutomationAction::Type {
            reference: "e1".into(),
            text: String::new(),
            submit: false,
        })
    };
    for input in ["", " \n"] {
        let error = apply_browser_stdin(&mut evaluate(), input).unwrap_err();
        assert_eq!(error.exit_code, CliExitCode::InvalidArguments);
        assert_eq!(
            error.message,
            "Evaluate needs an expression; the given one is empty."
        );
    }
    apply_browser_stdin(&mut typing(), "").unwrap();
    let error = read_browser_stdin(&[b'x'; 64 * 1024 + 3][..], None)
        .await
        .unwrap_err();
    assert_eq!(
        error.message,
        "browser stdin must be valid UTF-8 of at most 64 KiB"
    );
    let long = "x".repeat(64 * 1024 + 1);
    assert_eq!(
        apply_browser_stdin(&mut evaluate(), &long)
            .unwrap_err()
            .message,
        "The expression is longer than 64 KiB."
    );
    assert_eq!(
        apply_browser_stdin(&mut typing(), &long)
            .unwrap_err()
            .message,
        "Type text is longer than 64 KiB."
    );
}
