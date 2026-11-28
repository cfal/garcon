use garcon_agent_amp::{
    amp_stream_input::build_amp_user_input,
    tool_use_converter::{convert_amp_tool_use, is_amp_housekeeping_tool_use},
};
use garcon_cases::{CaseError, markers, replay, round_tripped, text};
use garcon_contract::{agent_execution::AgentAttachment, chat_types::ToolUseChatMessage as Row};
use serde_json::{Value, json};

#[test]
fn recorded_amp_tool_uses_match() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/tool-use-converter"
        ),
        |function, args| {
            let part = |index| {
                round_tripped(function, args.get(index))
                    .map(|part| part.map_or(Value::Null, |part| part.into_owned()))
            };
            if function == "isAmpHousekeepingToolUse" {
                return Ok(json!(is_amp_housekeeping_tool_use(&part(0)?)));
            }
            if function != "convertAmpToolUse" {
                return Err(CaseError::unhandled(function));
            }
            let timestamp = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("expected a timestamp"))?;
            let row = convert_amp_tool_use(timestamp, &part(1)?);
            let class = match &row {
                Row::Bash { .. } => "BashToolUseMessage",
                Row::Read { .. } => "ReadToolUseMessage",
                Row::Edit { .. } => "EditToolUseMessage",
                Row::Write { .. } => "WriteToolUseMessage",
                Row::Glob { .. } => "GlobToolUseMessage",
                Row::Grep { .. } => "GrepToolUseMessage",
                Row::WebSearch { .. } => "WebSearchToolUseMessage",
                Row::WebFetch { .. } => "WebFetchToolUseMessage",
                Row::AmpFinder { .. } => "AmpFinderToolUseMessage",
                Row::AmpOracle { .. } => "AmpOracleToolUseMessage",
                Row::AmpLibrarian { .. } => "AmpLibrarianToolUseMessage",
                Row::AmpSkill { .. } => "AmpSkillToolUseMessage",
                Row::AmpMermaid { .. } => "AmpMermaidToolUseMessage",
                Row::AmpHandoff { .. } => "AmpHandoffToolUseMessage",
                Row::AmpLookAt { .. } => "AmpLookAtToolUseMessage",
                Row::AmpFindThread { .. } => "AmpFindThreadToolUseMessage",
                Row::AmpReadThread { .. } => "AmpReadThreadToolUseMessage",
                Row::AmpTaskList { .. } => "AmpTaskListToolUseMessage",
                Row::Unknown { .. } => "UnknownToolUseMessage",
                _ => return Err(CaseError::undeliverable("unexpected Amp tool message")),
            };
            let bytes = serde_json::to_vec(&row)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let Value::Object(fields) = garcon_js::json::from_slice(&bytes)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?
            else {
                return Err(CaseError::undeliverable("expected a message object"));
            };
            Ok(markers::instance(class, fields))
        },
    );
}

#[test]
fn recorded_amp_input_matches() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/stream-input"),
        |function, args| {
            if function != "buildAmpUserInput" {
                return Err(CaseError::unhandled(function));
            }
            let string = |i| {
                text(function, args.get(i))?
                    .ok_or_else(|| CaseError::undeliverable("expected a string"))
            };
            let attachments: Vec<AgentAttachment> = match round_tripped(function, args.get(2))? {
                Some(value) => serde_json::from_value(value.into_owned())
                    .map_err(|error| CaseError::undeliverable(error.to_string()))?,
                None => Vec::new(),
            };
            let steer = args.get(3).and_then(Value::as_bool).unwrap_or(false);
            Ok(json!(build_amp_user_input(
                string(0)?,
                string(1)?,
                &attachments,
                steer
            )))
        },
    );
}
