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
    let ScriptStepReply::Need { index: 0, call } = reply else {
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
            persist: None,
        }
    );
}

#[test]
fn search_uses_the_shared_request_and_returns_ranked_results_and_coverage_only() {
    let mut script = request(
        "return search_transcripts('needle', filter='title:sample', limit=5, snippet_limit=1)",
    );
    let call = next(&script);
    assert_eq!(
        call,
        ScriptCall::SearchTranscripts(SearchTranscriptsRequest {
            query: "needle".into(),
            filter: Some("title:sample".into()),
            sort: ChatSearchSort::Relevance,
            offset: 0,
            limit: 5,
            snippet_limit: 1,
        })
    );
    let mut answer = json!({
        "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":1,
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
            "query":"needle","results":[{
                "chat_id":"1700000000000001","transcript_view_id":"scope-1","score":2,
                "matched_message_count":3,"snippets":[{"ordinal":4,"role":"assistant","text":"Synthetic needle"}]
            }],
            "page":{"offset":0,"limit":5,"total":1,"has_more":false},
            "index":{
                "indexed_chat_count":1,"pending_chat_count":1,"failed_chat_count":0,"unindexed_chat_count":0,
                "unsupported_chat_count":0,"results_truncated":false,"failed_chats":[],"failed_chats_omitted_count":0
            },
            "removed_stale_result_count":0
        }),
    );
    answer["query"] = json!("other");
    remember(&mut script, &call, answer);
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn read_replays_an_exact_window_without_rewriting_opaque_message_fields() {
    let mut script = request(
        "return read_chat('1700000000000001', ordinal=3, before=1, after=1, transcript_view_id='view-a')",
    );
    let call = next(&script);
    assert_eq!(
        call,
        ScriptCall::ReadChat(ReadChatRequest {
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
            {"ordinal":2,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic assistant"}},
            {"ordinal":3,"message":{"type":"command-output","timestamp":"2030-01-01T00:00:00Z","commandId":"cmd-1","channel":"stdout","format":"plain","content":"Literal output","context":null,"offset":0}},
            {"ordinal":4,"message":{"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","isError":false,"content":{"customField":"keep me"}}}
        ]
    });
    remember(&mut script, &call, answer.clone());
    let mut messages = answer["messages"].clone();
    messages[1]["message"]
        .as_object_mut()
        .unwrap()
        .remove("context");
    done(
        &script,
        json!({
            "chat_id":"1700000000000001","transcript_view_id":"view-a","messages":messages,"truncated":false
        }),
    );
    answer["messages"][2]["message"]["content"]["customField"] = Value::Null;
    remember(&mut script, &call, answer.clone());
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);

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
fn read_omits_only_null_external_tool_namespaces() {
    let mut script = request("return read_chat('1700000000000001', include=['tools'])");
    let call = next(&script);
    for namespace in [Value::Null, json!("app")] {
        let mut tool = json!({
            "type":"external-tool-use","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1",
            "name":"lookup","input":{"customField":"keep","namespace":"input"},"namespace":namespace
        });
        let rows = |tool: &Value| {
            json!([
                {"ordinal":1,"message":tool},
                {"ordinal":2,"message":{
                    "type":"permission-request","timestamp":"2030-01-01T00:00:00Z",
                    "permissionOccurrenceId":"permission-1","requestedTool":tool
                }}
            ])
        };
        let mut answer = json!({
            "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-a",
            "truncated":false,"messages":rows(&tool)
        });
        remember(&mut script, &call, answer.clone());
        if namespace.is_null() {
            tool.as_object_mut().unwrap().remove("namespace");
        }
        done(
            &script,
            json!({
                "chat_id":"1700000000000001","transcript_view_id":"view-a",
                "truncated":false,"messages":rows(&tool)
            }),
        );
        answer["messages"][1]["message"]["requestedTool"]["input"]["namespace"] = Value::Null;
        remember(&mut script, &call, answer);
        assert_failed(&script, ScriptErrorCode::HistoryMismatch);
    }
}

#[test]
fn reads_reject_scope_and_malformed_options_in_python_and_on_the_wire() {
    for source in [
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
            "'job', 2, every='1h'",
            "every='1h', expected_revision=2, schedule_id='job'",
        ),
        (
            "enable_schedule",
            "'job', 2",
            "schedule_id='job', expected_revision=2",
        ),
        (
            "disable_schedule",
            "'job', 2",
            "schedule_id='job', expected_revision=2",
        ),
        (
            "delete_schedule",
            "'job', 2",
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
    let mut script = request("return list_children()");
    let call = next(&script);
    let expected = json!({"items":[{
        "chat_id":"1700000000000001","executor_id":"local","title":"Synthetic child",
        "agent_id":"codex","archived":true,"ref":"job-1","turn_id":"turn-1",
        "project_path":"/synthetic","tags":[],"pinned":false,"unread":false
    }],"page":{"limit":50,"offset":0,"total":1,"has_more":false}});
    let mut answer = expected.clone();
    answer["kind"] = json!("list_children");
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
        "return start_child_chat(options={'prompt': 'hello'})",
        "return start_child_chat('hello', 'title')",
        "return start_child_chat('hello', prompt='other')",
        "return start_child_chat('hello', **{'unexpected': 'name'})",
        "return start_child_chat('hello', provider_id='openai')",
        "return start_child_chat(None)",
        "return start_child_chat('hello', title=None)",
        "return start_child_chat('hello', line=1, column=2, name='x', required=[], args=1, kwargs=2, result=3)",
        "return resume_child_chat('1700000000000001', 'more', {'allow_steer': True})",
        "return get_child_turn('1700000000000001', 'a', 1)",
        "return add_chat_row('1700000000000001', 'x', {'markdown': True})",
        "return chat_id(chat_id='1700000000000001')",
        "return pin_chat('1700000000000001')",
        "return list_children({'limit': 1})",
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
        "return update_schedule(schedule_id='job', every='1h')",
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
fn find_chat_and_list_preambles_bind_arguments_and_validate_wire_calls() {
    assert_eq!(
        next(&request("return find_chat('sess-1', agent_id='codex')")),
        next(&request(
            "return find_chat(native_session_id='sess-1', agent_id='codex')"
        ))
    );
    let call = next(&request(
        "return find_chat('sess-1', agent_id='codex', executor_id='local')",
    ));
    assert!(matches!(
        &call,
        ScriptCall::FindChat(input)
            if input.native_session_id == "sess-1"
                && input.agent_id.as_deref() == Some("codex")
                && input.executor_id.as_deref() == Some("local")
    ));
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
        "return find_chat()",
        "return find_chat(None)",
        "return find_chat('')",
        "return find_chat('sess-1', 'codex')",
        "return find_chat('sess-1', agent_id=None)",
        "return find_chat('sess-1', executor_id=None)",
        "return find_chat('sess-1', filter='x')",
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
        json!({"kind":"find_chat","native_session_id":"sess-1","agent_id":null}),
        json!({"kind":"find_chat","native_session_id":"sess-1","project_path":"/x"}),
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
    let mut script = request("return list_chats(filter='review', limit=50)");
    let call = next(&script);
    let item = json!({
        "chat_id":"1700000000000001","executor_id":"local","title":"Named chat","agent_id":"codex",
        "project_path":"/work/repo","tags":["review"],"pinned":true,"unread":false,"archived":true,
        "processing_phase":"running","parent_chat_id":"1700000000000002","model":"gpt-5",
        "provider_id":"openai","endpoint_id":"ep1","created_at":"2030-01-01T00:00:00.000Z",
        "last_activity_at":"2030-01-02T00:00:00.000Z"
    });
    let mut answer = json!({
        "kind":"list_chats","items":[item.clone()],
        "page":{"offset":0,"limit":50,"total":3,"has_more":true,"next_offset":1}
    });
    remember(&mut script, &call, answer.clone());
    done(
        &script,
        json!({
            "items":[item],
            "page":{"offset":0,"limit":50,"total":3,"has_more":true,"next_offset":1}
        }),
    );
    answer["page"]["next_offset"] = json!(2);
    remember(&mut script, &call, answer);
    assert_failed(&script, ScriptErrorCode::HistoryMismatch);

    let mut child_script = request("return list_children(limit=10)");
    let child_call = next(&child_script);
    let child_answer = json!({
        "kind":"list_children","items":[{
            "ref":"team-a","turn_id":"turn-1","chat_id":"1700000000000001","executor_id":"local",
            "title":"Child","agent_id":"codex","project_path":"/work","tags":[],"pinned":false,
            "unread":false,"archived":true
        }],
        "page":{"offset":0,"limit":10,"total":1,"has_more":false}
    });
    remember(&mut child_script, &child_call, child_answer);
    done(
        &child_script,
        json!({
            "items":[{
                "ref":"team-a","turn_id":"turn-1","chat_id":"1700000000000001","executor_id":"local",
                "title":"Child","agent_id":"codex","project_path":"/work","tags":[],"pinned":false,
                "unread":false,"archived":true
            }],
            "page":{"offset":0,"limit":10,"total":1,"has_more":false}
        }),
    );

    let mut preambles = request("return list_preambles(limit=10)");
    let preambles_call = next(&preambles);
    let preambles_answer = json!({
        "kind":"list_preambles",
        "items":[
            {
                "id":"11111111-1111-4111-8111-111111111111","title":"Team","description":"Coordinate",
                "groups":["default","member"],
                "scope":{"type":"project-paths","rules":[{"project_path":"/work","include_nested":true}]},
                "is_default":false
            },
            {
                "id":"22222222-2222-4222-8222-222222222222","title":"Text note",
                "scope":{"type":"global"},"is_default":true
            }
        ]
    });
    remember(&mut preambles, &preambles_call, preambles_answer);
    done(
        &preambles,
        json!({
            "items":[
                {
                    "id":"11111111-1111-4111-8111-111111111111","title":"Team","description":"Coordinate",
                    "groups":["default","member"],
                    "scope":{"type":"project-paths","rules":[{"project_path":"/work","include_nested":true}]},
                    "is_default":false
                },
                {
                    "id":"22222222-2222-4222-8222-222222222222","title":"Text note",
                    "scope":{"type":"global"},"is_default":true
                }
            ]
        }),
    );

    let mut agents = request("return list_agents()");
    let agents_call = next(&agents);
    let agents_answer = json!({
        "kind":"list_agents","executor_id":"local",
        "items":[{
            "agent_id":"claude","label":"Claude","permission_modes":["default","bypassPermissions"],
            "reasoning_efforts":["none","high"],"default_model":"sonnet","supports_steering":true,
            "supports_fork":true
        }]
    });
    remember(&mut agents, &agents_call, agents_answer);
    done(
        &agents,
        json!({
            "executor_id":"local",
            "items":[{
                "agent_id":"claude","label":"Claude","permission_modes":["default","bypassPermissions"],
                "reasoning_efforts":["none","high"],"default_model":"sonnet","supports_steering":true,
                "supports_fork":true
            }]
        }),
    );

    for (source, answer) in [
        (
            "return find_chat('sess-1')",
            json!({"kind":"find_chat","chat_ids":["1700000000000002","1700000000000003"]}),
        ),
        (
            "return find_chat('none')",
            json!({"kind":"find_chat","chat_ids":[]}),
        ),
    ] {
        let mut script = request(source);
        let call = next(&script);
        let expected = answer["chat_ids"].clone();
        remember(&mut script, &call, answer);
        done(&script, expected);
    }
    let mut wrong = request("return find_chat('sess-1')");
    let wrong_call = next(&wrong);
    remember(
        &mut wrong,
        &wrong_call,
        json!({"kind":"chat_status","chat_id":"1700000000000001","executor_id":"local","agent_id":"codex","phase":"idle","queue_count":0,"queue_paused":false,"pending_requests":[]}),
    );
    assert_failed(&wrong, ScriptErrorCode::HistoryMismatch);
}
