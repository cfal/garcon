//! Ports `server-agents/amp/src/agents/amp/tool-use-converter.ts` (TypeScript reference).

use garcon_agents_common::shared::{
    normalize_util::normalize_tool_input, tool_use_helpers::canonicalize_tool_name,
};
use garcon_contract::chat_types::ToolUseChatMessage as Row;
use garcon_js::trim;
use serde_json::Value;

pub fn is_amp_housekeeping_tool_use(part: &Value) -> bool {
    part["name"]
        .as_str()
        .is_some_and(|name| canonicalize_tool_name(name) == "shellcommandstatus")
}

pub fn convert_amp_tool_use(timestamp: &str, part: &Value) -> Row {
    let raw_name = part["name"].as_str().unwrap_or("Unknown");
    let tool_id = part["id"].as_str().unwrap_or_default().to_owned();
    let timestamp = timestamp.to_owned();
    let raw = &part["input"];
    let input = if raw.is_object() { raw } else { &Value::Null };
    let field = |key: &str| input[key].as_str().map(str::to_owned);
    let first = |keys: &[&str]| keys.iter().find_map(|key| field(key));
    let path = || first(&["path", "file_path", "filePath"]);
    let unknown = || Row::Unknown {
        timestamp: timestamp.clone(),
        tool_id: tool_id.clone(),
        raw_name: raw_name.to_owned(),
        input: normalize_tool_input(Some(raw)),
    };
    match canonicalize_tool_name(raw_name).as_str() {
        "bash" | "shellcommand" => {
            let Some(command) = first(&["cmd", "command"]) else {
                return unknown();
            };
            Row::Bash {
                timestamp,
                tool_id,
                command,
                description: field("description"),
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
                offset: None,
                limit: None,
                end_line: None,
            }
        }
        "grep" => Row::Grep {
            timestamp,
            tool_id,
            pattern: field("pattern"),
            path: path(),
        },
        "glob" => Row::Glob {
            timestamp,
            tool_id,
            pattern: first(&["filePattern", "pattern"]),
            path: path(),
        },
        "editfile" => Row::Edit {
            timestamp,
            tool_id,
            file_path: path(),
            old_string: first(&["old_str", "old_string", "oldString"]),
            new_string: first(&["new_str", "new_string", "newString"]),
            changes: None,
        },
        "createfile" => {
            let Some(file_path) = path() else {
                return unknown();
            };
            Row::Write {
                timestamp,
                tool_id,
                file_path,
                content: field("content"),
            }
        }
        "websearch" => {
            let query = field("objective")
                .filter(|query| !query.is_empty())
                .or_else(|| {
                    input["search_queries"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .find(|query| !trim(query).is_empty())
                        .map(str::to_owned)
                });
            let Some(query) = query else {
                return unknown();
            };
            Row::WebSearch {
                timestamp,
                tool_id,
                query,
            }
        }
        "readwebpage" => {
            let Some(url) = field("url") else {
                return unknown();
            };
            Row::WebFetch {
                timestamp,
                tool_id,
                url,
                prompt: field("objective"),
            }
        }
        "finder" => Row::AmpFinder {
            timestamp,
            tool_id,
            query: first(&["query", "objective"]),
        },
        "oracle" => {
            let files = input["files"].as_array().and_then(|items| {
                let items: Vec<_> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|item| !trim(item).is_empty())
                    .map(str::to_owned)
                    .collect();
                (!items.is_empty()).then_some(items)
            });
            Row::AmpOracle {
                timestamp,
                tool_id,
                task: field("task"),
                context: field("context"),
                files,
            }
        }
        "librarian" => Row::AmpLibrarian {
            timestamp,
            tool_id,
            query: field("query"),
            context: field("context"),
        },
        "skill" => Row::AmpSkill {
            timestamp,
            tool_id,
            name: field("name"),
        },
        "mermaid" => Row::AmpMermaid { timestamp, tool_id },
        "handoff" => Row::AmpHandoff {
            timestamp,
            tool_id,
            goal: field("goal"),
        },
        "lookat" => Row::AmpLookAt {
            timestamp,
            tool_id,
            path: field("path"),
            objective: field("objective"),
        },
        "findthread" => Row::AmpFindThread {
            timestamp,
            tool_id,
            query: field("query"),
        },
        "readthread" => Row::AmpReadThread {
            timestamp,
            tool_id,
            thread_id: first(&["threadID", "threadId"]),
            goal: field("goal"),
        },
        "tasklist" => Row::AmpTaskList {
            timestamp,
            tool_id,
            action: field("action"),
            task_id: first(&["taskID", "taskId"]),
            title: field("title"),
            status: field("status"),
        },
        _ => unknown(),
    }
}
