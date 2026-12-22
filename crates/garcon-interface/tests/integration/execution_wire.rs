use std::sync::OnceLock;

use garcon_contract::{
    agent_auth::{AgentAuthLoginCompleteResult, AgentAuthLoginLaunchResult, AgentAuthLoginStatus},
    agent_execution::{AgentAuthStatus, AgentEndpointSelection},
    slash_commands::SlashCommand,
};
use garcon_interface::{
    execution::*,
    services::*,
    transcript::{AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use garcon_js::json::from_str;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio_util::sync::CancellationToken;

fn fixtures() -> &'static [String] {
    static FIXTURES: OnceLock<Vec<String>> = OnceLock::new();
    FIXTURES.get_or_init(|| {
        let fixtures = include_str!("../fixtures/execution-wire.jsonl");
        let lines: Vec<_> = fixtures.lines().map(str::to_owned).collect();
        assert_eq!(lines.len(), 32);
        lines
    })
}

fn round_trip<T: DeserializeOwned + Serialize>(wire: &str) {
    let decoded = from_str::<T>(wire).unwrap();
    assert_eq!(serde_json::to_string(&decoded).unwrap(), wire);
}

#[derive(Serialize, Deserialize)]
struct ConfigureSession {
    args: (
        String,
        AgentSessionConfigurationUpdate,
        AgentSessionConfiguration,
    ),
}

#[test]
fn execution_dtos_round_trip_bun_json() {
    let lines = fixtures();
    round_trip::<AgentExecutionStartRequest>(&lines[0]);
    round_trip::<AgentExecutionResumeRequest>(&lines[1]);
    round_trip::<AgentExecutionHandle>(&lines[2]);
    round_trip::<Vec<AgentRunningSession>>(&lines[3]);
}

#[test]
fn configuration_dtos_round_trip_bun_json() {
    let lines = fixtures();
    round_trip::<AgentSessionConfiguration>(&lines[4]);
    for session in ["null", r#""existing-session""#] {
        let request = format!(
            r#"{{"configuration":{},"agentSessionId":{session}}}"#,
            lines[4]
        );
        round_trip::<AgentConfigurationValidationRequest>(&request);
    }
    round_trip::<ConfigureSession>(&lines[5]);
    round_trip::<AgentPrepareProjectPathUpdateRequest>(&lines[6]);
    for reply in &lines[7..11] {
        round_trip::<Option<AgentPreparedProjectPathUpdate>>(reply);
    }
}

#[test]
fn transcript_dtos_round_trip_bun_json() {
    let lines = fixtures();
    let raw = r#"{"ownerId":"codex","schemaVersion":1,"value":{"10":10,"2":2,"n":1.0,"big":9007199254740993,"exp21":1e21,"zero":-0}}"#;
    let native_session = from_str::<AgentNativeSessionRef>(raw).unwrap();
    assert_eq!(serde_json::to_string(&native_session).unwrap(), lines[31]);
    round_trip::<AgentTranscriptSourceLocation>(&lines[11]);
}

#[test]
fn service_dtos_round_trip_bun_json() {
    let lines = fixtures();
    round_trip::<AgentLiteralExecution>(&lines[12]);
    let literal = from_str::<AgentLiteralExecution>(&lines[12]).unwrap();
    assert!(literal.runs_commands("fixture-model"));
    assert!(!literal.runs_commands("fixture-notes"));
    assert!(
        from_str::<AgentLiteralExecution>(
            r#"{"selectionLabel":"Fixture format","inputFormatByModel":{}}"#
        )
        .is_err()
    );
    round_trip::<AgentAttachments>(&lines[13]);
    round_trip::<AgentReadinessStatus>(&lines[14]);
    let mut catalog: AgentCatalogRequest = from_str(&lines[15]).unwrap();
    catalog.signal = CancellationToken::new();
    catalog.timeout_ms = Some(123.0);
    catalog.dispatch_deadline = Some(456.0);
    assert_eq!(serde_json::to_string(&catalog).unwrap(), lines[15]);
    round_trip::<AgentCatalogSnapshot>(&lines[16]);
    round_trip::<AgentAuthStatus>(&lines[17]);
    round_trip::<AgentAuthLoginLaunchResult>(&lines[18]);
    round_trip::<AgentAuthLoginCompleteResult>(&lines[19]);
    round_trip::<AgentAuthLoginStatus>(&lines[20]);
    round_trip::<Vec<SlashCommand>>(&lines[21]);
    round_trip::<AgentSteerTargetRequest>(&lines[22]);
    round_trip::<Option<AgentSteerTarget>>(&lines[23]);
    round_trip::<AgentSteerRequest>(&lines[24]);
    for reply in &lines[25..29] {
        round_trip::<AgentSteerResult>(reply);
    }
    round_trip::<AgentEndpointSelection>(&lines[29]);
    round_trip::<AgentSingleQueryRequest>(&lines[30]);
}

fn start_with_workflow_input(workflow_input: serde_json::Value) -> String {
    let mut start: serde_json::Value = from_str(&fixtures()[0]).unwrap();
    start["submission"]["workflowInputJson"] = workflow_input;
    serde_json::to_string(&start).unwrap()
}

#[test]
fn workflow_input_json_rides_the_fresh_start_submission_and_is_omitted_when_absent() {
    let record = r#"{"note":"$(touch pwned) `id`; ' \" \\","count":2,"nested":{"ok":true}}"#;
    let wire = start_with_workflow_input(record.into());
    round_trip::<AgentExecutionStartRequest>(&wire);
    let start = from_str::<AgentExecutionStartRequest>(&wire).unwrap();
    let submission = start.context.submission.unwrap();
    assert_eq!(submission.workflow_input_json.unwrap().as_str(), record);

    let ordinary = from_str::<AgentExecutionStartRequest>(&fixtures()[0]).unwrap();
    assert_eq!(
        ordinary.context.submission.unwrap().workflow_input_json,
        None
    );
}

#[test]
fn native_fork_rides_the_start_request_with_opaque_json_and_is_omitted_when_absent() {
    let ordinary = &fixtures()[0];
    let wire = format!(
        r#"{},"nativeFork":{{"source":"synthetic-source","child":"synthetic-child","message":null,"nested":{{"2":2,"10":10,"n":1,"big":9007199254740992,"exp21":1e+21,"zero":0}}}}}}"#,
        ordinary.strip_suffix('}').unwrap()
    );
    round_trip::<AgentExecutionStartRequest>(&wire);
    let start = from_str::<AgentExecutionStartRequest>(&wire).unwrap();
    assert!(start.native_fork.is_some());

    let decoded = from_str::<AgentExecutionStartRequest>(ordinary).unwrap();
    assert_eq!(decoded.native_fork, None);
    assert_eq!(&serde_json::to_string(&decoded).unwrap(), ordinary);

    let explicit_null = format!(
        r#"{},"nativeFork":null}}"#,
        ordinary.strip_suffix('}').unwrap()
    );
    let decoded = from_str::<AgentExecutionStartRequest>(&explicit_null).unwrap();
    assert_eq!(decoded.native_fork, None);
    assert_eq!(&serde_json::to_string(&decoded).unwrap(), ordinary);
}

#[test]
fn workflow_input_json_accepts_only_a_well_formed_object_within_the_byte_limit() {
    for record in ["{}", r#"{"text":"�"}"#, " {\"a\":[1,null]}\n"] {
        assert_eq!(WorkflowInputJson::parse(record).unwrap().as_str(), record);
    }
    for (record, expected) in [
        ("[]", WorkflowInputJsonError::NotObject),
        ("\"text\"", WorkflowInputJsonError::NotObject),
        ("null", WorkflowInputJsonError::NotObject),
        ("7", WorkflowInputJsonError::NotObject),
    ] {
        assert_eq!(WorkflowInputJson::parse(record).unwrap_err(), expected);
    }
    for record in ["", "{", "{\"a\":1} {}", "{'a':1}", r#"{"a":"\ud800"}"#] {
        assert!(matches!(
            WorkflowInputJson::parse(record).unwrap_err(),
            WorkflowInputJsonError::Malformed(_)
        ));
    }

    let text_bytes = WORKFLOW_INPUT_JSON_MAX_BYTES - r#"{"text":""}"#.len();
    let two_byte = "\u{e9}".repeat(text_bytes / 2);
    let at_limit = format!(r#"{{"text":"{two_byte}{}"}}"#, "x".repeat(text_bytes % 2));
    assert_eq!(at_limit.len(), WORKFLOW_INPUT_JSON_MAX_BYTES);
    assert_eq!(
        WorkflowInputJson::parse(&at_limit).unwrap().as_str(),
        at_limit
    );
    let over = format!(
        r#"{{"text":"{two_byte}{}"}}"#,
        "x".repeat(text_bytes % 2 + 1)
    );
    let error = WorkflowInputJson::parse(&over).unwrap_err();
    assert_eq!(
        error,
        WorkflowInputJsonError::TooLarge {
            bytes: WORKFLOW_INPUT_JSON_MAX_BYTES + 1
        }
    );
    assert_eq!(
        error.to_string(),
        "Workflow input JSON is 16385 bytes; the limit is 16384 bytes of UTF-8."
    );
}

#[test]
fn decoding_refuses_an_invalid_or_oversized_workflow_input_with_its_diagnosis() {
    let oversized = format!(
        r#"{{"text":"{}"}}"#,
        "x".repeat(WORKFLOW_INPUT_JSON_MAX_BYTES)
    );
    for (workflow_input, diagnosis) in [
        (
            serde_json::Value::from(oversized),
            "the limit is 16384 bytes of UTF-8",
        ),
        ("[1]".into(), "Workflow input JSON must be a JSON object."),
        ("{".into(), "Workflow input JSON is not well-formed"),
        (serde_json::json!({ "text": "x" }), "invalid type"),
    ] {
        let error =
            from_str::<AgentExecutionStartRequest>(&start_with_workflow_input(workflow_input))
                .unwrap_err()
                .to_string();
        assert!(error.contains(diagnosis), "{error}");
    }
}
