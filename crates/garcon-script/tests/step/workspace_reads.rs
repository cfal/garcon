use garcon_contract::{
    chat_search::ChatSearchSort,
    script::{
        SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode, ScriptOutcome,
        ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, ScriptValue,
    },
    workspace_reads::{ReadChatRequest, SearchTranscriptsRequest},
};
use garcon_js::json::from_slice;
use garcon_script::{Interrupt, step};
use serde_json::{Value, json};

fn request(source: &str) -> ScriptStepRequest {
    ScriptStepRequest {
        version: SCRIPT_VERSION,
        source: source.into(),
        profile: ScriptProfile::Interactive {
            persist: None,
            args: None,
        },
        answers: Vec::new(),
    }
}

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
        "return search_transcripts('needle', {filter='title:sample', limit=5, snippet_limit=1})",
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
            "matchedMessageCount":3,"snippets":[{"ordinal":4,"role":"assistant","text":"Synthetic needle"}]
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
        "return read_chat('1700000000000001', {ordinal=3, before=1, after=1, transcript_view_id='view-a'})",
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
fn reads_reject_scope_and_malformed_options_in_lua_and_on_the_wire() {
    for source in [
        "return read_chat('1700000000000001', {before=1})",
        "return read_chat('1700000000000001', {ordinal=1, limit=1})",
        "return read_chat('1700000000000001', {ordinal=1, after=101})",
        "return read_chat('1700000000000001', {origin='forged'})",
        "return read_chat('1700000000000001', {included_categories={'tools'}})",
        "return search_transcripts('needle', {limit=101})",
        "return search_transcripts('needle', {scope='forged'})",
    ] {
        fails(&request(source), ScriptErrorCode::InvalidArgument);
    }
    for wire in [
        json!({"kind":"search_transcripts","query":"needle","sort":"relevance","limit":5,"offset":0,"snippetLimit":1,"origin":"forged"}),
        json!({"kind":"search_transcripts","query":"needle","sort":"created","limit":5,"offset":0,"snippetLimit":1}),
        json!({"kind":"read_chat","chatId":"1700000000000001","origin":"forged"}),
        json!({"kind":"read_chat","chatId":"1700000000000001","ordinal":1,"limit":1}),
    ] {
        assert!(
            serde_json::from_value::<ScriptCall>(wire.clone()).is_err(),
            "{wire}"
        );
    }
}
