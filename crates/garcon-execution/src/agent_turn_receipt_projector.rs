use garcon_contract::{
    agent_turn_receipt::{
        AgentTurnInterruptionReason, AgentTurnOutput, AgentTurnOutputAvailable,
        AgentTurnOutputCompleteness, AgentTurnOutputUnavailable, AgentTurnOutputUnavailableReason,
        AgentTurnReceipt, AgentTurnReceiptBase, CompletedAgentTurnReceipt, FailedAgentTurnReceipt,
        InterruptedAgentTurnReceipt, PendingAgentTurnReceipt,
    },
    error_codes::{ErrorCode, is_error_code},
    script::{ScriptGetTurn, ScriptGetTurnResult},
};
use serde::Serialize;
use serde_json::Value;

use crate::command_ledger::{
    CommandLedgerRecord, CommandLedgerStatus, CommandTurnResult, InterruptionReason,
    UnavailableTurnResultReason,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AgentTurnReceiptProjection {
    Found { receipt: AgentTurnReceipt },
    Expired,
}

enum Outcome<'a> {
    Expired,
    Pending,
    Interrupted(&'a str, AgentTurnInterruptionReason),
    Failed(&'a str, &'a str),
    Completed(&'a str, Result<&'a str, AgentTurnOutputUnavailableReason>),
}

fn outcome(record: &CommandLedgerRecord) -> Outcome<'_> {
    use AgentTurnOutputUnavailableReason as Reason;
    use UnavailableTurnResultReason as Unavailable;
    if matches!(
        record.turn_result(),
        Some(CommandTurnResult::Unavailable {
            reason: Unavailable::Expired
        })
    ) {
        return Outcome::Expired;
    }
    let Some(at) = record.public_terminal_at().filter(|at| !at.is_empty()) else {
        return Outcome::Pending;
    };
    if let Some(reason) = record.interruption_reason() {
        return Outcome::Interrupted(
            at,
            match reason {
                InterruptionReason::UserStop => AgentTurnInterruptionReason::UserStop,
                InterruptionReason::ChatDeleted => AgentTurnInterruptionReason::ChatDeleted,
            },
        );
    }
    if matches!(
        record.status,
        CommandLedgerStatus::Failed | CommandLedgerStatus::Rejected
    ) {
        return Outcome::Failed(
            at,
            record
                .error()
                .filter(|text| !text.is_empty())
                .map_or("Agent turn failed", String::as_str),
        );
    }
    let output = match record.turn_result() {
        Some(CommandTurnResult::Available { text, .. })
            if record.status == CommandLedgerStatus::Finished =>
        {
            Ok(text.as_str())
        }
        Some(CommandTurnResult::Unavailable { reason })
            if record.status == CommandLedgerStatus::Finished =>
        {
            Err(match reason {
                Unavailable::NoFinalResponse | Unavailable::Expired => Reason::NoFinalResponse,
                Unavailable::TooLarge => Reason::TooLarge,
                Unavailable::RetentionPressure => Reason::RetentionPressure,
            })
        }
        _ => Err(Reason::NoFinalResponse),
    };
    Outcome::Completed(at, output)
}

pub fn project_agent_turn_receipt(record: &CommandLedgerRecord) -> AgentTurnReceiptProjection {
    let base = AgentTurnReceiptBase {
        chat_id: record.chat_id.clone(),
        turn_id: record.turn_id.clone().unwrap_or_default(),
        client_request_id: record.client_request_id.clone(),
        accepted_at: record.accepted_at.clone(),
        updated_at: record.updated_at.clone(),
    };
    let receipt = match outcome(record) {
        Outcome::Expired => return AgentTurnReceiptProjection::Expired,
        Outcome::Pending => AgentTurnReceipt::Pending(PendingAgentTurnReceipt::new(base)),
        Outcome::Interrupted(at, reason) => {
            AgentTurnReceipt::Interrupted(InterruptedAgentTurnReceipt::new(base, at.into(), reason))
        }
        Outcome::Failed(at, error) => AgentTurnReceipt::Failed(FailedAgentTurnReceipt::new(
            base,
            at.into(),
            error.into(),
            record
                .error_code()
                .and_then(|code| is_error_code(&Value::String(code.clone())))
                .unwrap_or(ErrorCode::INTERNAL_ERROR),
        )),
        Outcome::Completed(at, output) => {
            AgentTurnReceipt::Completed(CompletedAgentTurnReceipt::new(
                base,
                at.into(),
                match output {
                    Ok(text) => AgentTurnOutput::Available(AgentTurnOutputAvailable::new(
                        AgentTurnOutputCompleteness::Complete,
                        text.to_owned(),
                    )),
                    Err(reason) => {
                        AgentTurnOutput::Unavailable(AgentTurnOutputUnavailable::new(reason))
                    }
                },
            ))
        }
    };
    AgentTurnReceiptProjection::Found { receipt }
}

pub(crate) fn script_turn_page(
    input: &ScriptGetTurn,
    record: Option<&CommandLedgerRecord>,
) -> Option<ScriptGetTurnResult> {
    let (status, text, best_effort) = match record
        .filter(|record| record.retained_private_terminal() != Some(&true))
        .map(outcome)
    {
        Some(Outcome::Completed(_, Ok(text))) => ("completed", Some(text), false),
        Some(Outcome::Completed(_, Err(_))) => ("completed", None, true),
        Some(Outcome::Failed(_, error)) => ("failed", Some(error), false),
        Some(Outcome::Interrupted(..)) => ("interrupted", None, false),
        Some(Outcome::Pending) => ("running", None, false),
        Some(Outcome::Expired) | None => ("unknown", None, true),
    };
    const PAGE_BYTES: u32 = 10_000;
    let mut next_offset = None;
    let text = if let Some(text) = text {
        let offset = input.offset.unwrap_or_default();
        let rest = text.get(offset as usize..)?;
        let end = rest
            .floor_char_boundary(input.limit_bytes.unwrap_or(PAGE_BYTES).min(PAGE_BYTES) as usize);
        if end < rest.len() {
            if end == 0 {
                return None;
            }
            next_offset = Some(offset.checked_add(u32::try_from(end).ok()?)?);
        }
        Some(rest[..end].to_owned())
    } else {
        None
    };
    Some(ScriptGetTurnResult {
        chat_id: input.chat_id.clone(),
        turn_id: input.turn_id.clone(),
        status: status.into(),
        text,
        next_offset,
        best_effort,
    })
}
