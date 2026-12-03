use std::io::Write;

use garcon_contract::{
    ask_user_question_response::{AskUserQuestionAnswerPayload, AskUserQuestionDecisionResponse},
    chat_command_contracts::{PermissionDecisionCommandRequest, PermissionDecisionResponse},
    chat_id::ChatId,
    chat_transient_feed::ChatTransientControlAction,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    garcon_client::{GarconClient, GarconClientError},
    output::CliOutput,
    terminal_output::terminal_line,
};

pub struct PermissionControl {
    pub chat_id: ChatId,
    pub permission_occurrence_id: String,
    pub run_id: String,
    pub server_instance_id: String,
}

pub enum PermissionDecision {
    Boolean(bool),
    Answer(Vec<AskUserQuestionAnswerPayload>),
}

pub fn permission_decision_client_request_id(
    control: &PermissionControl,
) -> Result<String, serde_json::Error> {
    let fields = [
        control.server_instance_id.as_str(),
        control.chat_id.as_str(),
        control.run_id.as_str(),
        control.permission_occurrence_id.as_str(),
    ];
    Ok(format!(
        "permission-v1:{:x}",
        Sha256::digest(serde_json::to_vec(&fields)?)
    ))
}

pub async fn run_permission_decision(
    control: &PermissionControl,
    decision: &PermissionDecision,
    json: bool,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let (allow, response, detail) = match decision {
        PermissionDecision::Boolean(allow) => (
            *allow,
            None,
            format!("decision: {}", if *allow { "allow" } else { "deny" }),
        ),
        PermissionDecision::Answer(answers) => (
            true,
            Some(PermissionDecisionResponse::Structured(
                AskUserQuestionDecisionResponse::Answered {
                    answers: answers.clone(),
                },
            )),
            format!("answers: {}", answers.len()),
        ),
    };
    let submitted = PermissionDecisionCommandRequest {
        client_request_id: permission_decision_client_request_id(control).map_err(output_error)?,
        chat_id: control.chat_id.clone(),
        permission_occurrence_id: control.permission_occurrence_id.clone(),
        allow,
        always_allow: false,
        control: ChatTransientControlAction {
            server_instance_id: control.server_instance_id.clone(),
            chat_id: control.chat_id.to_string(),
            run_id: control.run_id.clone(),
            permission_occurrence_id: control.permission_occurrence_id.clone(),
        },
        response,
    };
    let response = client
        .decide_permission(&submitted, signal)
        .await
        .map_err(|error| {
            if matches!(&error, GarconClientError::Http(error)
            if error.status == 400 && error.error_code.as_deref() == Some("VALIDATION_FAILED"))
            {
                return argument_error(error.to_string()).with_cause(error).into();
            }
            error
        })?;
    let text = if json {
        serde_json::to_string_pretty(&response).map_err(output_error)?
    } else {
        let status = match response.status {
            garcon_contract::chat_command_contracts::CommandStatus::Accepted => "accepted",
            garcon_contract::chat_command_contracts::CommandStatus::Duplicate => "duplicate",
        };
        [
            format!("chat id: {}", control.chat_id),
            format!(
                "permission occurrence: {}",
                control.permission_occurrence_id
            ),
            detail,
            format!("status: {status}"),
        ]
        .iter()
        .map(|line| terminal_line(line))
        .collect::<Vec<_>>()
        .join("\n")
    };
    output.result(&text).map_err(output_error)?;
    Ok(())
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}
