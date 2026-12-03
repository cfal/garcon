//! Ports `server/legacy/server-agents/factory/src/agents/factory/tool-use-converter.ts`.

use garcon_agents_common::shared::normalize_util::{normalize_todo_items, normalize_tool_input};
use garcon_contract::{
    chat_message_coercion::as_optional_changes,
    chat_plan::{TodoItem, TodoStatus},
    chat_types::ToolUseChatMessage as Row,
};
use garcon_js::{
    Number,
    json::{Opaque, as_number},
    string_to_number, trim, trim_start,
};
use serde_json::Value;

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn number(value: &Value) -> Option<Number> {
    let value = as_number(value).or_else(|| value.as_str().map(string_to_number))?;
    value.is_finite().then_some(Number(value))
}

fn first<'a>(input: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter()
        .find_map(|key| input.get(*key).filter(|value| !value.is_null()))
        .unwrap_or(&Value::Null)
}

fn canonicalize(name: &str) -> String {
    trim(name)
        .to_lowercase()
        .chars()
        .filter(|character| {
            !matches!(character, '_' | '-') && !trim(character.encode_utf8(&mut [0; 4])).is_empty()
        })
        .collect()
}

fn parse_todo_string(raw: &str) -> Option<Vec<TodoItem>> {
    let todos: Vec<_> = raw
        .split('\n')
        .filter_map(|raw| {
            let line = trim(raw);
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            let line = if digits > 0 {
                line[digits..].strip_prefix('.').map_or(line, trim_start)
            } else {
                line
            };
            let (status, content) = line.strip_prefix('[')?.split_once(']')?;
            let status = match status {
                "pending" => TodoStatus::Pending,
                "in_progress" => TodoStatus::InProgress,
                "completed" => TodoStatus::Completed,
                _ => return None,
            };
            let text = trim_start(content);
            (text.len() < content.len()
                && !text.is_empty()
                && !text.contains(['\r', '\u{2028}', '\u{2029}']))
            .then(|| TodoItem {
                status,
                content: text.to_owned(),
            })
        })
        .collect();
    (!todos.is_empty()).then_some(todos)
}

fn normalize_factory_todos(input: &Value) -> Option<Vec<TodoItem>> {
    normalize_todo_items(first(input, &["todos", "items"]))
        .or_else(|| input["todos"].as_str().and_then(parse_todo_string))
}

pub fn convert_factory_tool_use(timestamp: &str, part: &Value) -> Row {
    let raw_name = ["toolName", "name", "toolId"]
        .into_iter()
        .find_map(|key| part[key].as_str())
        .unwrap_or("Unknown");
    let tool_id = part["id"].as_str().unwrap_or_default().to_owned();
    let timestamp = timestamp.to_owned();
    let raw = first(part, &["parameters", "input"]);
    let input = raw.as_object().map_or(&Value::Null, |_| raw);
    let field = |keys: &[&str]| string(first(input, keys));
    let path = || field(&["file_path", "filePath", "path"]);
    let old = || field(&["old_string", "oldString", "old_str"]);
    let new = || field(&["new_string", "newString", "new_str"]);
    let unknown = || Row::Unknown {
        timestamp: timestamp.clone(),
        tool_id: tool_id.clone(),
        raw_name: raw_name.to_owned(),
        input: normalize_tool_input(Some(&Opaque::from_value(raw.clone()))),
    };
    match canonicalize(raw_name).as_str() {
        "execute" | "bash" | "executecli" => {
            let Some(command) = field(&["command", "cmd"]) else {
                return unknown();
            };
            Row::Bash {
                timestamp,
                tool_id,
                command,
                description: string(&input["description"]),
            }
        }
        "read" => {
            let Some(file_path) = path() else {
                return unknown();
            };
            Row::Read {
                timestamp,
                tool_id,
                file_path,
                offset: number(first(input, &["offset", "start_line", "startLine"])),
                limit: number(first(input, &["limit", "num_lines", "numLines"])),
                end_line: number(first(input, &["end_line", "endLine"])),
            }
        }
        "ls" | "listdirectory" => Row::List {
            timestamp,
            tool_id,
            path: string(&input["path"]),
        },
        "edit" => Row::Edit {
            timestamp,
            tool_id,
            file_path: path(),
            old_string: old(),
            new_string: new(),
            changes: as_optional_changes(&input["changes"]),
        },
        "applypatch" => Row::ApplyPatch {
            timestamp,
            tool_id,
            file_path: path(),
            old_string: old(),
            new_string: new(),
            patch: None,
        },
        "grep" => Row::Grep {
            timestamp,
            tool_id,
            pattern: string(&input["pattern"]),
            path: string(&input["path"]),
        },
        "glob" => Row::Glob {
            timestamp,
            tool_id,
            pattern: string(&input["pattern"]),
            path: string(&input["path"]),
        },
        "create" => {
            let Some(file_path) = path() else {
                return unknown();
            };
            Row::Write {
                timestamp,
                tool_id,
                file_path,
                content: string(&input["content"]),
            }
        }
        "websearch" => {
            let Some(query) = string(&input["query"]) else {
                return unknown();
            };
            Row::WebSearch {
                timestamp,
                tool_id,
                query,
            }
        }
        "fetchurl" | "webfetch" => {
            let Some(url) = string(&input["url"]) else {
                return unknown();
            };
            Row::WebFetch {
                timestamp,
                tool_id,
                url,
                prompt: field(&["prompt", "objective"]),
            }
        }
        "todowrite" => Row::TodoWrite {
            timestamp,
            tool_id,
            todos: normalize_factory_todos(input),
        },
        "task" => Row::Task {
            timestamp,
            tool_id,
            subagent_type: field(&["subagent_type", "subagentType"]),
            description: string(&input["description"]),
            prompt: string(&input["prompt"]),
            model: string(&input["model"]),
            resume: string(&input["resume"]),
        },
        _ => unknown(),
    }
}
