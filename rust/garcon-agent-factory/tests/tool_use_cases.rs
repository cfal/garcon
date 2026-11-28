use garcon_agent_factory::tool_use_converter::convert_factory_tool_use;
use garcon_cases::{
    CaseError, ReplayOptions, ResultOrderException, markers, replay_with_options, round_tripped,
    text,
};
use garcon_contract::chat_types::ToolUseChatMessage as Row;
use serde_json::Value;

#[test]
fn recorded_factory_tool_uses_match() {
    let stats = replay_with_options(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/tool-use-converter"
        ),
        ReplayOptions {
            result_order_exceptions: &[ResultOrderException {
                function: "convertFactoryToolUse",
                path: "$.result.fields.todos[*]",
                reason: "Factory's string todo parser writes status first; the shared reader writes content first",
            }],
            ..Default::default()
        },
        |function, args| {
            if function != "convertFactoryToolUse" {
                return Err(CaseError::unhandled(function));
            }
            let timestamp = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("expected a timestamp"))?;
            let part = round_tripped(function, args.get(1))?
                .ok_or_else(|| CaseError::undeliverable("expected a tool-use part"))?;
            let row = convert_factory_tool_use(timestamp, &part);
            let class = match &row {
                Row::ApplyPatch { .. } => "ApplyPatchToolUseMessage",
                Row::Bash { .. } => "BashToolUseMessage",
                Row::Edit { .. } => "EditToolUseMessage",
                Row::Glob { .. } => "GlobToolUseMessage",
                Row::Grep { .. } => "GrepToolUseMessage",
                Row::List { .. } => "ListToolUseMessage",
                Row::Read { .. } => "ReadToolUseMessage",
                Row::Task { .. } => "TaskToolUseMessage",
                Row::TodoWrite { .. } => "TodoWriteToolUseMessage",
                Row::Unknown { .. } => "UnknownToolUseMessage",
                Row::WebFetch { .. } => "WebFetchToolUseMessage",
                Row::WebSearch { .. } => "WebSearchToolUseMessage",
                Row::Write { .. } => "WriteToolUseMessage",
                _ => return Err(CaseError::undeliverable("unexpected Factory tool message")),
            };
            let bytes = serde_json::to_vec(&row)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let encoded = garcon_js::json::from_slice(&bytes)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let Value::Object(fields) = encoded else {
                return Err(CaseError::undeliverable("expected a message object"));
            };
            Ok(markers::instance(class, fields))
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}
