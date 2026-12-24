use garcon_cases::{CaseError, unknown};
use garcon_contract::chat_types::parse_chat_message;
use garcon_contract::command_output::{
    command_outcome_text, is_clean_command_success, is_command_output_data, parse_command_outcome,
    parse_command_output_context, parse_command_working_directory,
};
use garcon_contract::garcon_commands::extract_garcon_commands;
use garcon_contract::transcript_entry_categories::{
    TranscriptEntryCategory, transcript_entry_category_for_message,
};
use serde_json::{Value, json};

use crate::helpers::{plain, recorded_cases, typed};

const AT: &str = "2026-01-01T00:00:00.000Z";

fn outcome() -> Value {
    json!({"outcome": "failed", "exitCode": 3, "signal": null,
        "cwd": {"kind": "reported", "path": "/workspace/project"}, "capture": "complete"})
}

fn command_output(channel: &str, format: &str, content: &str) -> Value {
    json!({"type": "command-output", "timestamp": AT, "commandId": "command-1",
        "offset": 0, "channel": channel, "format": format, "content": content,
        "context": {"executorId": "local", "projectPath": "/workspace/project"}})
}

#[test]
fn roundtrips_structured_publication_gaps() {
    let message = json!({"type": "transcript-notice", "timestamp": AT,
        "content": "Reload native history.", "detail": {"type": "publication-gap"}, "title": "Output not delivered"});
    assert_eq!(json!(parse_chat_message(&message).unwrap()), message);
}

#[test]
fn roundtrips_each_message_type_without_interpreting_content() {
    let mut shared = command_output("stdout", "plain", "shared\n");
    shared["context"] = Value::Null;
    let mut truncated = outcome();
    truncated["outcome"] = json!("finished");
    truncated["exitCode"] = json!(0);
    truncated["capture"] = json!("truncated");
    let mut withheld = outcome();
    withheld["cwd"] = json!({"kind": "withheld"});
    let result = |id, value, content| {
        json!({"type": "command-result", "timestamp": AT,
        "commandId": id, "result": value, "content": content})
    };
    for message in [
        json!({"type": "user-message", "timestamp": AT, "content": "  echo test\n", "metadata": {"contentMode": "literal"}}),
        command_output("stdout", "markdown", "<garcon-get-chat-id />"),
        command_output("stderr", "plain", "failure\n"),
        result("command-1", outcome(), "Exit 3"),
        result(
            "command-truncated",
            truncated,
            "Completed\nOutput truncated",
        ),
        shared,
        result("command-shared", withheld, "Exit 3"),
    ] {
        let parsed = parse_chat_message(&message).unwrap().unwrap();
        assert_eq!(json!(parsed), message);
        assert!(extract_garcon_commands(&parsed).is_none());
        assert_eq!(
            transcript_entry_category_for_message(&parsed),
            TranscriptEntryCategory::Conversation
        );
    }
}

#[test]
fn rejects_malformed_output_instead_of_degrading_to_assistant_text() {
    let output = command_output("stderr", "plain", "text");
    for (key, value) in [
        ("format", json!("markdown")),
        ("context", json!({"executorId": "local", "projectPath": ""})),
        ("commandId", json!("")),
        ("channel", json!("control")),
        ("offset", json!(-1)),
        ("offset", json!(0.5)),
        ("offset", json!("0")),
        ("offset", Value::Null),
    ] {
        let mut malformed = output.clone();
        malformed[key] = value;
        assert_eq!(parse_chat_message(&malformed), Ok(None));
    }
    for key in ["context", "offset"] {
        let mut malformed = output.clone();
        malformed.as_object_mut().unwrap().remove(key);
        assert_eq!(parse_chat_message(&malformed), Ok(None));
    }
}

#[test]
fn validates_outcomes_and_derives_status_text_from_facts() {
    let message = json!({"type": "command-result", "timestamp": AT, "commandId": "command-1", "result": outcome(), "content": "untrusted"});
    assert_eq!(
        json!(parse_chat_message(&message).unwrap())["content"],
        "Exit 3"
    );
    for (key, value) in [
        ("outcome", json!("invalid")),
        ("outcome", json!(["finished"])),
        ("exitCode", json!(-1)),
        ("cwd", json!({"kind": "reported", "path": ""})),
    ] {
        let mut malformed = message.clone();
        malformed["result"][key] = value;
        assert_eq!(parse_chat_message(&malformed), Ok(None));
    }
}

#[test]
fn command_output_cases_match() {
    recorded_cases(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/common/command-output"
        ),
        "contract/command-output.ts",
        |function, args| {
            let value = unknown(function, args.first())?;
            match function {
                "isCommandOutputData" => Ok(json!(is_command_output_data(&value))),
                "parseCommandOutputContext" => Ok(plain(parse_command_output_context(&value))),
                "parseCommandWorkingDirectory" => {
                    Ok(plain(parse_command_working_directory(&value)))
                }
                "parseCommandOutcome" => Ok(plain(parse_command_outcome(&value))),
                "isCleanCommandSuccess" => Ok(json!(is_clean_command_success(&typed(
                    function,
                    args,
                    parse_command_outcome
                )?))),
                "commandOutcomeText" => Ok(json!(command_outcome_text(&typed(
                    function,
                    args,
                    parse_command_outcome
                )?))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}
