use super::*;
use garcon_contract::script_library::parse_library;
use ruff_python_ast::Stmt;

const PREAMBLES: [(&str, &str, &str); 8] = [
    (
        "garcon-captain",
        "cd0161e4-f5ab-4f2e-ab25-1db7347d742b",
        include_str!("../../../garcon-stores/src/preambles/garcon-captain.py"),
    ),
    (
        "garcon-agent",
        "f12a27a5-3ae9-455e-acfe-058123a61a5c",
        include_str!("../../../garcon-stores/src/preambles/garcon-agent.py"),
    ),
    (
        "garcon-task",
        "e553cc77-d8e1-4694-be4a-79b9eacb688e",
        include_str!("../../../garcon-stores/src/preambles/garcon-task.py"),
    ),
    (
        "garcon-message",
        "c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e",
        include_str!("../../../garcon-stores/src/preambles/garcon-message.py"),
    ),
    (
        "garcon-schedule",
        "0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41",
        include_str!("../../../garcon-stores/src/preambles/garcon-schedule.py"),
    ),
    (
        "garcon-ticket",
        "b8d27419-1996-4e4a-a339-598a0c5aae78",
        include_str!("../../../garcon-stores/src/preambles/garcon-ticket.py"),
    ),
    (
        "garcon-amp",
        "93741e2a-fc84-47c3-a3d6-7cb9851919ad",
        include_str!("../../../garcon-stores/src/preambles/garcon-amp.py"),
    ),
    (
        "garcon-manager",
        "02c4ff52-571d-437e-b0ce-9785b0f5918d",
        include_str!("../../../garcon-stores/src/preambles/garcon-manager.py"),
    ),
];

fn search_answer(
    request: &garcon_contract::workspace_reads::SearchTranscriptsRequest,
) -> ScriptCallResult {
    ScriptCallResult::SearchTranscripts(Box::new(
        serde_json::from_value(json!({
            "query":request.query,"mode":"page","snippetLimit":request.snippet_limit,
            "results":[{
                "chatId":CHAT,"transcriptViewId":"synthetic-view","score":2,
                "matchedMessageCount":1,"snippets":[{"ordinal":4,"role":"assistant","timestamp":null,"text":"Synthetic hit"}]
            }],
            "page":{"offset":request.offset,"limit":request.limit,"total":1,"hasMore":false,"nextOffset":null},
            "index":{"indexedChatCount":1,"pendingChatCount":0,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0},
            "removedStaleResultCount":0
        }))
        .unwrap(),
    ))
}

fn read_answer(request: &garcon_contract::workspace_reads::ReadChatRequest) -> ScriptCallResult {
    ScriptCallResult::ReadChat(
        serde_json::from_value(json!({
            "chatId":request.chat_id,"transcriptViewId":request.transcript_view_id.as_deref().unwrap_or("synthetic-view"),
            "messages":[{"ordinal":request.ordinal,"message":{
                "type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic answer"
            }}],
            "truncated":false
        }))
        .unwrap(),
    )
}

fn run_example(
    source: &str,
    library: garcon_contract::script_library::ScriptLibrary,
    host: impl FnMut(&ScriptCall) -> ScriptCallResult,
) -> ScriptReturn {
    run_example_with(source, library, &mut ScriptObject::new(), host)
}

fn run_example_with(
    source: &str,
    library: garcon_contract::script_library::ScriptLibrary,
    state: &mut ScriptObject,
    mut host: impl FnMut(&ScriptCall) -> ScriptCallResult,
) -> ScriptReturn {
    let mut request = ScriptStepRequest {
        version: SCRIPT_VERSION,
        libraries: vec![library],
        source: source.to_owned(),
        profile: ScriptProfile::Interactive {
            chat_data: Some(state.clone()),
            args: None,
        },
        answers: Vec::new(),
    };
    let interrupt = Interrupt::new();
    let mut calls = 0;
    loop {
        let reply = step(&request, &interrupt);
        match reply {
            ScriptStepReply::Need { index, call, .. } => {
                assert_eq!(index as usize, request.answers.len(), "{source}");
                assert!(call.is_valid(), "{source}: {call:?}");
                let answer = host(&call);
                request.answers.push(ScriptAnswer {
                    index,
                    call_digest: call.digest().unwrap(),
                    outcome: ScriptOutcome::Success(answer),
                });
                calls += 1;
                assert!(calls <= 16, "{source}");
            }
            ScriptStepReply::Done { result, chat_data } => {
                assert!(calls > 0, "{source}");
                *state = chat_data.unwrap();
                return result;
            }
            other => panic!("{source}: {other:?}"),
        }
    }
}

const BLOCK_GUIDANCE: &str = "To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use only one block per message, at most 25 blocks until the next user message. It is a small Python: no print, f-strings, try or imports, so return what you want to see.";

#[test]
fn every_shipped_guidance_teaches_block_placement_and_preserves_literal_examples() {
    use garcon_contract::{
        preambles::render_preamble_content,
        template_tokens::{RuntimeTemplateValues, TEMPLATE_VALIDATION_VALUES},
    };
    let values = RuntimeTemplateValues {
        chat_id: CHAT,
        ..TEMPLATE_VALIDATION_VALUES
    };
    for (name, _, source) in PREAMBLES {
        let parsed = parse_library(source).unwrap();
        for group in parsed.groups.values() {
            if name != "garcon-amp" || !group.exports.is_empty() {
                assert!(group.guidance.contains(BLOCK_GUIDANCE), "{name}");
            }
            if name == "garcon-schedule" {
                assert_eq!(group.guidance.matches("{{").count(), 1);
                assert!(group.guidance.contains(r"\{{chat_id}}"));
            } else if name == "garcon-captain" {
                assert!(group.guidance.contains("{{chat_id}}"));
                assert!(group.guidance.contains("{{current_date}}"));
            } else {
                assert!(!group.guidance.contains("{{"), "{name}");
            }
            let rendered = render_preamble_content(&group.guidance, &values).unwrap();
            if name == "garcon-schedule" {
                assert!(rendered.contains("{{chat_id}} expands to this chat's ID"));
            }
            let without_literal_example = if name == "garcon-schedule" {
                rendered.replace("{{chat_id}}", "")
            } else {
                rendered
            };
            assert!(!without_literal_example.contains("{{"), "{name}");
        }
    }
}

#[test]
fn every_shipped_guidance_example_executes_with_the_real_parser_and_calls() {
    let mut examples = 0;
    for (name, id, source) in PREAMBLES {
        let parsed = parse_library(source).unwrap();
        for (group_name, group) in &parsed.groups {
            let library = parsed.select(id, group_name).unwrap();
            let group_examples: Vec<_> = group
                .guidance
                .split("~~~python\n")
                .skip(1)
                .map(|fence| {
                    fence
                        .split_once("\n~~~")
                        .unwrap_or_else(|| panic!("unclosed example in {name}"))
                        .0
                })
                .collect();
            if group_name == "default" {
                assert!(!group_examples.is_empty(), "{name} has no example");
            }
            let mut state = ScriptObject::new();
            let mut children = Vec::new();
            for example in group_examples {
                let result = run_example_with(
                    &example.replace("<chat-id>", CHAT),
                    library.clone(),
                    &mut state,
                    |call| team_answer(call, &mut children),
                );
                assert!(
                    !json!(result).to_string().contains("\"error\""),
                    "{example}: {result:?}"
                );
                examples += 1;
            }
        }
    }
    assert_eq!(examples, 19);
}

fn team_answer(call: &ScriptCall, children: &mut Vec<Value>) -> ScriptCallResult {
    match call {
        ScriptCall::StartChildChat(start) => {
            let chat_id = format!("17000000000000{:02}", children.len());
            children.push(json!({
                "chat_id":chat_id,"ref":start.reference,"title":start.title,"phase":"running",
                "executor_id":"local","agent_id":"codex","project_path":"/synthetic",
                "tags":[],"pinned":false,"unread":false,"archived":false
            }));
            ScriptCallResult::StartChildChat(garcon_contract::script::ScriptChatTurn {
                chat_id: chat_id.parse().unwrap(),
                turn_id: "synthetic-turn".into(),
                delivery: None,
            })
        }
        ScriptCall::ListChildChats { .. } => serde_json::from_value(json!({
            "kind":"list_child_chats","items":children,"total":children.len()
        }))
        .unwrap(),
        ScriptCall::ChatStatus(_) => {
            let mut status = json!(fake_host(call).0);
            status["chat_id"] = json!(call)["chat_id"].clone();
            serde_json::from_value(status).unwrap()
        }
        _ => example_answer(call),
    }
}

fn example_answer(call: &ScriptCall) -> ScriptCallResult {
    match call {
        ScriptCall::SearchTranscripts(search) => search_answer(search),
        ScriptCall::ReadChat(read) if read.ordinal.is_some() => read_answer(read),
        ScriptCall::SetPreambleData { .. } => ScriptCallResult::PreambleData {},
        _ => fake_host(call).0,
    }
}

fn ticket_methods(body: &[Stmt]) -> &[Stmt] {
    body.iter()
        .find_map(|stmt| match stmt {
            Stmt::ClassDef(class) if class.name.as_str() == "_Tickets" => {
                Some(class.body.as_slice())
            }
            _ => None,
        })
        .unwrap()
}

fn check_call(line: &str, body: &[Stmt]) {
    let (name, args) = line.strip_suffix(')').unwrap().split_once('(').unwrap();
    let (name, body) = match name.strip_prefix("tickets.") {
        Some(method) => (method, ticket_methods(body)),
        None => (name, body),
    };
    let args: Vec<_> = args.split(", ").collect();
    let positional = args.partition_point(|arg| !arg.ends_with('='));
    let mut found = false;
    let mut keywords = std::collections::BTreeSet::new();
    for statement in body {
        if let Stmt::FunctionDef(def) = statement
            && def.name.as_str() == name
        {
            found = true;
            let names: Vec<_> = def
                .parameters
                .args
                .iter()
                .map(|arg| arg.parameter.name.as_str())
                .filter(|name| *name != "self")
                .collect();
            assert_eq!(names, args[..positional], "{line}");
            keywords.extend(
                def.parameters
                    .kwonlyargs
                    .iter()
                    .map(|arg| arg.parameter.name.as_str()),
            );
        }
    }
    assert!(found, "{line}");
    for arg in &args[positional..] {
        assert!(
            keywords.remove(arg.strip_suffix('=').unwrap()),
            "{line}: {arg}"
        );
    }
    assert!(keywords.is_empty(), "{line}: {keywords:?}");
}

#[test]
fn small_guide_calls_match_the_editor_stub() {
    let stub = ruff_python_parser::parse_module(include_str!("../../../../docs/garcon_script.pyi"))
        .unwrap();
    for (name, _, source) in PREAMBLES {
        if ["garcon-captain", "garcon-manager"].contains(&name) {
            continue;
        }
        let parsed = parse_library(source).unwrap();
        let guidance = &parsed.groups["default"].guidance;
        let (_, calls) = guidance
            .split_once("## Calls\n\n")
            .unwrap_or_else(|| panic!("{name}"));
        let (calls, _) = calls.split_once("\n\n").unwrap();
        assert!(!calls.is_empty());
        for line in calls.lines() {
            check_call(line, &stub.syntax().body);
        }
    }
}

#[test]
fn captain_forwards_discovery_and_search_options_and_keeps_a_wide_first_match() {
    let (_, id, source) = PREAMBLES[0];
    let library = parse_library(source)
        .unwrap()
        .select(id, "default")
        .unwrap();
    let block = r#"catalog(executor_id="local")
find()
search("sample",role="assistant",snippet_limit=7)
return models("codex","vendor",executor_id="local")"#;
    let result = run_example(block, library, |call| {
        match call {
            ScriptCall::ListAgents(args) => assert_eq!(args.executor_id.as_deref(), Some("local")),
            ScriptCall::ListChats(args) => {
                assert!(args.filter.as_deref().unwrap_or_default().is_empty())
            }
            ScriptCall::ListModels(args) => {
                assert_eq!(args.executor_id.as_deref(), Some("local"));
                return ScriptCallResult::ListModels(serde_json::from_value(json!({
                    "executor_id":"local","items":[{"model":"sample","label":"x".repeat(22000),"provider_id":"vendor"},
                    {"model":"second","label":"second","provider_id":"vendor"}],"total":2
                })).unwrap());
            }
            ScriptCall::SearchTranscripts(args) => {
                assert_eq!(args.snippet_limit, 7);
                assert_eq!(
                    args.role,
                    Some(garcon_contract::chat_search::ChatSearchRole::Assistant)
                );
            }
            _ => {}
        }
        example_answer(call)
    });
    let ScriptReturn::Value(data) = result else {
        panic!("{result:?}")
    };
    assert_eq!(json!(data)["items"][0]["model"], "sample");
    assert_eq!(json!(data)["next_offset"], 1);
}

#[test]
fn captain_search_example_returns_limits_without_a_usable_snippet() {
    let (_, id, source) = PREAMBLES[0];
    let parsed = parse_library(source).unwrap();
    let library = parsed.select(id, "default").unwrap();
    let example = parsed.groups["default"]
        .guidance
        .split_once("~~~python\n")
        .unwrap()
        .1
        .split_once("\n~~~")
        .unwrap()
        .0;
    for empty_page in [true, false] {
        let result = run_example(example, library.clone(), |call| {
            let ScriptCall::SearchTranscripts(request) = call else {
                panic!("{call:?}")
            };
            let ScriptCallResult::SearchTranscripts(mut page) = search_answer(request) else {
                unreachable!()
            };
            page.index.pending_chat_count = 2;
            if empty_page {
                page.results.clear();
                page.page.total = 0;
            } else {
                page.results[0].snippets.clear();
            }
            ScriptCallResult::SearchTranscripts(page)
        });
        let ScriptReturn::Value(data) = result else {
            panic!("{result:?}")
        };
        assert_eq!(json!(data), json!(["2 chats are still being indexed"]));
    }
}

#[test]
fn captain_catalog_lists_preambles_only_without_an_executor() {
    let (_, id, source) = PREAMBLES[0];
    let library = parse_library(source)
        .unwrap()
        .select(id, "default")
        .unwrap();
    let result = run_example(
        r#"return [catalog(), catalog(executor_id="local")]"#,
        library,
        example_answer,
    );
    let ScriptReturn::Value(data) = result else {
        panic!("{result:?}")
    };
    assert!(json!(data)[0]["preambles"].is_array());
    assert!(json!(data)[1].get("preambles").is_none());
}

#[test]
fn captain_find_counts_tags_when_splitting_pages() {
    let (_, id, source) = PREAMBLES[0];
    let library = parse_library(source)
        .unwrap()
        .select(id, "default")
        .unwrap();
    let tags: Vec<_> = (0..12)
        .map(|i| format!("tag-{i}-{}", "\u{1f600}".repeat(44)))
        .collect();
    let items: Vec<_> = (0..18)
        .map(|i| {
            json!({
                "chat_id":format!("17000000000000{i:02}"),"executor_id":"local","title":"\u{1f600}".repeat(120),
                "agent_id":"codex","project_path":"/work","tags":tags,"pinned":false,"unread":false,
                "archived":false,"phase":"idle"
            })
        })
        .collect();
    let result = run_example("return find()", library, |_| {
        workspace_answer(
            ScriptCallResult::ListChats,
            json!({"items":items,"total":18}),
        )
        .0
    });
    let ScriptReturn::Value(data) = result else {
        panic!("{result:?}")
    };
    let data = json!(data);
    let count = data["items"].as_array().unwrap().len();
    assert!((1..18).contains(&count));
    assert!(serde_json::to_vec(&data).unwrap().len() <= 43000);
    assert_eq!(data["next_offset"], count);
}
