use std::{borrow::Cow, sync::LazyLock};

use garcon_agents_common::shared::normalize_util::normalize_tool_input;
use garcon_contract::{
    chat_message_coercion::{
        AskUserQuestionOption, AskUserQuestionPrompt, as_optional_number, as_optional_string_array,
    },
    chat_types::{FxMonitorAction, FxShellAction, FxSubagentAction, ToolUseChatMessage},
};
use garcon_interface::{errors::AgentIntegrationErrorCode as Code, resources::ExecutorResult};
use garcon_js::{Number, OptionalNullable};
use serde_json::{Map, Value};

use crate::config::integration_error;

static EMPTY_INPUT: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

fn invalid(message: impl Into<String>) -> Box<dyn std::error::Error> {
    integration_error(Code::PROVIDER_FAILURE, message)
}

fn text(input: &Map<String, Value>, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn display_text(input: &Map<String, Value>, key: &str) -> Option<String> {
    match input.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn number(input: &Map<String, Value>, key: &str) -> Option<Number> {
    input.get(key).and_then(as_optional_number)
}

fn boolean(input: &Map<String, Value>, key: &str) -> Option<bool> {
    input.get(key).and_then(Value::as_bool)
}

fn strings(input: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(as_optional_string_array)
}

fn numbers(input: &Map<String, Value>, key: &str) -> Option<Vec<Number>> {
    Some(
        input
            .get(key)?
            .as_array()?
            .iter()
            .filter_map(as_optional_number)
            .collect(),
    )
}

fn known_input(update: &Map<String, Value>) -> Option<&Map<String, Value>> {
    let input = match update.get("rawInput") {
        None | Some(Value::Null) => return Some(&EMPTY_INPUT),
        Some(value) => value.as_object()?,
    };
    match input.get("request") {
        None => Some(input),
        Some(request) if input.len() == 1 => request.as_object(),
        Some(_) => None,
    }
}

fn tool_metadata(update: &Map<String, Value>) -> ExecutorResult<Option<&Map<String, Value>>> {
    let Some(meta) = update.get("_meta") else {
        return Ok(None);
    };
    let meta = meta
        .as_object()
        .ok_or_else(|| invalid("fx tool _meta must be an object"))?;
    let Some(fx) = meta.get("fx") else {
        return Ok(None);
    };
    let fx = fx
        .as_object()
        .ok_or_else(|| invalid("fx tool _meta.fx must be an object"))?;
    let Some(call) = fx.get("toolCall") else {
        return Ok(None);
    };
    call.as_object()
        .map(Some)
        .ok_or_else(|| invalid("fx tool _meta.fx.toolCall must be an object"))
}

fn shell(
    timestamp: String,
    tool_id: String,
    input: &Map<String, Value>,
) -> Option<ToolUseChatMessage> {
    match input.get("action")?.as_str()? {
        "run" => Some(ToolUseChatMessage::Bash {
            timestamp,
            tool_id,
            command: display_text(input, "command")?,
            description: None,
        }),
        "interact" => Some(ToolUseChatMessage::FxShell {
            timestamp,
            tool_id,
            action: FxShellAction::Interact,
            session_id: display_text(input, "session_id")?,
            chars: text(input, "chars"),
            yield_time_ms: number(input, "yield_time_ms"),
            force: None,
        }),
        "stop" => Some(ToolUseChatMessage::FxShell {
            timestamp,
            tool_id,
            action: FxShellAction::Stop,
            session_id: display_text(input, "session_id")?,
            chars: None,
            yield_time_ms: None,
            force: boolean(input, "force"),
        }),
        _ => None,
    }
}

fn monitor(
    timestamp: String,
    tool_id: String,
    input: &Map<String, Value>,
) -> Option<ToolUseChatMessage> {
    Some(ToolUseChatMessage::FxMonitor {
        timestamp,
        tool_id,
        action: FxMonitorAction::parse(input.get("action")?.as_str()?)?,
        command: text(input, "command"),
        label: text(input, "label"),
        id: text(input, "id"),
    })
}

fn subagent(
    timestamp: String,
    tool_id: String,
    input: &Map<String, Value>,
) -> Option<ToolUseChatMessage> {
    Some(ToolUseChatMessage::FxSubagent {
        timestamp,
        tool_id,
        action: FxSubagentAction::parse(input.get("action")?.as_str()?)?,
        agent: text(input, "agent"),
        agents: strings(input, "agents"),
        message: text(input, "message"),
        instructions: text(input, "instructions"),
        report: text(input, "report"),
        model: text(input, "model"),
        effort: text(input, "effort"),
        profile: text(input, "profile"),
    })
}

fn question_array(value: &Value) -> Option<Cow<'_, [Value]>> {
    match value {
        Value::Array(entries) => Some(Cow::Borrowed(entries)),
        Value::String(text) => Some(Cow::Owned(garcon_js::json::from_str(text).ok()?)),
        _ => None,
    }
}

fn question_text(input: &Map<String, Value>, key: &str) -> Option<String> {
    Some(
        input
            .get(key)?
            .as_str()?
            .trim_matches([' ', '\t', '\r', '\n'])
            .to_owned(),
    )
}

fn questions(input: &Map<String, Value>) -> Option<Vec<AskUserQuestionPrompt>> {
    let entries = question_array(input.get("questions")?)?;
    let mut questions = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let question = entry.as_object()?;
        let prompt = question_text(question, "question")?;
        let id = format!("question-{}", index + 1);
        let choices = question_array(question.get("options")?)?;
        let mut options = Vec::with_capacity(choices.len());
        for (index, choice) in choices.iter().enumerate() {
            let choice = choice.as_object()?;
            options.push(AskUserQuestionOption {
                id: format!("{id}-option-{}", index + 1),
                label: question_text(choice, "label")?,
                description: question_text(choice, "description"),
                preview: None,
            });
        }
        questions.push(AskUserQuestionPrompt {
            id,
            prompt,
            options,
            header: None,
            allow_multiple: Some(false),
            allow_free_text: Some(true),
            allow_notes: None,
            is_secret: None,
        });
    }
    Some(questions)
}

pub(crate) enum ToolSurface {
    Transcript,
    Permission,
}

pub(crate) fn fx_tool_use(
    surface: ToolSurface,
    id: &str,
    update: &Map<String, Value>,
    timestamp: &str,
) -> ExecutorResult<Option<ToolUseChatMessage>> {
    let metadata = tool_metadata(update)?;
    if matches!(surface, ToolSurface::Transcript)
        && metadata
            .and_then(|metadata| metadata.get("internal"))
            .and_then(Value::as_bool)
            == Some(true)
    {
        return Ok(None);
    }
    if let Some(mcp) = metadata.and_then(|metadata| metadata.get("mcp")) {
        let mcp = mcp
            .as_object()
            .ok_or_else(|| invalid("fx MCP identity must be an object"))?;
        let server =
            text(mcp, "server").ok_or_else(|| invalid("fx MCP input requires string `server`"))?;
        let tool =
            text(mcp, "tool").ok_or_else(|| invalid("fx MCP input requires string `tool`"))?;
        return Ok(Some(ToolUseChatMessage::Mcp {
            timestamp: timestamp.to_owned(),
            tool_id: id.to_owned(),
            server,
            tool,
            input: normalize_tool_input(update.get("rawInput")),
        }));
    }
    let name = update
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| invalid("fx tool call requires a native name"))?;
    let tool = known_input(update)
        .and_then(|input| builtin_tool(name, id, input, timestamp))
        .unwrap_or_else(|| ToolUseChatMessage::External {
            timestamp: timestamp.to_owned(),
            tool_id: id.to_owned(),
            name: name.to_owned(),
            input: normalize_tool_input(update.get("rawInput")),
            namespace: OptionalNullable::some("fx".to_owned()),
        });
    Ok(Some(tool))
}

fn builtin_tool(
    name: &str,
    id: &str,
    input: &Map<String, Value>,
    timestamp: &str,
) -> Option<ToolUseChatMessage> {
    let timestamp = timestamp.to_owned();
    let tool_id = id.to_owned();
    let tool = match name {
        "shell" => shell(timestamp, tool_id, input)?,
        "read_file" => ToolUseChatMessage::Read {
            timestamp,
            tool_id,
            file_path: display_text(input, "path")?,
            offset: number(input, "start_line"),
            limit: number(input, "line_count"),
            end_line: None,
        },
        "glob_files" => ToolUseChatMessage::Glob {
            timestamp,
            tool_id,
            pattern: Some(display_text(input, "pattern")?),
            path: text(input, "path"),
        },
        "grep_files" => ToolUseChatMessage::Grep {
            timestamp,
            tool_id,
            pattern: Some(display_text(input, "pattern")?),
            path: text(input, "path"),
        },
        "edit_file" => ToolUseChatMessage::Edit {
            timestamp,
            tool_id,
            file_path: Some(display_text(input, "path")?),
            old_string: text(input, "old_string"),
            new_string: text(input, "new_string"),
            changes: None,
        },
        "write_file" => ToolUseChatMessage::Write {
            timestamp,
            tool_id,
            file_path: display_text(input, "path")?,
            content: text(input, "content"),
        },
        "web_fetch" => ToolUseChatMessage::WebFetch {
            timestamp,
            tool_id,
            url: display_text(input, "url")?,
            prompt: None,
        },
        "web_search" => ToolUseChatMessage::WebSearch {
            timestamp,
            tool_id,
            query: display_text(input, "query")?,
        },
        "ask_user_question" => ToolUseChatMessage::AskUserQuestion {
            timestamp,
            tool_id,
            title: None,
            questions: questions(input)?,
        },
        "monitor" => monitor(timestamp, tool_id, input)?,
        "subagent" => subagent(timestamp, tool_id, input)?,
        "vision" => ToolUseChatMessage::FxVision {
            timestamp,
            tool_id,
            image_ids: numbers(input, "image_ids"),
            paths: strings(input, "paths"),
            focus: display_text(input, "focus")?,
        },
        "install_skill" => ToolUseChatMessage::FxInstallSkill {
            timestamp,
            tool_id,
            source: display_text(input, "source")?,
            skill: text(input, "skill"),
        },
        _ => return None,
    };
    Some(tool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::chat_types::ChatMessage;
    use serde_json::json;

    const TS: &str = "2026-12-11T00:00:00.000Z";

    fn convert(name: &str, input: Value) -> ExecutorResult<Option<ChatMessage>> {
        convert_update(json!({"name": name, "rawInput": input}))
    }

    fn convert_update(update: Value) -> ExecutorResult<Option<ChatMessage>> {
        Ok(fx_tool_use(
            ToolSurface::Transcript,
            "call-1",
            update.as_object().unwrap(),
            TS,
        )?
        .map(ChatMessage::ToolUse))
    }

    fn tool(name: &str, input: Value) -> ToolUseChatMessage {
        let Some(ChatMessage::ToolUse(tool)) = convert(name, input).unwrap() else {
            panic!("expected a tool message");
        };
        tool
    }

    #[test]
    fn maps_canonical_filesystem_web_and_shell_calls() {
        assert_eq!(
            json!(tool(
                "shell",
                json!({"action":"run","command":"printf synthetic"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","command":"printf synthetic","type":"bash-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "shell",
                json!({"request":{"action":"run","command":"printf nested"}})
            )),
            json!({"timestamp":TS,"toolId":"call-1","command":"printf nested","type":"bash-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "read_file",
                json!({"path":"src/a.ts","start_line":4,"line_count":8})
            )),
            json!({"timestamp":TS,"toolId":"call-1","filePath":"src/a.ts","offset":4,"limit":8,"type":"read-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "glob_files",
                json!({"pattern":"**/*.ts","path":"src","mode":"count"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","pattern":"**/*.ts","path":"src","type":"glob-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "grep_files",
                json!({"pattern":"needle","path":"src","include":"*.ts"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","pattern":"needle","path":"src","type":"grep-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "edit_file",
                json!({"path":"src/a.ts","old_string":"before","new_string":"after"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","filePath":"src/a.ts","oldString":"before","newString":"after","type":"edit-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "write_file",
                json!({"path":"src/a.ts","content":"body"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","filePath":"src/a.ts","content":"body","type":"write-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "web_fetch",
                json!({"url":"https://example.invalid/spec"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","url":"https://example.invalid/spec","type":"web-fetch-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "web_search",
                json!({"query":"synthetic query","allowed_domains":["example.invalid"]})
            )),
            json!({"timestamp":TS,"toolId":"call-1","query":"synthetic query","type":"web-search-tool-use"})
        );
    }

    #[test]
    fn accepts_question_arrays_encoded_as_text_at_either_level() {
        let options = json!([{"label":"Yes"},{"label":"No"}]);
        let questions = json!([{"question":"Continue?", "options": options}]);
        let expected = json!(tool("ask_user_question", json!({"questions": questions})));
        let nested = json!([{"question":"Continue?", "options": options.to_string()}]);
        for value in [
            questions.to_string().into(),
            nested.clone(),
            nested.to_string().into(),
        ] {
            assert_eq!(
                json!(tool("ask_user_question", json!({"questions": value}))),
                expected
            );
        }
    }

    #[test]
    fn maps_questions_with_stable_ids_and_free_text_answers() {
        assert_eq!(
            json!(tool(
                "ask_user_question",
                json!({"questions":[{"question":"Continue?","options":[{"label":"Yes","description":"Proceed"},{"label":"No"}]}]})
            )),
            json!({"timestamp":TS,"toolId":"call-1","questions":[{
                "id":"question-1","prompt":"Continue?","options":[
                    {"id":"question-1-option-1","label":"Yes","description":"Proceed"},
                    {"id":"question-1-option-2","label":"No"}
                ],"allowMultiple":false,"allowFreeText":true
            }],"type":"ask-user-question-tool-use"})
        );
    }

    #[test]
    fn maps_shell_interaction_and_stop_to_the_explicit_variant() {
        assert_eq!(
            json!(tool(
                "shell",
                json!({"action":"interact","session_id":"shell-1","chars":"next\n","yield_time_ms":250})
            )),
            json!({"timestamp":TS,"toolId":"call-1","action":"interact","sessionId":"shell-1","chars":"next\n","yieldTimeMs":250,"type":"fx-shell-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "shell",
                json!({"request":{"action":"stop","session_id":"shell-1","force":true}})
            )),
            json!({"timestamp":TS,"toolId":"call-1","action":"stop","sessionId":"shell-1","force":true,"type":"fx-shell-tool-use"})
        );
    }

    #[test]
    fn maps_monitor_and_subagent_actions_without_task_approximation() {
        assert_eq!(
            json!(tool(
                "monitor",
                json!({"action":"start","command":"printf watch","label":"Synthetic watch"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","action":"start","command":"printf watch","label":"Synthetic watch","type":"fx-monitor-tool-use"})
        );
        assert_eq!(
            json!(tool("monitor", json!({"action":"stop","id":"monitor-1"}))),
            json!({"timestamp":TS,"toolId":"call-1","action":"stop","id":"monitor-1","type":"fx-monitor-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "subagent",
                json!({"request":{"action":"message","agent":"reviewer","message":"Inspect","instructions":"Stay focused","report":"every_turn","model":"synthetic-model","effort":"low","profile":"review"}})
            )),
            json!({"timestamp":TS,"toolId":"call-1","action":"message","agent":"reviewer","message":"Inspect","instructions":"Stay focused","report":"every_turn","model":"synthetic-model","effort":"low","profile":"review","type":"fx-subagent-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "subagent",
                json!({"action":"close","agents":["reviewer","tester"]})
            )),
            json!({"timestamp":TS,"toolId":"call-1","action":"close","agents":["reviewer","tester"],"type":"fx-subagent-tool-use"})
        );
    }

    #[test]
    fn maps_vision_sources_and_skill_installation() {
        assert_eq!(
            json!(tool(
                "vision",
                json!({"image_ids":[1,2],"focus":"Compare images"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","imageIds":[1,2],"focus":"Compare images","type":"fx-vision-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "vision",
                json!({"paths":["images/a.png"],"focus":"Read the chart"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","paths":["images/a.png"],"focus":"Read the chart","type":"fx-vision-tool-use"})
        );
        assert_eq!(
            json!(tool(
                "install_skill",
                json!({"source":"example/synthetic@skill","skill":"skill"})
            )),
            json!({"timestamp":TS,"toolId":"call-1","source":"example/synthetic@skill","skill":"skill","type":"fx-install-skill-tool-use"})
        );
    }

    #[test]
    fn uses_structured_mcp_identity_instead_of_native_name_or_title() {
        let message = convert_update(json!({
            "name":"read_file","title":"Misleading English title","rawInput":{"path":"resource"},
            "_meta":{"fx":{"toolCall":{"internal":false,"mcp":{"server":"docs","tool":"lookup"}}}}
        }))
        .unwrap()
        .unwrap();
        assert_eq!(
            json!(message),
            json!({"timestamp":TS,"toolId":"call-1","server":"docs","tool":"lookup","input":{"path":"resource"},"type":"mcp-tool-use"})
        );
    }

    #[test]
    fn hides_internal_bookkeeping_and_preserves_unknown_dynamic_tools_as_external() {
        for name in ["toolbox", "read_tool_result"] {
            assert_eq!(
                convert_update(
                    json!({"name":name,"rawInput":{},"_meta":{"fx":{"toolCall":{"internal":true}}}})
                )
                .unwrap(),
                None
            );
        }
        let message = convert("future_dynamic_tool", json!({"value":1}))
            .unwrap()
            .unwrap();
        assert_eq!(
            json!(message),
            json!({"timestamp":TS,"toolId":"call-1","name":"future_dynamic_tool","input":{"value":1},"namespace":"fx","type":"external-tool-use"})
        );
    }

    #[test]
    fn preserves_incomplete_tool_arguments_without_losing_the_call() {
        assert!(convert_update(json!({"rawInput":{}})).is_err());
        for update in [
            json!({"name":"shell","rawInput":null}),
            json!({"name":"shell","rawInput":[]}),
            json!({"name":"shell","rawInput":{"action":"unknown"}}),
            json!({"name":"shell","rawInput":{"request":{"action":"run","command":"true"},"command":"false"}}),
            json!({"name":"monitor","rawInput":{"action":"watch"}}),
            json!({"name":"subagent","rawInput":{"action":"spawn"}}),
            json!({"name":"read_file","rawInput":{"path": 42}}),
            json!({"name":"ask_user_question","rawInput":{"questions":{}}}),
        ] {
            assert!(
                matches!(
                    convert_update(update.clone()).unwrap(),
                    Some(ChatMessage::ToolUse(ToolUseChatMessage::External { name, .. })) if name == update["name"]
                ),
                "{update}"
            );
        }
        for (name, field) in [
            ("web_search", "query"),
            ("web_fetch", "url"),
            ("read_file", "filePath"),
            ("write_file", "filePath"),
            ("vision", "focus"),
            ("install_skill", "source"),
        ] {
            assert_eq!(json!(tool(name, json!({})))[field], "", "{name}");
        }
        assert!(matches!(
            convert_update(json!({"name":"web_search"})).unwrap(),
            Some(ChatMessage::ToolUse(ToolUseChatMessage::WebSearch { query, .. })) if query.is_empty()
        ));
        for name in ["shell", "monitor", "subagent", "ask_user_question"] {
            assert!(matches!(
                tool(name, json!({})),
                ToolUseChatMessage::External { .. }
            ));
        }
        assert!(
            convert_update(json!({"name":"custom","rawInput":{},"_meta":{"fx":{"toolCall":{"mcp":{"server":"docs"}}}}}))
                .is_err()
        );
    }

    #[test]
    fn emits_the_shared_wire_field_order() {
        let message = convert("install_skill", json!({"source":"synthetic"}))
            .unwrap()
            .unwrap();
        assert_eq!(
            garcon_js::json::to_string(&message).unwrap(),
            r#"{"timestamp":"2026-12-11T00:00:00.000Z","toolId":"call-1","source":"synthetic","type":"fx-install-skill-tool-use"}"#
        );
    }
}
