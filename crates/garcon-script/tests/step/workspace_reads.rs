use super::{assert_failed, request, step};
use garcon_contract::{
    chat_search::ChatSearchSort,
    script::{
        ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode, ScriptOutcome, ScriptReturn,
        ScriptStepReply, ScriptStepRequest, ScriptValue,
    },
    workspace_reads::{ReadChatRequest, SearchTranscriptsRequest},
};
use garcon_js::json::from_slice;
use garcon_script::Interrupt;
use serde_json::{Value, json};

fn next(script: &ScriptStepRequest) -> ScriptCall {
    let reply = step(script, &Interrupt::new());
    let ScriptStepReply::Need {
        chat_data: _,
        index: 0,
        call,
    } = reply
    else {
        panic!("{reply:?}")
    };
    let wire = serde_json::to_vec(&call).unwrap();
    assert_eq!(from_slice::<ScriptCall>(&wire).unwrap(), call);
    call
}

fn remember(script: &mut ScriptStepRequest, call: &ScriptCall, answer: Value) {
    let result: ScriptCallResult = serde_json::from_value(answer).unwrap();
    let encoded = serde_json::to_vec(&result).unwrap();
    assert_eq!(from_slice::<ScriptCallResult>(&encoded).unwrap(), result);
    script.answers = vec![ScriptAnswer {
        index: 0,
        call_digest: call.digest().unwrap(),
        outcome: ScriptOutcome::Success(result),
    }];
}

fn done(script: &ScriptStepRequest, expected: Value) {
    assert_eq!(
        step(script, &Interrupt::new()),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value::<ScriptValue>(expected).unwrap()),
            chat_data: None,
        }
    );
}

#[test]
fn search_uses_the_shared_request_and_returns_ranked_results_and_coverage_only() {
    let mut script = request(
        "return search_transcripts('needle', filter='title:sample', limit=5, snippet_limit=20, role='assistant')",
    );
    let call = next(&script);
    assert_eq!(
        call,
        ScriptCall::SearchTranscripts(SearchTranscriptsRequest {
            role: Some(garcon_contract::chat_search::ChatSearchRole::Assistant),
            query: "needle".into(),
            filter: Some("title:sample".into()),
            sort: ChatSearchSort::Relevance,
            offset: 0,
            limit: 5,
            snippet_limit: 20,
        })
    );
    let mut answer = json!({
        "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":20,
        "results":[{
            "chatId":"1700000000000001","transcriptViewId":"scope-1","score":2,
            "matchedMessageCount":3,"snippets":[{"ordinal":4,"role":"assistant","timestamp":null,"text":"Synthetic needle"}]
        }],
        "page":{"offset":0,"limit":5,"total":1,"hasMore":false,"nextOffset":null},
        "index":{
            "indexedChatCount":1,"pendingChatCount":1,"failedChatCount":0,"unindexedChatCount":0,
            "unsupportedChatCount":0,"resultsTruncated":false,"failedChats":[],"failedChatsOmittedCount":0
        },
        "removedStaleResultCount":0
    });
    remember(&mut script, &call, answer.clone());
    done(
        &script,
        json!({
            "items":[{
                "chat_id":"1700000000000001","transcript_view_id":"scope-1","score":2,
                "matched_message_count":3,"snippets":[{"ordinal":4,"role":"assistant","text":"Synthetic needle"}]
            }],
            "total":1,
            "query":"needle",
            "index":{
                "indexed_chat_count":1,"pending_chat_count":1,"failed_chat_count":0,"unindexed_chat_count":0,
                "unsupported_chat_count":0,"results_truncated":false,"failed_chats":[],"failed_chats_omitted_count":0
            },
            "removed_stale_result_count":0
        }),
    );
    answer["page"]["nextOffset"] = json!(4);
    remember(&mut script, &call, answer.clone());
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    answer["page"]["nextOffset"] = Value::Null;
    answer["query"] = json!("other");
    remember(&mut script, &call, answer.clone());
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    answer["query"] = json!("needle");

    let mut paged_search =
        request("return search_transcripts('needle', limit=5, snippet_limit=20)");
    let search_call = next(&paged_search);
    let mut more = answer.clone();
    more["page"] = json!({"offset":0,"limit":5,"total":9,"hasMore":true,"nextOffset":1});
    remember(&mut paged_search, &search_call, more);
    assert_eq!(
        step(&paged_search, &Interrupt::new()),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value(json!({
                "items":[{
                    "chat_id":"1700000000000001","transcript_view_id":"scope-1","score":2,
                    "matched_message_count":3,"snippets":[{"ordinal":4,"role":"assistant","text":"Synthetic needle"}]
                }],
                "total":9,
                "next_offset":1,
                "query":"needle",
                "index":{
                    "indexed_chat_count":1,"pending_chat_count":1,"failed_chat_count":0,"unindexed_chat_count":0,
                    "unsupported_chat_count":0,"results_truncated":false,"failed_chats":[],"failed_chats_omitted_count":0
                },
                "removed_stale_result_count":0
            })).unwrap()),
            chat_data: None,
        }
    );
}

#[test]
fn read_replays_an_exact_window_without_rewriting_opaque_message_fields() {
    let mut script = request(
        "return read_chat('1700000000000001', text_limit=19, ordinal=3, before=1, after=1, transcript_view_id='view-a')",
    );
    let call = next(&script);
    assert_eq!(
        call,
        ScriptCall::ReadChat(ReadChatRequest {
            text_limit: Some(19),
            chat_id: "1700000000000001".parse().unwrap(),
            ordinal: Some(3),
            before: 1,
            after: 1,
            limit: None,
            included_categories: Vec::new(),
            transcript_view_id: Some("view-a".into()),
        })
    );
    let mut answer = json!({
        "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-a","truncated":false,
        "messages":[
            {"ordinal":2,"textTruncated":true,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic assistant"}},
            {"ordinal":3,"message":{"type":"command-output","timestamp":"2030-01-01T00:00:00Z","commandId":"cmd-1","channel":"stdout","format":"plain","content":"Literal output","context":null,"offset":0}},
            {"ordinal":4,"message":{"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","isError":false,"content":{"customField":[null,{"myKey":1,"drop":null}]}}}
        ]
    });
    remember(&mut script, &call, answer.clone());
    let mut messages = answer["messages"].clone();
    messages[0].as_object_mut().unwrap().remove("textTruncated");
    messages[0]["text_truncated"] = json!(true);
    messages[1]["message"] = json!({"type":"command-output","timestamp":"2030-01-01T00:00:00Z","command_id":"cmd-1","channel":"stdout","format":"plain","content":"Literal output","offset":0});
    messages[2]["message"] = json!({"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","tool_id":"tool-1","is_error":false,"content":{"customField":[{"myKey":1}]}});
    done(
        &script,
        json!({
            "chat_id":"1700000000000001","transcript_view_id":"view-a","messages":messages,"truncated":false
        }),
    );
    let deep = (0..garcon_contract::script::SCRIPT_MAX_DEPTH).fold(json!(1), |v, _| json!([v]));
    for invalid in [json!(1_u64 << 63), deep] {
        answer["messages"][2]["message"]["content"]["customField"] = invalid;
        remember(&mut script, &call, answer.clone());
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    }

    answer["messages"][2]["message"]["content"]["customField"] = json!("literal");
    answer["transcriptViewId"] = json!("stale");
    remember(&mut script, &call, answer.clone());
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);

    answer["transcriptViewId"] = json!("view-a");
    answer["messages"].as_array_mut().unwrap().remove(1);
    remember(&mut script, &call, answer);
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn read_projects_external_tools_and_permission_requests() {
    let mut script = request("return read_chat('1700000000000001', include=['tools'])");
    let call = next(&script);
    let at = "2030-01-01T00:00:00Z";
    for namespace in [Value::Null, json!("app")] {
        let tool = json!({"type":"external-tool-use","timestamp":at,"toolId":"tool-1",
            "name":"lookup","input":{"customField":"keep","namespace":null},"namespace":namespace});
        remember(
            &mut script,
            &call,
            json!({
                "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-a",
                "truncated":false,"messages":[
                    {"ordinal":1,"message":tool},
                    {"ordinal":2,"message":{"type":"permission-request","timestamp":at,
                        "permissionOccurrenceId":"permission-1","requestedTool":tool}}
                ]
            }),
        );
        let mut input = json!({"name":"lookup","input":{"customField":"keep"}});
        if !namespace.is_null() {
            input["namespace"] = namespace;
        }
        let expected = json!({"type":"tool-use","timestamp":at,"tool_id":"tool-1","tool":"external","input":input});
        done(
            &script,
            json!({
                "chat_id":"1700000000000001","transcript_view_id":"view-a",
                "truncated":false,"messages":[
                    {"ordinal":1,"message":expected},
                    {"ordinal":2,"message":{"type":"permission-request","timestamp":at,
                        "permission_occurrence_id":"permission-1","requested_tool":expected}}
                ]
            }),
        );
    }
}

#[test]
fn read_keeps_foreign_keys_nested_types_and_item_positions() {
    let mut script = request(
        "window = read_chat('1700000000000001', include=['tools'])\nreturn window['messages'][:2]",
    );
    let call = next(&script);
    let at = "2030-01-01T00:00:00Z";
    let deep = (0..27).fold(json!(1), |value, _| json!([value]));
    remember(
        &mut script,
        &call,
        json!({
            "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-a",
            "truncated":false,"messages":[
                {"ordinal":1,"message":{"type":"codex-subagent-tool-use","timestamp":at,"toolId":"tool-1",
                    "action":"wait_agent","details":{"threadId":"thread-1",
                        "items":[{"type":"custom-tool-use","imageUrl":"synthetic"}],
                        "agentStates":{"reviewA":{"status":"running"},"review_a":{"status":"completed"}}}}},
                {"ordinal":2,"message":{"type":"tool-result","timestamp":at,"toolId":"tool-1","isError":false,
                    "content":{"items":[null,{"type":"text","text":"ok"}]},"primaryTextItems":[1]}},
                {"ordinal":3,"message":{"type":"external-tool-use","timestamp":at,"toolId":"tool-2",
                    "name":"lookup","input":{"deep":deep}}}
            ]
        }),
    );
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(value),
        ..
    } = step(&script, &Interrupt::new())
    else {
        panic!("window was refused")
    };
    let messages = json!(value);
    assert_eq!(
        messages[0]["message"]["input"]["details"],
        json!({"thread_id":"thread-1","items":[{"type":"custom-tool-use","image_url":"synthetic"}],
            "agent_states":{"reviewA":{"status":"running"},"review_a":{"status":"completed"}}})
    );
    assert_eq!(messages[1]["message"]["primary_text_items"], json!([0]));
}

#[test]
fn full_tool_window_can_be_returned_unchanged() {
    use garcon_contract::script::SCRIPT_MAX_VALUE_BYTES;
    let mut script = request(
        "return read_chat('1700000000000001', ordinal=101, before=100, after=100, include=['tools'])",
    );
    let call = next(&script);
    let messages: Vec<_> = (1..=201).map(|ordinal| json!({"ordinal":ordinal,"message":{
        "type":"bash-tool-use","timestamp":"2030-01-01T00:00:00Z","toolId":format!("tool-{ordinal}"),
        "command":"x".repeat(140),"description":""
    }})).collect();
    let mut answer = json!({"kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-a","truncated":false,"messages":messages});
    let padding = SCRIPT_MAX_VALUE_BYTES - 8 * 1024 - serde_json::to_vec(&answer).unwrap().len();
    answer["messages"][0]["message"]["description"] = json!("x".repeat(padding));
    remember(&mut script, &call, answer);
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(value),
        ..
    } = step(&script, &Interrupt::new())
    else {
        panic!("full window did not fit")
    };
    let window = json!(value);
    assert_eq!(window["messages"].as_array().unwrap().len(), 201);
    assert_eq!(window["messages"][200]["message"]["tool"], "bash");
    assert!(serde_json::to_vec(&window).unwrap().len() <= SCRIPT_MAX_VALUE_BYTES);
}

#[test]
fn reads_reject_scope_and_malformed_options_in_python_and_on_the_wire() {
    for source in [
        "return read_chat('1700000000000001', text_limit=0)",
        "return search_transcripts('needle', role='unknown')",
        "return search_transcripts('needle', snippet_limit=21)",
        "return read_chat('1700000000000001', before=1)",
        "return read_chat('1700000000000001', ordinal=1, limit=1)",
        "return read_chat('1700000000000001', ordinal=1, after=101)",
        "return read_chat('1700000000000001', origin='forged')",
        "return read_chat('1700000000000001', included_categories=['tools'])",
        "return read_chat('1700000000000001', include='tools')",
        "return read_chat('1700000000000001', include=['unknown'])",
        "return search_transcripts('needle', sort='unknown')",
        "return search_transcripts('needle', limit=101)",
        "return search_transcripts('needle', scope='forged')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
    for wire in [
        json!({"kind":"search_transcripts","query":"needle","sort":"relevance","limit":5,"offset":0,"snippetLimit":1,"origin":"forged"}),
        json!({"kind":"search_transcripts","query":"needle","sort":"unknown","limit":5,"offset":0,"snippetLimit":1}),
        json!({"kind":"read_chat","chatId":"1700000000000001","origin":"forged"}),
        json!({"kind":"read_chat","chatId":"1700000000000001","ordinal":1,"limit":1}),
    ] {
        assert!(
            serde_json::from_value::<ScriptCall>(wire.clone()).is_err(),
            "{wire}"
        );
    }
}

#[test]
fn interactive_reads_select_categories_and_search_order() {
    use garcon_contract::transcript_entry_categories::TranscriptEntryOptionalCategory::{
        Reasoning, ToolCalls, ToolResults,
    };
    let ScriptCall::ReadChat(read) = next(&request(
        "return read_chat('1700000000000001', include=['reasoning', 'tools', 'tool-calls'])",
    )) else {
        panic!()
    };
    assert_eq!(
        read.included_categories,
        [ToolCalls, ToolResults, Reasoning]
    );
    assert!(
        garcon_script::read_chat_request("chat", Some(json!({"include":["reasoning"]}))).is_none()
    );
    for (name, expected) in [
        ("activity", ChatSearchSort::Activity),
        ("created", ChatSearchSort::Created),
    ] {
        let ScriptCall::SearchTranscripts(search) = next(&request(&format!(
            "return search_transcripts('needle', sort='{name}')"
        ))) else {
            panic!()
        };
        assert_eq!(search.sort, expected);
    }
}

#[test]
fn export_file_replay_returns_only_metadata() {
    for operation in ["export_chat", "export_handoff"] {
        let mut script = request(&format!("return {operation}(to_file=True)"));
        let call = next(&script);
        let mut answer = json!({
            "kind": "export_file", "chat_id": "1700000000000001",
            "path": "/exports/file.md", "total_bytes": 32,
            "expires_at": "2030-01-01T12:34:56.789Z"
        });
        let mut invalid = answer.clone();
        invalid["expires_at"] = json!("2030-01-01T12:34:56.789+00:00");
        remember(&mut script, &call, invalid);
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
        remember(&mut script, &call, answer.clone());
        answer.as_object_mut().unwrap().remove("kind");
        done(&script, answer);
    }
}

#[test]
fn workspace_defaults_and_argument_validation_apply_to_keyword_calls() {
    for source in [
        "update_schedule('job', every='1h')",
        "enable_schedule('job')",
        "disable_schedule('job')",
        "delete_schedule('job')",
    ] {
        next(&request(&format!("return {source}")));
    }
    for name in [
        "chat_status",
        "list_agents",
        "archive_chat",
        "unarchive_chat",
        "pin_chat",
        "unpin_chat",
        "list_schedules",
        "schedule_history",
        "export_chat",
        "export_handoff",
    ] {
        let call = next(&request(&format!("return {name}()")));
        assert_eq!(call.function().qualified_name(), name);
        if !matches!(name, "list_agents" | "list_schedules" | "schedule_history") {
            assert_eq!(
                next(&request(&format!("return {name}('1700000000000001')"))),
                next(&request(&format!(
                    "return {name}(chat_id='1700000000000001')"
                )))
            );
        }
    }
    for source in [
        "return answer_permission('1700000000000001', 'request', 'always')",
        "return answer_question('1700000000000001', 'request', [{'question_id': 'q'}])",
        "return add_row()",
        "return list_models()",
        "return chat_status({}, {})",
        "return chat_status([])",
        "return archive_chat(chatId='1700000000000001')",
        "return set_chat_tags(tags=[1])",
        "return schedule_history(limit=0)",
        "return fork_chat(chat_id='invalid')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn replay_checks_the_exact_operation_and_target_before_returning_plain_data() {
    let mut script = request("return pin_chat(chat_id='1700000000000001')");
    let call = next(&script);
    let mut answer = json!({"kind":"pin_chat","chat_id":"1700000000000001"});
    remember(&mut script, &call, answer.clone());
    done(&script, json!({"chat_id":"1700000000000001"}));
    answer["success"] = json!(true);
    assert!(
        serde_json::from_value::<ScriptCallResult>(answer.clone()).is_err(),
        "metadata receipts carry no success field"
    );
    answer.as_object_mut().unwrap().remove("success");
    answer["kind"] = json!("unpin_chat");
    remember(&mut script, &call, answer.clone());
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    answer["kind"] = json!("pin_chat");
    answer["chat_id"] = json!("1700000000000002");
    remember(&mut script, &call, answer);
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn required_workspace_arguments_bind_identically_by_position_and_name() {
    for (name, positional, named) in [
        ("add_row", "'sample'", "body='sample'"),
        (
            "add_chat_row",
            "'1700000000000001', 'sample'",
            "chat_id='1700000000000001', body='sample'",
        ),
        ("list_models", "'sample'", "agent_id='sample'"),
        ("rename_chat", "'sample'", "title='sample'"),
        ("set_chat_tags", "[]", "tags=[]"),
        ("get_schedule", "'job'", "schedule_id='job'"),
        (
            "update_schedule",
            "'job', expected_revision=2, every='1h'",
            "every='1h', expected_revision=2, schedule_id='job'",
        ),
        (
            "enable_schedule",
            "'job', expected_revision=2",
            "schedule_id='job', expected_revision=2",
        ),
        (
            "disable_schedule",
            "'job', expected_revision=2",
            "schedule_id='job', expected_revision=2",
        ),
        (
            "delete_schedule",
            "'job', expected_revision=2",
            "schedule_id='job', expected_revision=2",
        ),
        (
            "fork_chat",
            "'1700000000000001'",
            "chat_id='1700000000000001'",
        ),
    ] {
        let call = next(&request(&format!("return {name}({positional})")));
        assert_eq!(call.function().qualified_name(), name);
        assert_eq!(call, next(&request(&format!("return {name}({named})"))));
    }
    let call = next(&request("return create_schedule(after='10m')"));
    assert_eq!(call.function().qualified_name(), "create_schedule");
}

#[test]
fn child_control_receipts_identify_the_same_operation_and_chat() {
    for (name, other) in [
        ("stop_child_chat", "delete_child_chat"),
        ("delete_child_chat", "stop_child_chat"),
        ("archive_child_chat", "stop_child_chat"),
        ("archive_child_chat", "delete_child_chat"),
    ] {
        let mut script = request(&format!("return {name}('1700000000000001')"));
        let call = next(&script);
        assert_eq!(call.function().qualified_name(), name);
        let mut answer = json!({"kind":name,"chat_id":"1700000000000001"});
        remember(&mut script, &call, answer.clone());
        done(&script, json!({"chat_id":"1700000000000001"}));
        answer["kind"] = json!(other);
        remember(&mut script, &call, answer.clone());
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
        answer["kind"] = json!(name);
        answer["chat_id"] = json!("1700000000000002");
        remember(&mut script, &call, answer);
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    }
}

#[test]
fn lists_report_archived_children_and_history_names_the_parent_field_for_scripts() {
    let mut script = request("return list_child_chats()");
    let call = next(&script);
    let expected = json!({"items":[{
        "chat_id":"1700000000000001","executor_id":"local","title":"Synthetic child",
        "agent_id":"codex","archived":true,"ref":"job-1","turn_id":"turn-1",
        "project_path":"/synthetic","tags":[],"pinned":false,"unread":false,"phase":"idle"
    }],"total":1});
    let mut answer = expected.clone();
    answer["kind"] = json!("list_child_chats");
    remember(&mut script, &call, answer);
    done(&script, expected);

    let mut script = request("return tickets.history('G-1')");
    let call = next(&script);
    remember(
        &mut script,
        &call,
        json!({"kind":"ticket_history","storeId":"synthetic-store","collectionRevision":8,"items":[{
            "sequence":2,"ticketId":"G-1","at":"2030-01-01T00:00:00Z",
            "actor":{"kind":"chat","chatId":"1700000000000001","provenance":"observed"},
            "action":"updated","changes":[
                {"field":"parentId","before":null,"after":"G-2"},
                {"field":"title","before":"Old","after":"New"}
            ]
        }]}),
    );
    done(
        &script,
        json!({"store_id":"synthetic-store","collection_revision":8,"items":[{
            "sequence":2,"ticket_id":"G-1","at":"2030-01-01T00:00:00Z",
            "actor":{"kind":"chat","chat_id":"1700000000000001","provenance":"observed"},
            "action":"updated","changes":[
                {"field":"parent_id","after":"G-2"},
                {"field":"title","before":"Old","after":"New"}
            ]
        }]}),
    );
}

#[test]
fn interactive_ticket_and_history_options_use_the_new_spelling() {
    let ScriptCall::StartChildChat(start) = next(&request(
        "return start_child_chat(prompt='hello', copy_history=True)",
    )) else {
        panic!()
    };
    assert!(start.copy_history);
    for (name, positional, named) in [
        (
            "delete_comment",
            "'G-1', 3, '00000000-0000-4000-8000-000000000001'",
            "ticket_id='G-1', comment_id='00000000-0000-4000-8000-000000000001', expected_revision=3",
        ),
        (
            "edit_comment",
            "'G-1', 3, '00000000-0000-4000-8000-000000000001', 'Synthetic edit.'",
            "ticket_id='G-1', comment_id='00000000-0000-4000-8000-000000000001', expected_revision=3, body='Synthetic edit.'",
        ),
        (
            "update",
            "'G-1', 3, {'parent_id': tickets.clear}",
            "patch={'parent_id': tickets.clear}, ticket_id='G-1', expected_revision=3",
        ),
    ] {
        let method = format!("tickets.{name}");
        let call = next(&request(&format!("return {method}({positional})")));
        assert_eq!(call.function().qualified_name(), method);
        assert_eq!(call, next(&request(&format!("return {method}({named})"))));
    }
}

#[test]
fn host_calls_reject_options_dictionaries_and_misbound_keywords_before_dispatch() {
    assert_failed(
        &request(
            "extra = {'model': 'two'}\nreturn start_child_chat('hello', model='one', **extra)",
        ),
        ScriptErrorCode::Runtime,
    );
    for source in [
        "return start_child_chat({'prompt': 'hello'})",
        "return update_snippet('review', 'new')",
        "return update_snippet('review', 'new', 'before')",
        "return start_child_chat(options={'prompt': 'hello'})",
        "return start_child_chat('hello', 'title')",
        "return start_child_chat('hello', prompt='other')",
        "return start_child_chat('hello', **{'unexpected': 'name'})",
        "return start_child_chat('hello', provider_id='openai')",
        "return start_child_chat(None)",
        "return start_child_chat('hello', title=None)",
        "return start_child_chat('hello', line=1, column=2, name='x', required=[], args=1, kwargs=2, result=3)",
        "return resume_child_chat('1700000000000001', 'more', {'allow_steer': True})",
        "return get_child_turn({'chat_id': '1700000000000001', 'turn_id': 'a'}, 1)",
        "return add_chat_row('1700000000000001', 'x', {'markdown': True})",
        "return chat_id(chat_id='1700000000000001')",
        "return pin_chat('1700000000000001', chat_id='1700000000000001')",
        "return list_child_chats({'limit': 1})",
        "return create_schedule({'after': '5m'})",
        "return tickets.list({})",
        "return tickets.list(before_number=5)",
        "return tickets.read('G-1', before_comment_sequence=5)",
        "return tickets.close('G-1', 1)",
        "return tickets.create({'title': 'example'})",
        "return tickets.update('G-1', 3, {'assignee': None})",
        "return tickets.update('G-1', 3, {'title': 'new'}, 'ref')",
        "return tickets.update('G-1', 3, patch={'title': 'new'}, ticket_id='G-1')",
        "return tickets.update('G-1', 3, title='new')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
    let call = next(&request("return start_child_chat('hello', model='gpt-5')"));
    assert!(
        matches!(
            &call,
            ScriptCall::StartChildChat(start)
                if start.agent_id.is_none()
                    && start.provider_id.is_none()
                    && start.model.as_deref() == Some("gpt-5")
        ),
        "{call:?}"
    );
}

#[test]
fn interactive_calls_reject_retired_names_and_invalid_options() {
    for source in [
        "return start_child_chat(prompt='hello', prompt='other')",
        "return start_child_chat('hello', copy_history=True, copy_history=False)",
        "return create_schedule(after='5m', after='10m')",
        "return tickets.list(limit=1, limit=2)",
        "return tickets.comment_edit({})",
        "return tickets.comment_delete({})",
        "return handoff()",
        "return schedule({'after':'5m'})",
        "return create_schedule(**{'after': '5m', 'after': '10m'})",
        "return create_schedule(after='5m', **{'after': '10m'})",
        "return create_schedule(**{'after': '5m'}, after='10m')",
        "return create_schedule(**{'after': '5m'}, **{'after': '10m'})",
        "if False:\n    create_schedule(after='5m', **{'after': '10m'})\nreturn True",
    ] {
        assert_failed(&request(source), ScriptErrorCode::Syntax);
    }
    for source in [
        "return tickets.list({}, {})",
        "return tickets.read()",
        "return start_child_chat(prompt='hello', fork=True)",
        "return create_schedule()",
        "return create_schedule({})",
        "return create_schedule(after='5m', definition={})",
        "return create_schedule(after='5m', schedule_id='job')",
        "return update_schedule(schedule_id='job', expected_revision=1, definition={})",
        "return update_schedule('job', 1, every='1h')",
        "return update_schedule(expected_revision=1, every='1h')",
        "return update_schedule(schedule_id='job', expected_revision=1, every='1h', extra=0)",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn recurring_schedule_uses_duration_defaults_and_replays_flat_results() {
    let mut script = request("return create_schedule(every='1h', expected_revision=2)");
    let call = next(&script);
    let ScriptCall::CreateSchedule(input) = &call else {
        panic!()
    };
    assert_eq!(input.expected_revision, Some(2));
    assert_eq!(input.definition.interval_minutes, Some(60));
    assert!(input.definition.body.is_empty());
    assert_eq!(json!(input.definition.busy), json!("queue"));
    let mut result =
        json!({"schedule_id":"job","revision":3,"next_run_at":"2030-01-01T00:00:00.000Z"});
    let mut answer = result.clone();
    answer["kind"] = json!("create_schedule");
    remember(&mut script, &call, answer);
    done(&script, result.clone());

    let mut script = request("return get_schedule(schedule_id='job')");
    let call = next(&script);
    result["enabled"] = json!(true);
    result["busy"] = json!("queue");
    result["body"] = json!("");
    result["interval_minutes"] = json!(60);
    let mut answer = result.clone();
    answer["kind"] = json!("get_schedule");
    remember(&mut script, &call, answer.clone());
    done(&script, result);
    answer["schedule_id"] = json!("other");
    remember(&mut script, &call, answer);
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn snippet_changes_require_the_revision_by_keyword() {
    let mut script = request("return update_snippet('review', 'new', expected_revision='before')");
    let call = next(&script);
    assert_eq!(
        json!(call),
        json!({"kind":"update_snippet","ref":"review","content":"new","expected_revision":"before"})
    );
    remember(
        &mut script,
        &call,
        json!({"kind":"update_snippet","id":"id","title":"Review","alias":"review","revision":"after"}),
    );
    done(
        &script,
        json!({"id":"id","title":"Review","alias":"review","revision":"after"}),
    );
}

#[test]
fn list_preambles_bind_arguments_and_find_chat_is_removed() {
    let preambles = next(&request("return list_preambles(limit=10, offset=5)"));
    assert!(matches!(
        preambles,
        ScriptCall::ListPreambles(ref input) if input.limit == Some(10) && input.offset == Some(5)
    ));
    let default_page = next(&request("return list_preambles()"));
    assert!(matches!(
        default_page,
        ScriptCall::ListPreambles(ref input) if input.limit.is_none() && input.offset.is_none()
    ));
    assert!(matches!(
        next(&request("return list_agents(executor_id='local')")),
        ScriptCall::ListAgents(ref input) if input.executor_id.as_deref() == Some("local")
    ));
    assert!(matches!(
        next(&request("return list_models('codex', executor_id='local')")),
        ScriptCall::ListModels(ref input) if input.executor_id.as_deref() == Some("local")
    ));

    for source in [
        "return find_chat('sess-1')",
        "return find_chat(native_session_id='sess-1')",
        "return find_chat()",
        "return find_chat(None)",
        "return find_chat('')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::Syntax);
    }
    for source in [
        "return list_preambles(executor_id='local')",
        "return list_preambles(limit=None)",
        "return list_preambles(limit=0)",
        "return list_agents(executor_id=None)",
        "return list_models('codex', executor_id='bad executor')",
        "return list_agents(filter='claude')",
    ] {
        assert_failed(&request(source), ScriptErrorCode::InvalidArgument);
    }
    for wire in [
        json!({"kind":"find_chat","native_session_id":"sess-1"}),
        json!({"kind":"list_preambles","limit":null}),
    ] {
        assert!(
            serde_json::from_value::<ScriptCall>(wire.clone()).is_err(),
            "{wire}"
        );
    }
    let bad_executor: ScriptCall =
        serde_json::from_value(json!({"kind":"list_agents","executor_id":"bad id"})).unwrap();
    assert!(!bad_executor.is_valid());
}

#[test]
fn richer_list_answers_project_to_python_shapes() {
    assert_eq!(
        next(&request(
            "return list_chats(filter='session:abc agent:codex')"
        )),
        next(&request(
            "return list_chats(filter='session:abc agent:codex', limit=50, offset=0)"
        ))
    );
    let mut script = request("return list_chats(filter='review', limit=50)");
    let call = next(&script);
    let item = json!({
        "chat_id":"1700000000000001","executor_id":"local","title":"Named chat","agent_id":"codex",
        "project_path":"/work/repo","tags":["review"],"pinned":true,"unread":false,"archived":true,
        "phase":"running","parent_chat_id":"1700000000000002","model":"gpt-5",
        "provider_id":"openai","endpoint_id":"ep1","created_at":"2030-01-01T00:00:00.000Z",
        "last_activity_at":"2030-01-02T00:00:00.000Z"
    });
    let answer = json!({
        "kind":"list_chats","items":[item.clone()],
        "total":3,"next_offset":1
    });
    remember(&mut script, &call, answer.clone());
    done(
        &script,
        json!({
            "items":[item],
            "total":3,"next_offset":1
        }),
    );
    for bad in [json!(2), Value::Null] {
        let mut broken = answer.clone();
        if bad.is_null() {
            broken.as_object_mut().unwrap().remove("next_offset");
        } else {
            broken["next_offset"] = bad;
        }
        remember(&mut script, &call, broken);
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    }
    let mut legacy = answer.clone();
    legacy["items"][0]["phase"] = json!("paused");
    remember(&mut script, &call, legacy);
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    let mut wrong_name = answer.clone();
    wrong_name["items"][0]["processing_phase"] = json!("running");
    assert!(
        serde_json::from_value::<ScriptCallResult>(wrong_name).is_err(),
        "processing_phase is not a ScriptChatItem field"
    );

    let mut child_script = request("return list_child_chats(limit=10)");
    let child_call = next(&child_script);
    let child_answer = json!({
        "kind":"list_child_chats","items":[{
            "ref":"team-a","turn_id":"turn-1","chat_id":"1700000000000001","executor_id":"local",
            "title":"Child","agent_id":"codex","project_path":"/work","tags":[],"pinned":false,
            "unread":false,"archived":true,"phase":"idle"
        }],
        "total":2,"next_offset":1
    });
    remember(&mut child_script, &child_call, child_answer.clone());
    done(
        &child_script,
        json!({
            "items":[{
                "ref":"team-a","turn_id":"turn-1","chat_id":"1700000000000001","executor_id":"local",
                "title":"Child","agent_id":"codex","project_path":"/work","tags":[],"pinned":false,
                "unread":false,"archived":true,"phase":"idle"
            }],
            "total":2,"next_offset":1
        }),
    );

    let mut preambles = request("return list_preambles(limit=10)");
    let preambles_call = next(&preambles);
    let preambles_items = json!([
        {
            "id":"11111111-1111-4111-8111-111111111111","title":"Team","description":"Coordinate",
            "groups":["default","member"],
            "scope":{"type":"project-paths","rules":[{"project_path":"/work","include_nested":true}]},
            "kind":"script","alias":"team","is_default":false
        },
        {
            "id":"22222222-2222-4222-8222-222222222222","title":"Text note",
            "scope":{"type":"global"},"kind":"text","is_default":true
        }
    ]);
    remember(
        &mut preambles,
        &preambles_call,
        json!({"kind":"list_preambles","items":preambles_items.clone(),"total":2}),
    );
    done(&preambles, json!({"items":preambles_items,"total":2}));

    let mut agents = request("return list_agents()");
    let agents_call = next(&agents);
    let agent_items = json!([{
        "agent_id":"claude","label":"Claude","permission_modes":["default","bypassPermissions"],
        "reasoning_efforts":["none","high"],"default_model":"sonnet","supports_steering":true,
        "supports_fork":true
    }]);
    remember(
        &mut agents,
        &agents_call,
        json!({"kind":"list_agents","executor_id":"local","items":agent_items.clone(),"total":2,"next_offset":1}),
    );
    done(
        &agents,
        json!({"executor_id":"local","items":agent_items,"total":2,"next_offset":1}),
    );

    let mut models = request("return list_models('codex', offset=1, limit=1)");
    let models_call = next(&models);
    let model_items = json!([{"model":"m","label":"M"}]);
    remember(
        &mut models,
        &models_call,
        json!({"kind":"list_models","executor_id":"local","items":model_items.clone(),"total":3,"next_offset":2}),
    );
    done(
        &models,
        json!({"executor_id":"local","items":model_items,"total":3,"next_offset":2}),
    );
    let mut missing_model_next = json!({"kind":"list_models","executor_id":"local","items":[{"model":"m","label":"M"}],"total":3});
    remember(&mut models, &models_call, missing_model_next.clone());
    assert_failed(&models, ScriptErrorCode::HistoryMismatch);
    missing_model_next["items"] = json!([]);
    remember(&mut models, &models_call, missing_model_next);
    assert_failed(&models, ScriptErrorCode::HistoryMismatch);

    let mut schedules = request("return list_schedules(limit=1, offset=0)");
    let schedules_call = next(&schedules);
    let schedule_items =
        json!([{"schedule_id":"job-1","enabled":true,"next_run_at":"2030-01-01T00:00:00.000Z"}]);
    remember(
        &mut schedules,
        &schedules_call,
        json!({"kind":"list_schedules","revision":4,"items":schedule_items.clone(),"total":2,"next_offset":1}),
    );
    done(
        &schedules,
        json!({"revision":4,"items":schedule_items,"total":2,"next_offset":1}),
    );
    remember(
        &mut schedules,
        &schedules_call,
        json!({"kind":"list_schedules","revision":4,"items":[],"total":2}),
    );
    assert_failed(&schedules, ScriptErrorCode::HistoryMismatch);
}
