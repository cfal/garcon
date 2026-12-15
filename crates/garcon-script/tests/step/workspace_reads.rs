use super::{request, step};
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

fn fails(script: &ScriptStepRequest, expected: ScriptErrorCode) {
    let reply = step(script, &Interrupt::new());
    assert!(
        matches!(reply, ScriptStepReply::Failed { code, .. } if code == expected),
        "{reply:?}"
    );
}

#[test]
fn search_uses_the_shared_request_and_returns_ranked_results_and_coverage_only() {
    let mut script = request(
        "return search_transcripts('needle', { 'filter': 'title:sample', 'limit': 5, 'snippet_limit': 1})",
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
    fails(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn read_replays_an_exact_window_without_rewriting_opaque_message_fields() {
    let mut script = request(
        "return read_chat('1700000000000001', { 'ordinal': 3, 'before': 1, 'after': 1, 'transcript_view_id': 'view-a'})",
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
    fails(&script, ScriptErrorCode::HistoryMismatch);

    answer["messages"][2]["message"]["content"]["customField"] = json!("literal");
    answer["transcriptViewId"] = json!("stale");
    remember(&mut script, &call, answer.clone());
    fails(&script, ScriptErrorCode::HistoryMismatch);

    answer["transcriptViewId"] = json!("view-a");
    answer["messages"].as_array_mut().unwrap().remove(1);
    remember(&mut script, &call, answer);
    fails(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn read_omits_only_null_external_tool_namespaces() {
    let mut script = request("return read_chat('1700000000000001', {'include':['tools']})");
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
        fails(&script, ScriptErrorCode::HistoryMismatch);
    }
}

#[test]
fn reads_reject_scope_and_malformed_options_in_python_and_on_the_wire() {
    for source in [
        "return read_chat('1700000000000001', { 'before': 1})",
        "return read_chat('1700000000000001', { 'ordinal': 1, 'limit': 1})",
        "return read_chat('1700000000000001', { 'ordinal': 1, 'after': 101})",
        "return read_chat('1700000000000001', { 'origin': 'forged'})",
        "return read_chat('1700000000000001', { 'included_categories': ['tools']})",
        "return read_chat('1700000000000001', {'include': 'tools'})",
        "return read_chat('1700000000000001', {'include': ['unknown']})",
        "return search_transcripts('needle', {'sort': 'unknown'})",
        "return search_transcripts('needle', { 'limit': 101})",
        "return search_transcripts('needle', { 'scope': 'forged'})",
    ] {
        fails(&request(source), ScriptErrorCode::InvalidArgument);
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
        "return read_chat('1700000000000001', {'include':['reasoning','tools','tool-calls']})",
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
            "return search_transcripts('needle', {{'sort':'{name}'}})"
        ))) else {
            panic!()
        };
        assert_eq!(search.sort, expected);
    }
}

#[test]
fn workspace_calls_require_a_single_typed_dictionary_unless_optional() {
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
        "return add_row()",
        "return list_models()",
        "return chat_status({}, {})",
        "return chat_status([])",
        "return archive_chat({'chatId':'1700000000000001'})",
        "return set_chat_tags({'tags':[1]})",
        "return schedule_history({'limit':0})",
        "return fork_chat({'chat_id':'invalid'})",
    ] {
        fails(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn replay_checks_the_exact_operation_and_target_before_returning_plain_data() {
    let mut script = request("return pin_chat({'chat_id':'1700000000000001'})");
    let call = next(&script);
    let mut answer = json!({"kind":"pin_chat","chat_id":"1700000000000001","success":true});
    remember(&mut script, &call, answer.clone());
    done(
        &script,
        json!({"chat_id":"1700000000000001","success":true}),
    );
    answer["kind"] = json!("unpin_chat");
    remember(&mut script, &call, answer.clone());
    fails(&script, ScriptErrorCode::HistoryMismatch);
    answer["kind"] = json!("pin_chat");
    answer["chat_id"] = json!("1700000000000002");
    remember(&mut script, &call, answer);
    fails(&script, ScriptErrorCode::HistoryMismatch);
}

#[test]
fn required_workspace_options_round_trip_as_typed_calls() {
    let change = json!({"schedule_id":"job","expected_revision":2});
    for (name, options) in [
        ("add_row", json!({"body":"sample"})),
        ("list_models", json!({"agent_id":"sample"})),
        ("rename_chat", json!({"title":"sample"})),
        ("set_chat_tags", json!({"tags":[]})),
        ("get_schedule", json!({"schedule_id":"job"})),
        ("create_schedule", json!({"after":"10m"})),
        (
            "update_schedule",
            json!({"every":"1h","schedule_id":"job","expected_revision":2}),
        ),
        ("enable_schedule", change.clone()),
        ("disable_schedule", change.clone()),
        ("delete_schedule", change),
        ("fork_chat", json!({"chat_id":"1700000000000001"})),
    ] {
        let call = next(&request(&format!("return {name}({options})")));
        assert_eq!(call.function().qualified_name(), name);
    }
}

#[test]
fn stop_and_delete_require_matching_chat_receipts() {
    for (name, other) in [("stop_chat", "delete_chat"), ("delete_chat", "stop_chat")] {
        let mut script = request(&format!("return {name}('1700000000000001')"));
        let call = next(&script);
        assert_eq!(call.function().qualified_name(), name);
        let mut answer = json!({"kind":name,"chat_id":"1700000000000001"});
        remember(&mut script, &call, answer.clone());
        done(&script, json!({"chat_id":"1700000000000001"}));
        answer["kind"] = json!(other);
        remember(&mut script, &call, answer.clone());
        fails(&script, ScriptErrorCode::HistoryMismatch);
        answer["kind"] = json!(name);
        answer["chat_id"] = json!("1700000000000002");
        remember(&mut script, &call, answer);
        fails(&script, ScriptErrorCode::HistoryMismatch);
    }
}

#[test]
fn interactive_ticket_and_history_options_use_the_new_spelling() {
    assert_eq!(
        next(&request("return tickets.list()")),
        next(&request("return tickets.list({})"))
    );
    let ScriptCall::StartChat(start) = next(&request(
        "return start_chat({'prompt':'hello','copy_history':True})",
    )) else {
        panic!()
    };
    assert!(start.copy_history);
    let mut options = json!({"ticket_id":"G-1","expected_revision":3,"comment_id":"00000000-0000-4000-8000-000000000001"});
    for name in ["tickets.delete_comment", "tickets.edit_comment"] {
        if name == "tickets.edit_comment" {
            options["body"] = json!("Synthetic edit.");
        }
        let call = next(&request(&format!("return {name}({options})")));
        assert_eq!(call.function().qualified_name(), name);
    }
}

#[test]
fn interactive_calls_reject_retired_names_and_invalid_options() {
    for source in [
        "return tickets.comment_edit({})",
        "return tickets.comment_delete({})",
        "return handoff()",
        "return schedule({'after':'5m'})",
        "return create_schedule({'after':'5m','after':'10m'})",
    ] {
        fails(&request(source), ScriptErrorCode::Syntax);
    }
    for source in [
        "return tickets.list({}, {})",
        "return tickets.read()",
        "return start_chat({'prompt':'hello','fork':True})",
        "return create_schedule()",
        "return create_schedule({})",
        "return create_schedule({'after':'5m','definition':{}})",
        "return create_schedule({'after':'5m','schedule_id':'job'})",
        "return update_schedule({'schedule_id':'job','expected_revision':1,'definition':{}})",
        "return update_schedule({'schedule_id':'job','every':'1h'})",
        "return update_schedule({'expected_revision':1,'every':'1h'})",
        "return update_schedule({'schedule_id':'job','expected_revision':1,'every':'1h','extra':0})",
    ] {
        fails(&request(source), ScriptErrorCode::InvalidArgument);
    }
}

#[test]
fn recurring_schedule_uses_duration_defaults_and_replays_flat_results() {
    let mut script = request("return create_schedule({'every':'1h','expected_revision':2})");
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

    let mut script = request("return get_schedule({'schedule_id':'job'})");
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
    fails(&script, ScriptErrorCode::HistoryMismatch);
}
