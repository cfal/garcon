use super::*;
use garcon_contract::script::{SCRIPT_MAX_CALLS, ScriptFunction};
use garcon_contract::script_library::parse_library;

const ID: &str = "11111111-1111-4111-8111-111111111111";

fn preambles() -> std::collections::BTreeMap<String, garcon_contract::script_library::Library> {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../garcon-stores/src/preambles");
    let mut libraries = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        if name.starts_with("garcon-") && path.extension().is_some_and(|ext| ext == "py") {
            let source = std::fs::read_to_string(&path).unwrap();
            libraries.insert(name.to_owned(), parse_library(&source).unwrap());
        }
    }
    for name in [
        "captain", "agent", "task", "ticket", "schedule", "message", "amp", "manager", "workflow",
        "snippets",
    ] {
        assert!(libraries.contains_key(&format!("garcon-{name}")), "{name}");
    }
    libraries
}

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
    state: &mut ScriptObject,
    mut host: impl FnMut(&ScriptCall) -> ScriptCallResult,
) -> ScriptReturn {
    let message = AssistantMessage {
        timestamp: String::new(),
        content: format!("<garcon-script>\n{source}\n</garcon-script>"),
        questions: None,
    };
    let extracted = extract_script(&message).unwrap();
    let source = extracted.source.unwrap();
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
                assert!(request.answers.len() <= SCRIPT_MAX_CALLS, "{source}");
            }
            ScriptStepReply::Done { result, chat_data } => {
                assert!(
                    !request.answers.is_empty()
                        || result
                            == ScriptReturn::Value(ScriptValue::String("Review login".into())),
                    "{source}"
                );
                *state = chat_data.unwrap();
                return result;
            }
            other => panic!("{source}: {other:?}"),
        }
    }
}

const BLOCK_GUIDANCE: &str = "End the message with one <garcon-script> block after tools, tags on separate lines outside fences. Providers may shorten text before a tool call. Wait for the result before another block. Up to 64 calls and 64 KiB per block, 25 blocks per input. No print, f-strings, try or imports. Use raw triple quotes to keep backslashes. Without return the result is empty. Calls still run. Messages alone stay silent. A bare return stays silent.";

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
    for (name, parsed) in preambles() {
        for (role, group) in &parsed.groups {
            if matches!(
                (name.as_str(), role.as_str()),
                ("garcon-manager", "member") | ("garcon-amp", "reporter")
            ) {
                assert!(
                    group
                        .guidance
                        .contains("Wait for the result before another block.")
                );
            } else if name != "garcon-amp"
                || !matches!(role.as_str(), "oracle" | "finder" | "librarian")
            {
                assert!(group.guidance.contains(BLOCK_GUIDANCE), "{name}");
            }
            let mut rendered = render_preamble_content(&group.guidance, &values).unwrap();
            match name.as_str() {
                "garcon-message" => {
                    assert!(!rendered.contains("return send_message"));
                    assert!(rendered.contains("chat_id()"));
                }
                "garcon-snippets" => {
                    assert!(!rendered.contains(r"\{{"), "{name}");
                    for variable in [
                        "arguments",
                        "project_path",
                        "chat_id",
                        "current_date",
                        "current_date_local",
                    ] {
                        let token = format!("{{{{{variable}}}}}");
                        assert!(rendered.contains(&token));
                        rendered = rendered.replace(&token, "");
                    }
                }
                "garcon-schedule" => {
                    assert_eq!(group.guidance.matches("{{").count(), 1);
                    assert!(group.guidance.contains(r"\{{chat_id}}"));
                    assert!(rendered.contains("{{chat_id}} expands to this chat's ID"));
                    rendered = rendered.replace("{{chat_id}}", "");
                }
                "garcon-captain" => {
                    assert!(group.guidance.contains("{{chat_id}}"));
                    assert!(group.guidance.contains("{{current_date}}"));
                }
                _ => assert!(!group.guidance.contains("{{"), "{name}"),
            }
            assert!(!rendered.contains("{{"), "{name}");
        }
    }
}

#[test]
fn every_shipped_guidance_example_executes_with_the_real_parser_and_calls() {
    let mut examples = 0;
    for (name, parsed) in preambles() {
        for (group_name, group) in &parsed.groups {
            let library = parsed.select(ID, group_name).unwrap();
            let group_examples: Vec<_> = python_examples(&group.guidance).collect();
            if group_name == "default" {
                assert!(!group_examples.is_empty(), "{name} has no example");
            }
            let mut state = ScriptObject::new();
            let mut children = Vec::new();
            let mut saved = None;
            for example in group_examples {
                let result = run_example(
                    &example.replace("<chat-id>", CHAT),
                    library.clone(),
                    &mut state,
                    |call| {
                        let mut answer = team_answer(call, &mut children);
                        if let ScriptCall::CreateScriptSnippet { source, .. } = call {
                            saved = Some(source.clone());
                        }
                        if let ScriptCallResult::GetSnippet { entry } = &mut answer {
                            entry.kind = garcon_contract::script_permissions::SnippetKind::Script;
                            entry.content = saved.clone().unwrap();
                        }
                        answer
                    },
                );
                assert!(
                    !json!(result).to_string().contains("\"error\""),
                    "{example}: {result:?}"
                );
                if name == "garcon-manager" && group_name == "member" {
                    assert_eq!(result, ScriptReturn::Silent);
                }
                examples += 1;
            }
        }
    }
    assert!(examples >= 16);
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
            ScriptCallResult::StartChildChat(garcon_contract::script::ScriptChatReceipt {
                chat_id: chat_id.parse().unwrap(),
                delivery: None,
            })
        }
        ScriptCall::ListChildChats { .. } => serde_json::from_value(json!({
            "kind":"list_child_chats","items":children,"total":children.len()
        }))
        .unwrap(),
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

fn check_call(line: &str) {
    let (name, args) = line.strip_suffix(')').unwrap().split_once('(').unwrap();
    let function = ScriptFunction::from_qualified_name(name).unwrap_or_else(|| panic!("{line}"));
    let args: Vec<_> = args.split(", ").collect();
    let positional = args.partition_point(|arg| !arg.ends_with('='));
    assert_eq!(
        &args[..positional],
        function.positional_parameters(),
        "{line}"
    );
    let mut keywords: std::collections::BTreeSet<_> = function
        .optional_parameters()
        .iter()
        .chain(function.required_parameters())
        .copied()
        .collect();
    for arg in &args[..positional] {
        keywords.remove(arg);
    }
    for arg in &args[positional..] {
        assert!(
            keywords.remove(arg.strip_suffix('=').unwrap()),
            "{line}: {arg}"
        );
    }
    assert!(keywords.is_empty(), "{line}: {keywords:?}");
}

#[test]
fn small_guide_calls_match_the_script_contract() {
    for (name, parsed) in preambles() {
        if ["garcon-captain", "garcon-manager"].contains(&name.as_str()) {
            continue;
        }
        let guidance = &parsed.groups["default"].guidance;
        let (_, calls) = guidance
            .split_once("## Calls\n\n")
            .unwrap_or_else(|| panic!("{name}"));
        let (calls, _) = calls.split_once("\n\n").unwrap();
        assert!(!calls.is_empty());
        for line in calls.lines() {
            check_call(line);
        }
    }
}

fn captain(block: &str, host: impl FnMut(&ScriptCall) -> ScriptCallResult) -> serde_json::Value {
    let library = preambles()["garcon-captain"].select(ID, "default").unwrap();
    let result = run_example(block, library, &mut ScriptObject::new(), host);
    let ScriptReturn::Value(data) = result else {
        panic!("{result:?}")
    };
    json!(data)
}

#[test]
fn captain_forwards_discovery_and_search_options_and_keeps_a_wide_first_match() {
    let block = r#"find()
search("sample",role="assistant",snippet_limit=7)
return models("codex","vendor",executor_id="local")"#;
    let data = captain(block, |call| {
        match call {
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
    assert_eq!(data["items"][0]["model"], "sample");
    assert_eq!(data["next_offset"], 1);
}

#[test]
fn captain_search_example_returns_limits_without_a_usable_snippet() {
    let parsed = &preambles()["garcon-captain"];
    let example = python_examples(&parsed.groups["default"].guidance)
        .next()
        .unwrap();
    for empty_page in [true, false] {
        let data = captain(example, |call| {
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
        assert_eq!(data, json!(["2 chats are still being indexed"]));
    }
}

#[test]
fn captain_catalog_lists_preambles_with_or_without_an_executor() {
    let mut executors = Vec::new();
    let data = captain(
        r#"return [catalog(), catalog(executor_id="local")]"#,
        |call| {
            if let ScriptCall::ListAgents(args) = call {
                executors.push(args.executor_id.clone());
            }
            example_answer(call)
        },
    );
    assert_eq!(executors, [None, Some("local".into())]);
    assert!(data[0]["preambles"].is_array());
    assert!(data[1]["preambles"].is_array());
}

#[test]
fn captain_find_counts_tags_when_splitting_pages() {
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
    let data = captain("return find()", |_| {
        workspace_answer(
            ScriptCallResult::ListChats,
            json!({"items":items,"total":18}),
        )
        .0
    });
    let count = data["items"].as_array().unwrap().len();
    assert!((1..18).contains(&count));
    assert!(serde_json::to_vec(&data).unwrap().len() <= 43000);
    assert_eq!(data["next_offset"], count);
}
