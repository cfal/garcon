use garcon_contract::{
    chat_command_contracts::CommandStatus, chat_id::parse_chat_id, chat_stop::ChatStopOutcome,
};
use serde_json::{Value, json};

use crate::{
    client::fake_runtime::{CHAT_ID, acceptance, chat_entry, control, fork_lineage},
    errors::{CliError, CliErrorPhase, CliExitCode},
};

use super::*;

const SOURCE_CHAT_ID: &str = "1785337200123400";
const INVALID_ACCEPTANCE: &str = "server returned an invalid command acceptance response";
const UNCORRELATED_ACCEPTANCE: &str = "server returned an uncorrelated command acceptance";
const INVALID_RELATIONSHIPS: &str = "server returned invalid chat relationships";

fn message<T>(result: Result<T, CliError>) -> String {
    let Err(error) = result else {
        panic!("the response is accepted");
    };
    assert_eq!(error.phase, CliErrorPhase::Submission);
    assert_eq!(error.exit_code, CliExitCode::ConnectionFailure);
    error.message
}

fn with(mut value: Value, key: &str, field: Value) -> Value {
    value[key] = field;
    value
}

fn without(mut value: Value, key: &str) -> Value {
    value.as_object_mut().unwrap().remove(key);
    value
}

fn stop(outcome: &str) -> Value {
    let mut value = acceptance("agent-stop", "request-1");
    value.as_object_mut().unwrap().remove("turnId");
    value["outcome"] = json!(outcome);
    value["control"] = control();
    value
}

#[test]
fn stop_requires_explicit_nullable_queue_fields() {
    assert!(parse_stop_response(&stop("already-idle")).is_ok());
    for key in ["steeringEntryId", "pause"] {
        let mut reply = stop("already-idle");
        reply["control"]["queue"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert_eq!(
            message(parse_stop_response(&reply)),
            "server returned an invalid stop control state"
        );
    }
}

#[test]
fn reads_an_acceptance_with_an_optional_turn() {
    let accepted = parse_command_accepted(&acceptance("agent-run", "request-1")).unwrap();
    assert_eq!(accepted.command_type, "agent-run");
    assert_eq!(accepted.client_request_id, "request-1");
    assert_eq!(accepted.chat_id.unwrap().as_str(), CHAT_ID);
    assert_eq!(accepted.turn_id.as_deref(), Some("turn-1"));
    assert_eq!(accepted.status, CommandStatus::Accepted);

    let duplicate = with(
        without(acceptance("agent-run", "request-1"), "turnId"),
        "status",
        json!("duplicate"),
    );
    let accepted = parse_command_accepted(&duplicate).unwrap();
    assert_eq!(accepted.turn_id, None);
    assert_eq!(accepted.status, CommandStatus::Duplicate);
}

#[test]
fn refuses_an_incomplete_acceptance() {
    let valid = acceptance("agent-run", "request-1");
    for invalid in [
        with(valid.clone(), "success", json!(false)),
        with(valid.clone(), "status", json!("queued")),
        without(valid.clone(), "chatId"),
        without(valid.clone(), "commandType"),
        without(valid.clone(), "clientRequestId"),
        without(valid.clone(), "acceptedAt"),
        with(valid.clone(), "tagMutation", json!("added")),
    ] {
        assert_eq!(
            message(parse_command_accepted(&invalid)),
            INVALID_ACCEPTANCE,
            "{invalid}"
        );
    }
    assert_eq!(
        message(parse_command_accepted(&with(
            valid,
            "chatId",
            json!("not-a-chat")
        ))),
        UNCORRELATED_ACCEPTANCE
    );
}

#[test]
fn acceptance_allows_command_fields_but_requires_a_scalar_status() {
    let mut reply = acceptance("agent-run", "request-1");
    reply["extra"] = json!({"status":"other"});
    reply["turnId"] = json!(42);
    let accepted = parse_command_accepted(&reply).unwrap();
    assert_eq!(accepted.turn_id, None);
    for status in [json!(["accepted"]), json!({"duplicate":null}), json!(0)] {
        reply["status"] = status;
        assert_eq!(message(parse_command_accepted(&reply)), INVALID_ACCEPTANCE);
    }
}

#[test]
fn stop_checks_the_acceptance_header_before_chat_correlation() {
    let mut reply = stop("already-idle");
    reply["chatId"] = json!("invalid");
    assert_eq!(
        message(parse_stop_response(&reply)),
        UNCORRELATED_ACCEPTANCE
    );
    for (key, field) in [
        ("success", json!(false)),
        ("chatId", Value::Null),
        ("acceptedAt", json!(1)),
        ("clientRequestId", json!(["request-1"])),
    ] {
        let invalid = with(reply.clone(), key, field);
        assert_eq!(
            message(parse_stop_response(&invalid)),
            "server returned an invalid stop response",
            "{key}"
        );
    }
}

#[test]
fn rejects_blank_turns_only_on_turn_bearing_acknowledgements() {
    for id in ["", " \t\n", "\u{2003}"] {
        let response = with(acceptance("agent-run", "request-1"), "turnId", json!(id));
        assert_eq!(message(parse_run_response(&response)), INVALID_ACCEPTANCE);
        assert_eq!(message(parse_start_response(&response)), INVALID_ACCEPTANCE);
        assert_eq!(
            message(parse_fork_run_response(&response)),
            INVALID_ACCEPTANCE
        );
        let decision = with(
            acceptance("permission-decision", "request-1"),
            "turnId",
            json!(id),
        );
        assert_eq!(
            parse_command_accepted(&decision)
                .unwrap()
                .turn_id
                .as_deref(),
            Some(id)
        );
    }
}

#[test]
fn requires_a_turn_for_a_run_or_start() {
    let response = acceptance("agent-run", "request-1");
    assert_eq!(
        parse_run_response(&response)
            .unwrap()
            .accepted
            .turn_id
            .as_str(),
        "turn-1"
    );
    assert_eq!(
        message(parse_run_response(&without(response.clone(), "turnId"))),
        INVALID_ACCEPTANCE
    );
    let start = with(response, "chat", Value::Null);
    assert_eq!(
        message(parse_start_response(&without(start, "turnId"))),
        INVALID_ACCEPTANCE
    );
}

#[test]
fn reads_the_started_chat_when_present() {
    let response = acceptance("chat-start", "request-1");
    let started = with(response.clone(), "chat", chat_entry(CHAT_ID, Value::Null));
    assert_eq!(
        parse_start_response(&started)
            .unwrap()
            .chat
            .unwrap()
            .id
            .as_str(),
        CHAT_ID
    );
    let none = with(response.clone(), "chat", Value::Null);
    assert!(parse_start_response(&none).unwrap().chat.is_none());
    for invalid in [response.clone(), with(response, "chat", json!({}))] {
        assert_eq!(
            message(parse_start_response(&invalid)),
            "server returned an invalid started chat"
        );
    }
}

#[test]
fn reads_stop_outcomes_and_their_control_state() {
    for (outcome, expected) in [
        ("interrupt-requested", ChatStopOutcome::InterruptRequested),
        ("already-idle", ChatStopOutcome::AlreadyIdle),
        ("failed", ChatStopOutcome::Failed),
    ] {
        let response = parse_stop_response(&stop(outcome)).unwrap();
        assert_eq!(response.outcome, expected);
        assert_eq!(response.accepted.turn_id, None);
        assert!(response.relationships.parent_chat_id.is_null());
    }
    assert_eq!(
        message(parse_stop_response(&stop("stopped"))),
        "server returned an invalid stop response"
    );
    assert_eq!(
        message(parse_stop_response(&with(
            stop("already-idle"),
            "control",
            json!({})
        ))),
        "server returned an invalid stop control state"
    );
}

#[test]
fn refuses_relationships_that_are_absent_legacy_or_self_referential() {
    let valid = stop("already-idle");
    for invalid in [
        without(valid.clone(), "parentChatId"),
        without(valid.clone(), "lineage"),
        with(valid.clone(), "parentChat", Value::Null),
        with(valid.clone(), "parentChatId", json!(CHAT_ID)),
        with(valid.clone(), "lineage", fork_lineage(CHAT_ID)),
        with(valid.clone(), "lineage", json!({ "kind": "fork" })),
    ] {
        assert_eq!(
            message(parse_stop_response(&invalid)),
            INVALID_RELATIONSHIPS,
            "{invalid}"
        );
    }
    let response =
        parse_stop_response(&with(valid, "parentChatId", json!(SOURCE_CHAT_ID))).unwrap();
    assert_eq!(
        response
            .relationships
            .parent_chat_id
            .as_option()
            .map(|id| id.as_str()),
        Some(SOURCE_CHAT_ID)
    );
}

#[test]
fn reads_a_forked_chat() {
    let chat = chat_entry(CHAT_ID, fork_lineage(SOURCE_CHAT_ID));
    let response = json!({ "success": true, "chat": chat });
    assert_eq!(
        parse_fork_response(&response).unwrap().chat.id.as_str(),
        CHAT_ID
    );
    for invalid in [
        with(response.clone(), "success", json!(false)),
        with(response, "chat", json!({})),
    ] {
        assert_eq!(
            message(parse_fork_response(&invalid)),
            "server returned an invalid forked chat"
        );
    }
}

#[test]
fn derives_fork_run_relationships_from_the_chat_unless_the_response_states_them() {
    let chat = chat_entry(CHAT_ID, fork_lineage(SOURCE_CHAT_ID));
    let response = with(
        without(
            without(acceptance("fork-run", "request-1"), "parentChatId"),
            "lineage",
        ),
        "chat",
        chat,
    );
    for key in ["lineage", "parentChatId", "parentChat"] {
        let partial = with(response.clone(), key, Value::Null);
        assert_eq!(
            message(parse_fork_run_response(&partial)),
            "server returned invalid chat relationships"
        );
    }
    let derived = parse_fork_run_response(&response).unwrap();
    assert!(derived.relationships.parent_chat_id.is_null());
    assert_eq!(
        derived.relationships.lineage.as_option(),
        derived.chat.lineage.as_ref()
    );

    let stated = with(
        with(response, "parentChatId", Value::Null),
        "lineage",
        Value::Null,
    );
    let stated = parse_fork_run_response(&stated).unwrap();
    assert!(stated.relationships.lineage.is_null());
    assert!(stated.chat.lineage.is_some());
}

#[test]
fn correlates_an_acceptance_by_command_request_and_chat() {
    let chat_id = parse_chat_id(&json!(CHAT_ID)).unwrap();
    let other_chat = parse_chat_id(&json!(SOURCE_CHAT_ID)).unwrap();
    let turn = parse_run_response(&acceptance("agent-run", "request-1"))
        .unwrap()
        .accepted;
    assert!(require_correlation(&turn, "agent-run", "request-1", &chat_id).is_ok());
    for (command, request, chat) in [
        ("steer", "request-1", &chat_id),
        ("agent-run", "request-2", &chat_id),
        ("agent-run", "request-1", &other_chat),
    ] {
        assert_eq!(
            message(require_correlation(&turn, command, request, chat)),
            UNCORRELATED_ACCEPTANCE
        );
    }

    let accepted = parse_command_accepted(&acceptance("permission-decision", "request-1")).unwrap();
    assert!(
        require_command_correlation(&accepted, "permission-decision", "request-1", &chat_id)
            .is_ok()
    );
    assert_eq!(
        message(require_command_correlation(
            &accepted,
            "permission-decision",
            "request-1",
            &other_chat
        )),
        UNCORRELATED_ACCEPTANCE
    );
}

#[test]
fn stop_requires_a_scalar_outcome_and_a_closed_lineage_with_a_safe_ordinal() {
    let mut reply = stop("already-idle");
    reply["lineage"] = fork_lineage(SOURCE_CHAT_ID);
    reply["lineage"]["ordinal"] = json!(4.0);
    assert_eq!(
        parse_stop_response(&reply)
            .unwrap()
            .relationships
            .lineage
            .as_option()
            .unwrap()
            .ordinal,
        4
    );
    for (key, bad) in [
        ("ordinal", json!(9007199254740992_u64)),
        ("ordinal", json!(0.5)),
        ("extra", Value::Null),
        ("transcriptViewId", json!("")),
        ("kind", json!({"fork":null})),
    ] {
        let mut invalid = reply.clone();
        invalid["lineage"][key] = bad;
        assert_eq!(
            message(parse_stop_response(&invalid)),
            INVALID_RELATIONSHIPS,
            "{key}"
        );
    }
    reply["outcome"] = json!({"already-idle":null});
    assert_eq!(
        message(parse_stop_response(&reply)),
        "server returned an invalid stop response"
    );
}

#[test]
fn tag_outcomes_are_optional_but_never_null_and_precede_correlation() {
    let mut reply = acceptance("agent-run", "request-1");
    reply["tagMutation"] = json!({"status":"applied","addedTags":["ready"]});
    assert!(
        parse_command_accepted(&reply)
            .unwrap()
            .tag_mutation
            .is_some()
    );
    reply["tagMutation"] = Value::Null;
    reply["chatId"] = json!("bad");
    assert_eq!(message(parse_command_accepted(&reply)), INVALID_ACCEPTANCE);
    let mut stopped = stop("already-idle");
    stopped["tagMutation"] = Value::Null;
    assert!(
        parse_stop_response(&stopped)
            .unwrap()
            .accepted
            .tag_mutation
            .is_none()
    );
}

#[test]
fn reports_invalid_chat_fields_in_contract_order_across_nested_objects() {
    let mut chat = chat_entry(CHAT_ID, Value::Null);
    chat["preview"]["firstMessage"] = Value::Null;
    chat["activity"]["createdAt"] = json!(false);
    chat["tags"] = json!(["valid", null]);
    chat["modelProtocol"] = json!({"anthropic-messages": null});
    for (name, fix) in [
        ("modelProtocol", Value::Null),
        ("tags", json!([])),
        ("activity.createdAt", Value::Null),
        ("preview.firstMessage", json!("")),
    ] {
        assert_eq!(
            ChatListEntry::decode(&chat).unwrap_err().to_string(),
            format!("Invalid chat list response: sessions[0].{name}")
        );
        if let Some((outer, inner)) = name.split_once('.') {
            chat[outer][inner] = fix;
        } else {
            chat[name] = fix;
        }
    }
    assert!(ChatListEntry::decode(&chat).is_ok());
}
