use super::*;
use garcon_contract::script_library::parse_library;

const PREAMBLES: [(&str, &str, &str); 7] = [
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
        "garcon-manager",
        "02c4ff52-571d-437e-b0ce-9785b0f5918d",
        include_str!("../../../garcon-stores/src/preambles/garcon-manager.py"),
    ),
];

fn search_answer(request: &garcon_contract::workspace_reads::SearchTranscriptsRequest) -> ScriptCallResult {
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
            "chatId":request.chat_id,"transcriptViewId":request.transcript_view_id,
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
    chat_data: ScriptObject,
    children: &mut Vec<Value>,
) -> ScriptObject {
    let mut request = ScriptStepRequest {
        version: SCRIPT_VERSION,
        libraries: vec![library],
        source: source.to_owned(),
        profile: ScriptProfile::Interactive {
            chat_data: Some(chat_data),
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
                let answer = match &call {
                    ScriptCall::SearchTranscripts(search) => search_answer(search),
                    ScriptCall::ReadChat(read) if read.ordinal.is_some() => read_answer(read),
                    ScriptCall::StartChildChat(start) => {
                        let chat_id = format!("17000000000000{index:02}");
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
                        let mut status = json!(fake_host(&call).0);
                        status["chat_id"] = json!(call)["chat_id"].clone();
                        serde_json::from_value(status).unwrap()
                    }
                    _ => fake_host(&call).0,
                };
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
                assert!(
                    !json!(result).to_string().contains("\"error\""),
                    "{source}: {result:?}"
                );
                return chat_data.unwrap();
            }
            other => panic!("{source}: {other:?}"),
        }
    }
}

const BLOCK_GUIDANCE: &str = "To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use only one block per message, at most 25 blocks until the next user message.";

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
            assert!(group.guidance.contains(BLOCK_GUIDANCE), "{name}");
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
            assert!(!group_examples.is_empty(), "{name} has no example");
            let mut chat_data = ScriptObject::new();
            let mut children = Vec::new();
            for example in group_examples {
                chat_data = run_example(example, library.clone(), chat_data, &mut children);
                examples += 1;
            }
        }
    }
    assert_eq!(examples, 14);
}
