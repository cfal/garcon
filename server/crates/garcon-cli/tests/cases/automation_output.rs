use garcon_cases::{CaseError, ReplayOptions, ResultOrderException, replay_with_options, unknown};
use garcon_cli::{
    automation_output::{
        CliAutomationContext, resume_async_json_envelope, resume_json_envelope,
        start_async_json_envelope, start_json_envelope, stop_json_envelope,
    },
    consultation::{ConsultationResult, ConsultationTitleUpdate, StartConsultationAsyncResult},
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::AsyncDelivery,
};
use garcon_contract::{
    agent_turn_receipt::parse_agent_turn_receipt,
    chat_command_contracts::{
        AgentStopResponse, AgentTurnAcknowledgement, AgentTurnCommandResponse,
        CommandAcceptedResponse, CommandStatus, PartialChatRelationships, StartChatCommandResponse,
    },
    chat_execution_control::parse_chat_execution_control_state,
    chat_id::parse_chat_id,
    chat_list::parse_chat_list_response,
    chat_parentage::parse_chat_lineage,
    chat_stop::ChatStopOutcome,
};
use garcon_js::OptionalNullable;
use serde_json::{Value, json};

#[test]
fn lifecycle_envelopes_match_the_original() {
    let exceptions = ["startJsonEnvelope", "resumeJsonEnvelope"].map(|function| ResultOrderException {
        function, path: "$.result.turnReceipt",
        reason: "The original passes through the fixture's receipt; the CLI prints the shared parser's order",
    });
    replay_with_options(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/automation-output"),
        ReplayOptions {
            result_order_exceptions: &exceptions,
            ..Default::default()
        },
        |function, args| {
            let context = unknown(function, args.first())?;
            let context = CliAutomationContext {
                workspace: context["workspace"].as_str(),
                server_instance_id: string(&context, "serverInstanceId"),
            };
            let mut input = args[1].clone();
            let title = input
                .get_mut("titleUpdate")
                .and_then(Value::as_object_mut)
                .and_then(|title| title.shift_remove("error"));
            let result = unknown(function, Some(&input))?;
            if function == "stopJsonEnvelope" {
                let raw = &result["response"];
                return Ok(stop_json_envelope(
                    context,
                    &AgentStopResponse {
                        accepted: CommandAcceptedResponse {
                            success: true,
                            command_type: string(raw, "commandType").into(),
                            client_request_id: string(raw, "clientRequestId").into(),
                            chat_id: Some(parse_chat_id(&raw["chatId"]).unwrap()),
                            turn_id: None,
                            status: status(raw),
                            accepted_at: string(raw, "acceptedAt").into(),
                            tag_mutation: None,
                        },
                        relationships: relationships(raw),
                        outcome: match string(raw, "outcome") {
                            "interrupt-requested" => ChatStopOutcome::InterruptRequested,
                            "already-idle" => ChatStopOutcome::AlreadyIdle,
                            "failed" => ChatStopOutcome::Failed,
                            other => panic!("unrecognized stop outcome: {other}"),
                        },
                        control: parse_chat_execution_control_state(&raw["control"]).unwrap(),
                    },
                )
                .unwrap());
            }
            let raw = if function == "resumeAsyncJsonEnvelope" {
                &result["response"]
            } else {
                &result["accepted"]
            };
            let accepted = AgentTurnAcknowledgement {
                success: raw["success"].as_bool().unwrap(),
                command_type: string(raw, "commandType").into(),
                client_request_id: string(raw, "clientRequestId").into(),
                chat_id: parse_chat_id(&raw["chatId"]).unwrap(),
                turn_id: string(raw, "turnId").into(),
                status: status(raw),
                accepted_at: string(raw, "acceptedAt").into(),
                tag_mutation: None,
            };
            let chat = nullable(raw, "chat", |value| {
                parse_chat_list_response(
                    &json!({"sessions":[value],"total":1,"lastSelectedChatId":null}),
                )
                .unwrap()
                .sessions
                .remove(0)
            });
            let relationships = relationships(raw);
            if function == "startAsyncJsonEnvelope" {
                return Ok(start_async_json_envelope(
                    context,
                    &StartConsultationAsyncResult {
                        accepted: StartChatCommandResponse {
                            accepted,
                            relationships,
                            chat: chat.as_option().cloned(),
                        },
                        title_update: title_update(&result, title.as_ref()),
                    },
                ));
            }
            let accepted = AgentTurnCommandResponse {
                accepted,
                relationships,
                chat,
            };
            if function == "resumeAsyncJsonEnvelope" {
                let delivery = match string(&result, "delivery") {
                    "new-turn" => AsyncDelivery::NewTurn,
                    "steer" => AsyncDelivery::Steer,
                    other => panic!("unrecognized delivery: {other}"),
                };
                return Ok(resume_async_json_envelope(context, &accepted, delivery));
            }
            let parsed = ConsultationResult {
                accepted,
                title_update: title_update(&result, title.as_ref()),
                turn_receipt: parse_agent_turn_receipt(&result["turnReceipt"]).unwrap(),
            };
            match function {
                "startJsonEnvelope" => Ok(start_json_envelope(context, &parsed)),
                "resumeJsonEnvelope" => Ok(resume_json_envelope(context, &parsed)),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}

fn status(value: &Value) -> CommandStatus {
    serde_json::from_value(value["status"].clone()).unwrap()
}

fn nullable<T>(value: &Value, key: &str, parse: impl FnOnce(&Value) -> T) -> OptionalNullable<T> {
    match value.get(key) {
        None => OptionalNullable::ABSENT,
        Some(Value::Null) => OptionalNullable::NULL,
        Some(value) => OptionalNullable::some(parse(value)),
    }
}

fn relationships(value: &Value) -> PartialChatRelationships {
    PartialChatRelationships {
        parent_chat_id: nullable(value, "parentChatId", |value| parse_chat_id(value).unwrap()),
        lineage: nullable(value, "lineage", |value| parse_chat_lineage(value).unwrap()),
    }
}

fn title_update(result: &Value, error: Option<&Value>) -> ConsultationTitleUpdate {
    let raw = &result["titleUpdate"];
    match string(raw, "status") {
        "not-requested" => ConsultationTitleUpdate::NotRequested,
        "failed" => ConsultationTitleUpdate::Failed(
            CliError::new(
                CliErrorPhase::Submission,
                string(error.unwrap(), "message"),
                CliExitCode::Failure,
            )
            .into(),
        ),
        other => panic!("unrecognized title update: {other}"),
    }
}
