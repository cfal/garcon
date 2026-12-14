use garcon_cases::CaseError;
use garcon_contract::{
    chat_row_contracts::{AddChatRowResponse, AddChatRowStatus, ChatRowTargetResponse},
    chat_search::{
        ChatSearchRequest, ChatSearchResponse, TranscriptSearchRebuildResponse,
        TranscriptSearchStatusResponse,
    },
    chat_tag_mutations::RecoverChatTagsResponse,
    chat_tags_contracts::SetChatTagsResponse,
    chat_title_contracts::UpdateChatTitleResponse,
    cli_presentation::{CliCustomStyle, CliPresentation},
    native_session_lookup::NativeSessionLookupResponse,
    script::ScriptCallResult,
    strict_json,
    workflow_workspace::WorkflowWorkspaceResult,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::helpers::decode_response;

type Change = (String, Option<Value>);

fn set(member: impl Into<String>, replacement: Value) -> Change {
    (member.into(), Some(replacement))
}

fn remove(member: impl Into<String>) -> Change {
    (member.into(), None)
}

fn mutated(base: Value, changes: &[Change]) -> Value {
    let mut body = base;
    for (member, replacement) in changes {
        let (parent, key) = member.rsplit_once('/').unwrap();
        match body.pointer_mut(parent).expect("the parent member exists") {
            Value::Object(fields) => match replacement {
                Some(replacement) => {
                    fields.insert(key.to_owned(), replacement.clone());
                }
                None => {
                    fields.shift_remove(key);
                }
            },
            Value::Array(items) => {
                items[key.parse::<usize>().unwrap()] = replacement.clone().unwrap();
            }
            other => panic!("{member} is inside {other}"),
        }
    }
    body
}

fn rejected<T: std::fmt::Debug>(case: impl std::fmt::Display, result: Result<T, CaseError>) {
    assert!(result.is_err(), "{case} was accepted as {result:?}");
}

fn accepted<T: DeserializeOwned + Serialize>(body: &Value) -> T {
    let decoded: T = decode_response("accepted body", body).unwrap();
    assert_eq!(json!(decoded), *body);
    decoded
}

fn confirms<T: DeserializeOwned + Serialize>(
    body: &Value,
    is_confirmation: fn(&T) -> bool,
) -> bool {
    decode_response::<T>("body", body).is_ok_and(|response| is_confirmation(&response))
}

#[test]
fn typed_native_session_lookup_responses_reject_the_recorded_invalid_bodies() {
    for body in [json!(null), json!([]), json!({})] {
        rejected(
            &body,
            decode_response::<NativeSessionLookupResponse>("body", &body),
        );
    }
    for chat_id in [
        json!("123"),
        json!(1783725900000200_u64),
        json!(""),
        json!("Ünïcödé"),
        json!("日本語雪"),
        json!(0_u64),
        json!("😀"),
        json!(-0.0),
        json!("e\u{301}"),
        json!(-1),
        json!("ı"),
        json!(0.5),
        json!("\u{212a}"),
        json!(1e+21),
        json!("\u{a0}"),
        json!(1e-07),
        json!("x".repeat(10000)),
        json!(9007199254740992_u64),
        json!("__proto__"),
        json!("constructor"),
        json!("toString"),
        json!("hasOwnProperty"),
        json!("1Ünïcödé783725900000200"),
        json!("1783725900000200Ünïcödé"),
        json!("1日本語雪783725900000200"),
        json!("1783725900000200日本語雪"),
        json!("1Ünïcödé23"),
        json!("123Ünïcödé"),
        json!("1😀783725900000200"),
        json!("1783725900000200😀"),
        json!("1日本語雪23"),
        json!("123日本語雪"),
        json!("1e\u{301}783725900000200"),
        json!("1783725900000200e\u{301}"),
        json!("1😀23"),
        json!("123😀"),
        json!("1ı783725900000200"),
        json!("1783725900000200ı"),
        json!("1e\u{301}23"),
        json!("123e\u{301}"),
        json!("1\u{212a}783725900000200"),
        json!("1783725900000200\u{212a}"),
        json!("1ı23"),
        json!("123ı"),
        json!("1\u{a0}783725900000200"),
        json!("1783725900000200\u{a0}"),
        json!("1\u{212a}23"),
        json!("123\u{212a}"),
        json!(format!("1{}783725900000200", "x".repeat(10000))),
        json!(format!("1783725900000200{}", "x".repeat(10000))),
        json!("1\u{a0}23"),
        json!("123\u{a0}"),
        json!(format!("1{}23", "x".repeat(10000))),
        json!(format!("123{}", "x".repeat(10000))),
    ] {
        let body = json!({ "chatId": chat_id });
        rejected(
            &body,
            decode_response::<NativeSessionLookupResponse>("body", &body),
        );
    }
}

#[test]
fn typed_native_session_lookup_responses_read_the_chat_id_and_ignore_other_members() {
    let body = json!({"chatId": "1783725900000200", "extra": true});
    let response: NativeSessionLookupResponse = decode_response("body", &body).unwrap();
    assert_eq!(response.chat_id.as_str(), "1783725900000200");
    for body in [
        json!({}),
        json!({"nativeSessionId": "1783725900000200"}),
        json!({"chatId": "1783725900000200 "}),
        json!({"chatId": " 1783725900000200"}),
        json!({"chatId": null}),
        json!({"chatId": true}),
        json!({"chatId": ["1783725900000200"]}),
    ] {
        rejected(
            &body,
            decode_response::<NativeSessionLookupResponse>("body", &body),
        );
    }
}

fn idle_search_status() -> Value {
    json!({
        "version": 1,
        "phase": "rebuilding",
        "chats": {"total": 0, "indexed": 0, "pending": 0, "failed": 0, "unindexed": 0},
        "queuedJobs": 0,
        "resync": null,
        "backlogRows": 0,
        "activeChat": null,
        "lastErrorCode": null,
        "updatedAt": "2026-09-08T00:00:00.000Z",
        "queryStats": {
            "served": 0, "timedOut": 0, "rejectedBusy": 0, "p50Ms": 0, "p95Ms": 0, "maxMs": 0,
            "admissionP50Ms": 0, "admissionP95Ms": 0, "admissionMaxMs": 0,
            "totalP50Ms": 0, "totalP95Ms": 0, "totalMaxMs": 0
        }
    })
}

fn search_status() -> Value {
    mutated(
        idle_search_status(),
        &[
            set(
                "/chats",
                json!({"total": 3, "indexed": 1, "pending": 1, "failed": 0, "unindexed": 1}),
            ),
            set("/queuedJobs", json!(2)),
            set("/resync", json!({"completedChats": 1, "totalChats": 3})),
            set("/backlogRows", json!(7)),
            set("/activeChat", json!({"position": 2, "total": 5})),
            set(
                "/queryStats",
                json!({
                    "served": 4, "timedOut": 1, "rejectedBusy": 2, "p50Ms": 10, "p95Ms": 20, "maxMs": 30,
                    "admissionP50Ms": 1, "admissionP95Ms": 2, "admissionMaxMs": 3,
                    "totalP50Ms": 11, "totalP95Ms": 22, "totalMaxMs": 33
                }),
            ),
        ],
    )
}

fn status_rejected(case: impl std::fmt::Display, body: &Value) {
    rejected(
        case,
        decode_response::<TranscriptSearchStatusResponse>("status", body),
    );
}

#[test]
fn typed_transcript_search_statuses_reject_the_recorded_malformed_bodies() {
    let recorded: &[(&str, &[Change])] = &[
        ("#1", &[set("/extra", json!(true))]),
        ("#2", &[set("/updatedAt", json!("2026-09-08"))]),
        ("#3", &[set("/lastErrorCode", json!("invalid code"))]),
        ("#4", &[set("/chats/extra", json!(1_u64))]),
        ("#5", &[set("/resync/completedChats", json!(4_u64))]),
        ("#6", &[set("/queryStats/served", json!(-1))]),
        ("#7", &[set("/queryStats/extra", json!(1_u64))]),
        ("#10", &[set("/version", json!(0_u64))]),
        ("#11", &[set("/phase", json!(""))]),
        ("#13", &[set("/chats/indexed", json!(0_u64))]),
        ("#14", &[set("/chats/pending", json!(0_u64))]),
        ("#15", &[set("/chats/unindexed", json!(0_u64))]),
        ("#18", &[set("/resync/totalChats", json!(0_u64))]),
        ("#21", &[set("/activeChat/total", json!(0_u64))]),
        ("#22", &[set("/updatedAt", json!(""))]),
        ("#35", &[set("/lastErrorCode", json!(""))]),
        ("#36", &[set("/chats/extra", json!(0_u64))]),
        ("#37", &[set("/queryStats/extra", json!(0_u64))]),
        ("#38", &[set("/version", json!(-0.0))]),
        ("#39", &[set("/phase", json!("Ünïcödé"))]),
        ("#41", &[set("/chats/indexed", json!(-0.0))]),
        ("#42", &[set("/chats/pending", json!(-0.0))]),
        ("#44", &[set("/chats/unindexed", json!(-0.0))]),
        ("#47", &[set("/resync/totalChats", json!(-0.0))]),
        ("#50", &[set("/activeChat/total", json!(-0.0))]),
        ("#51", &[set("/updatedAt", json!("Ünïcödé"))]),
        ("#64", &[set("/lastErrorCode", json!("Ünïcödé"))]),
        ("#65", &[set("/chats/extra", json!(-0.0))]),
        ("#66", &[set("/queryStats/extra", json!(-0.0))]),
        (
            "#67",
            &[set("/extra", json!(true)), set("/version", json!(0_u64))],
        ),
        (
            "#68",
            &[set("/extra", json!(true)), set("/phase", json!(""))],
        ),
        (
            "#69",
            &[
                set("/chats/total", json!(0_u64)),
                set("/extra", json!(true)),
            ],
        ),
    ];
    for (case, changes) in recorded {
        status_rejected(case, &mutated(search_status(), changes));
    }
    status_rejected(
        "#9",
        &mutated(idle_search_status(), &[set("/phase", json!("unknown"))]),
    );
}

#[test]
fn typed_transcript_search_statuses_require_every_member_and_refuse_unknown_ones() {
    for member in [
        "/version",
        "/phase",
        "/chats",
        "/queuedJobs",
        "/resync",
        "/backlogRows",
        "/activeChat",
        "/lastErrorCode",
        "/updatedAt",
        "/queryStats",
        "/chats/total",
        "/chats/indexed",
        "/chats/pending",
        "/chats/failed",
        "/chats/unindexed",
        "/resync/completedChats",
        "/resync/totalChats",
        "/activeChat/position",
        "/activeChat/total",
        "/queryStats/served",
        "/queryStats/timedOut",
        "/queryStats/rejectedBusy",
        "/queryStats/p50Ms",
        "/queryStats/p95Ms",
        "/queryStats/maxMs",
        "/queryStats/admissionP50Ms",
        "/queryStats/admissionP95Ms",
        "/queryStats/admissionMaxMs",
        "/queryStats/totalP50Ms",
        "/queryStats/totalP95Ms",
        "/queryStats/totalMaxMs",
    ] {
        status_rejected(member, &mutated(search_status(), &[remove(member)]));
    }
    for object in ["", "/chats", "/resync", "/activeChat", "/queryStats"] {
        let unknown = format!("{object}/unknown");
        let body = mutated(search_status(), &[set(unknown.clone(), json!(0))]);
        status_rejected(unknown, &body);
    }
    for body in [json!(null), json!([]), json!("ready")] {
        status_rejected(&body, &body);
    }
}

#[test]
fn typed_transcript_search_statuses_keep_their_limits_error_codes_and_timestamps() {
    for (member, replacement) in [
        ("/lastErrorCode", json!("SEARCH_ROW_INVALID")),
        ("/lastErrorCode", json!("A1")),
        ("/lastErrorCode", json!(format!("A{}", "9".repeat(63)))),
        ("/chats/total", json!(0)),
        ("/chats/indexed", json!(9_007_199_254_740_991_u64)),
        ("/resync/completedChats", json!(3)),
        ("/activeChat/position", json!(5)),
        ("/activeChat", json!({"position": 0, "total": 0})),
        ("/resync", json!({"completedChats": 0, "totalChats": 0})),
    ] {
        let body = mutated(search_status(), &[set(member, replacement.clone())]);
        let status: TranscriptSearchStatusResponse = accepted(&body);
        assert_eq!(json!(status).pointer(member), Some(&replacement));
    }
    for (member, replacement) in [
        ("/version", json!(0)),
        ("/version", json!(2)),
        ("/version", json!(-1)),
        ("/phase", json!("unknown")),
        ("/phase", json!(1)),
        ("/chats/total", json!(9_007_199_254_740_992_u64)),
        ("/chats/indexed", json!(9_007_199_254_740_992_u64)),
        ("/chats/indexed", json!(1.5)),
        ("/chats/indexed", json!(-1)),
        ("/queuedJobs", json!(1.5)),
        ("/queuedJobs", json!(9_007_199_254_740_992_u64)),
        ("/resync/completedChats", json!(4)),
        ("/activeChat/position", json!(6)),
        ("/resync", json!(0)),
        ("/activeChat", json!("2 of 5")),
        ("/lastErrorCode", json!("")),
        ("/lastErrorCode", json!("invalid code")),
        ("/lastErrorCode", json!("SEARCH-ROW_INVALID")),
        ("/lastErrorCode", json!("search_row_invalid")),
        ("/lastErrorCode", json!("_SEARCH")),
        ("/lastErrorCode", json!("A".repeat(65))),
        ("/lastErrorCode", json!(5)),
        ("/updatedAt", json!("")),
        ("/updatedAt", json!("2026-09-08")),
        ("/updatedAt", json!("2026-09-08T00:00:00Z")),
        ("/updatedAt", json!("2026-09-08T00:00:00.000")),
        ("/updatedAt", json!("2026-09-08T01:00:00.000+01:00")),
        ("/updatedAt", json!(0)),
        ("/queryStats/served", json!(9_007_199_254_740_992_u64)),
        ("/queryStats/p50Ms", json!(-1)),
    ] {
        status_rejected(
            member,
            &mutated(search_status(), &[set(member, replacement)]),
        );
    }
}

fn rebuild_response() -> Value {
    json!({"success": true, "status": idle_search_status()})
}

fn rebuild_rejected(case: impl std::fmt::Display, body: &Value) {
    rejected(
        case,
        decode_response::<TranscriptSearchRebuildResponse>("rebuild response", body),
    );
}

#[test]
fn typed_transcript_search_rebuild_responses_reject_the_recorded_malformed_bodies() {
    let recorded: &[(&str, &[Change])] = &[
        ("#2", &[set("/extra", json!(true))]),
        ("#3", &[set("/status/phase", json!("unknown"))]),
        ("#4", &[set("/status/version", json!(0_u64))]),
        ("#5", &[set("/status/phase", json!(""))]),
        ("#6", &[set("/status/updatedAt", json!(""))]),
        ("#7", &[set("/status/version", json!(-0.0))]),
        ("#8", &[set("/status/phase", json!("Ünïcödé"))]),
        ("#16", &[set("/status/updatedAt", json!("Ünïcödé"))]),
        (
            "#29",
            &[
                set("/status/version", json!(0_u64)),
                set("/success", json!(false)),
            ],
        ),
        (
            "#30",
            &[
                set("/status/phase", json!("")),
                set("/success", json!(false)),
            ],
        ),
        (
            "#31",
            &[
                set("/status/updatedAt", json!("")),
                set("/success", json!(false)),
            ],
        ),
        ("#32", &[set("/status/version", json!(-1))]),
        ("#33", &[set("/status/phase", json!("日本語雪"))]),
        ("#34", &[set("/status/chats/total", json!(-1))]),
        ("#35", &[set("/status/chats/indexed", json!(-1))]),
        ("#36", &[set("/status/chats/pending", json!(-1))]),
        ("#37", &[set("/status/chats/failed", json!(-1))]),
        ("#38", &[set("/status/chats/unindexed", json!(-1))]),
        ("#39", &[set("/status/queuedJobs", json!(-1))]),
        ("#40", &[set("/status/backlogRows", json!(-1))]),
        ("#41", &[set("/status/updatedAt", json!("日本語雪"))]),
        ("#42", &[set("/status/queryStats/served", json!(-1))]),
        ("#43", &[set("/status/queryStats/timedOut", json!(-1))]),
        ("#44", &[set("/status/queryStats/rejectedBusy", json!(-1))]),
        ("#45", &[set("/status/queryStats/p50Ms", json!(-1))]),
        ("#46", &[set("/status/queryStats/p95Ms", json!(-1))]),
        ("#47", &[set("/status/queryStats/maxMs", json!(-1))]),
        (
            "#48",
            &[set("/status/queryStats/admissionP50Ms", json!(-1))],
        ),
        (
            "#49",
            &[set("/status/queryStats/admissionP95Ms", json!(-1))],
        ),
        (
            "#50",
            &[set("/status/queryStats/admissionMaxMs", json!(-1))],
        ),
        ("#51", &[set("/status/queryStats/totalP50Ms", json!(-1))]),
        ("#52", &[set("/status/queryStats/totalP95Ms", json!(-1))]),
        ("#53", &[set("/status/queryStats/totalMaxMs", json!(-1))]),
        (
            "#54",
            &[
                set("/status/version", json!(-0.0)),
                set("/success", json!(false)),
            ],
        ),
        (
            "#55",
            &[
                set("/status/phase", json!("Ünïcödé")),
                set("/success", json!(false)),
            ],
        ),
        (
            "#63",
            &[
                set("/status/updatedAt", json!("Ünïcödé")),
                set("/success", json!(false)),
            ],
        ),
    ];
    for (case, changes) in recorded {
        rebuild_rejected(case, &mutated(rebuild_response(), changes));
    }
    for body in [
        mutated(rebuild_response(), &[set("/extra", json!(0))]),
        mutated(rebuild_response(), &[set("/status/extra", json!(0))]),
        mutated(rebuild_response(), &[remove("/success")]),
        mutated(rebuild_response(), &[remove("/status")]),
        mutated(rebuild_response(), &[set("/success", json!("true"))]),
        mutated(rebuild_response(), &[set("/status", json!(null))]),
    ] {
        rebuild_rejected(&body, &body);
    }
}

#[test]
fn typed_transcript_search_rebuild_responses_decode_a_refusal_without_accepting_it() {
    let response: TranscriptSearchRebuildResponse = accepted(&rebuild_response());
    assert!(response.success);
    let refused = mutated(rebuild_response(), &[set("/success", json!(false))]);
    let response: TranscriptSearchRebuildResponse = accepted(&refused);
    assert!(!response.success);
}

fn search_request() -> ChatSearchRequest {
    decode_request(
        json!({"query": "needle", "mode": "page", "offset": 0, "limit": 20, "snippetLimit": 3}),
    )
}

fn decode_request(body: Value) -> ChatSearchRequest {
    decode_response("search request", &body).unwrap()
}

fn search_page() -> Value {
    json!({
        "query": "needle",
        "mode": "page",
        "snippetLimit": 3,
        "results": [{
            "chatId": "1785337200123456",
            "transcriptViewId": "view-1",
            "score": 1.25,
            "matchedMessageCount": 2,
            "snippets": [{
                "ordinal": 84,
                "role": "assistant",
                "timestamp": "2026-09-07T00:00:00.000Z",
                "text": "the needle"
            }]
        }],
        "page": {"offset": 0, "limit": 20, "total": 1, "hasMore": false, "nextOffset": null},
        "index": {
            "indexedChatCount": 1, "pendingChatCount": 0, "failedChatCount": 0,
            "unindexedChatCount": 0, "unsupportedChatCount": 0, "resultsTruncated": false,
            "failedChats": [], "failedChatsOmittedCount": 0
        },
        "removedStaleResultCount": 0
    })
}

fn failed_chat(number: usize) -> Value {
    let digits = if number >= 20 { number + 1 } else { number };
    json!({
        "chatId": format!("17853372000000{digits:02}"),
        "transcriptViewId": format!("view-{digits}"),
        "stage": "indexing",
        "errorCode": "SEARCH_ROW_INVALID",
        "indexedThroughOrdinal": 2,
        "targetThroughOrdinal": 3,
        "recovery": "index-retry"
    })
}

fn search_index(failed: usize, count: u64, omitted: u64) -> Value {
    let failed_chats = (0..failed).map(failed_chat).collect();
    search_index_with(failed_chats, count, omitted)
}

fn search_index_with(failed_chats: Vec<Value>, count: u64, omitted: u64) -> Value {
    json!({
        "indexedChatCount": 1, "pendingChatCount": 0, "failedChatCount": count,
        "unindexedChatCount": 0, "unsupportedChatCount": 0, "resultsTruncated": false,
        "failedChats": failed_chats,
        "failedChatsOmittedCount": omitted
    })
}

fn search_rejected(case: impl std::fmt::Display, request: &ChatSearchRequest, body: &Value) {
    let response =
        decode_response::<ChatSearchResponse>("search response", body).and_then(|response| {
            response
                .validate_for(request)
                .map_err(|error| CaseError::new("Error", error.to_string()))
        });
    rejected(case, response);
}

#[test]
fn extra_search_fields_are_allowed_only_on_cli_responses() {
    for pointer in ["", "/results/0", "/results/0/snippets/0", "/index", "/page"] {
        let mut page = search_page();
        let workspace = |page: &Value| {
            serde_json::from_value::<WorkflowWorkspaceResult>(
                json!({"kind": "searchTranscripts", "page": page}),
            )
        };
        let script = |page: &Value| {
            let mut body = page.clone();
            body["kind"] = json!("search_transcripts");
            serde_json::from_value::<ScriptCallResult>(body)
        };
        workspace(&page).unwrap();
        script(&page).unwrap();
        page.pointer_mut(pointer).unwrap()["extra"] = json!(true);
        let cli: ChatSearchResponse = decode_response(pointer, &page).unwrap();
        cli.validate_for(&search_request()).unwrap();
        assert!(workspace(&page).is_err(), "{pointer}");
        assert!(script(&page).is_err(), "{pointer}");
    }
}

#[test]
fn typed_search_responses_reject_the_recorded_malformed_pages() {
    let request = search_request();
    let recorded: &[(&str, &[Change])] = &[
        (
            "3",
            &[
                set("/results/0/snippets/0/ordinal", json!(0_u64)),
                remove("/results/0/snippets/0/role"),
                remove("/results/0/snippets/0/text"),
                remove("/results/0/snippets/0/timestamp"),
            ],
        ),
        ("5", &[set("/removedStaleResultCount", json!(20_u64))]),
        ("7", &[set("/index", search_index(21, 21, 0))]),
        (
            "9",
            &[
                set("/index", search_index(1, 1, 0)),
                set("/index/failedChats/0/stage", json!("provider")),
            ],
        ),
        (
            "10",
            &[
                set("/index", search_index(1, 1, 0)),
                set("/index/failedChats/0/errorCode", json!("not bounded")),
            ],
        ),
        (
            "11",
            &[
                set("/index", search_index(1, 1, 0)),
                set("/index/failedChats/0/indexedThroughOrdinal", json!(4_u64)),
            ],
        ),
        (
            "12",
            &[
                set("/index", search_index(1, 1, 0)),
                set("/index/failedChats/0/recovery", json!("retry-source")),
            ],
        ),
        ("18", &[set("/mode", json!(""))]),
        ("24", &[set("/results/0/snippets/0/ordinal", json!(0_u64))]),
        ("25", &[set("/results/0/snippets/0/role", json!(""))]),
    ];
    for (case, changes) in recorded {
        search_rejected(case, &request, &mutated(search_page(), changes));
    }
    let fixture = decode_request(json!({"query": "fixture"}));
    let coerced_role = [
        set("/query", json!("fixture")),
        set("/results/0/chatId", json!("chat")),
        set("/results/0/matchedMessageCount", json!(1)),
        set("/results/0/score", json!(1)),
        set("/results/0/snippets/0/ordinal", json!(1)),
        set("/results/0/snippets/0/role", json!([["assistant"]])),
        set("/results/0/snippets/0/text", json!("raw role retained")),
        set("/results/0/snippets/0/timestamp", json!(null)),
        set("/results/0/transcriptViewId", json!("view")),
    ];
    search_rejected("#74", &fixture, &mutated(search_page(), &coerced_role));
    let string_coercion = [
        remove("/index"),
        remove("/page"),
        remove("/removedStaleResultCount"),
        set("/query", json!("fixture")),
        set("/results/0/chatId", json!("chat")),
        set("/results/0/matchedMessageCount", json!(1)),
        set("/results/0/score", json!(1)),
        set("/results/0/snippets/0/ordinal", json!(1)),
        set("/results/0/snippets/0/role", json!({"toString": null})),
        set(
            "/results/0/snippets/0/text",
            json!("bad role and timestamp"),
        ),
        set("/results/0/snippets/0/timestamp", json!(false)),
        set("/results/0/transcriptViewId", json!("view")),
    ];
    search_rejected("#75", &fixture, &mutated(search_page(), &string_coercion));
}

#[test]
fn typed_search_responses_reject_the_recorded_malformed_failed_chat_details() {
    let request = search_request();
    for entry in 0..7 {
        for (field, replacement) in [
            ("chatId", json!("")),
            ("transcriptViewId", json!("")),
            ("stage", json!("")),
            ("errorCode", json!("")),
            ("targetThroughOrdinal", json!(0)),
            ("recovery", json!("")),
        ] {
            let member = format!("/index/failedChats/{entry}/{field}");
            let body = mutated(
                search_page(),
                &[
                    set("/index", search_index(20, 25, 5)),
                    set(member.clone(), replacement),
                ],
            );
            search_rejected(member, &request, &body);
        }
    }
}

#[test]
fn typed_search_responses_keep_failed_chat_counts_details_and_omissions_consistent() {
    let request = search_request();
    for index in [
        search_index(20, 25, 5),
        search_index(0, 0, 0),
        search_index(1, 3, 2),
        search_index(0, 1, 1),
    ] {
        let body = mutated(search_page(), &[set("/index", index)]);
        accepted::<ChatSearchResponse>(&body);
    }
    for index in [
        search_index(21, 21, 0),
        search_index(1, 2, 0),
        search_index(1, 1, 1),
        search_index(0, 2, 0),
        search_index_with(vec![failed_chat(0), failed_chat(0)], 2, 0),
        search_index_with(vec![failed_chat(0), failed_chat(1), failed_chat(2)], 2, 0),
    ] {
        let body = mutated(search_page(), &[set("/index", index.clone())]);
        search_rejected(json!(index), &request, &body);
    }
}

#[test]
fn typed_search_responses_reject_malformed_failed_chat_details() {
    let request = search_request();
    let one_failed_chat = [set("/index", search_index(1, 1, 0))];
    for (field, replacement) in [
        ("chatId", json!("178533720000000")),
        ("chatId", json!("178533720000000x")),
        ("chatId", json!(1_785_337_200_000_000_u64)),
        ("transcriptViewId", json!("")),
        ("transcriptViewId", json!("v".repeat(513))),
        ("transcriptViewId", json!(7)),
        ("stage", json!("provider")),
        ("errorCode", json!("not bounded")),
        ("errorCode", json!("search_row_invalid")),
        ("errorCode", json!("A".repeat(65))),
        ("recovery", json!("retry-source")),
        ("indexedThroughOrdinal", json!(4)),
        ("indexedThroughOrdinal", json!(-1)),
        ("indexedThroughOrdinal", json!(1.5)),
        ("indexedThroughOrdinal", json!(9_007_199_254_740_992_u64)),
        ("targetThroughOrdinal", json!(1)),
    ] {
        let member = format!("/index/failedChats/0/{field}");
        let body = mutated(
            search_page(),
            &[one_failed_chat[0].clone(), set(member.clone(), replacement)],
        );
        search_rejected(member, &request, &body);
    }
    for member in [
        "/index/failedChats/0/chatId",
        "/index/failedChats/0/transcriptViewId",
        "/index/failedChats/0/stage",
        "/index/failedChats/0/errorCode",
        "/index/failedChats/0/indexedThroughOrdinal",
        "/index/failedChats/0/targetThroughOrdinal",
        "/index/failedChats/0/recovery",
    ] {
        let body = mutated(search_page(), &[one_failed_chat[0].clone(), remove(member)]);
        search_rejected(member, &request, &body);
    }
    for (field, replacement) in [
        ("transcriptViewId", json!(null)),
        ("transcriptViewId", json!("v".repeat(512))),
        ("indexedThroughOrdinal", json!(0)),
        ("targetThroughOrdinal", json!(0)),
        ("indexedThroughOrdinal", json!(null)),
        ("targetThroughOrdinal", json!(null)),
    ] {
        let body = mutated(
            search_page(),
            &[
                one_failed_chat[0].clone(),
                set(format!("/index/failedChats/0/{field}"), replacement),
            ],
        );
        accepted::<ChatSearchResponse>(&body);
    }
}

#[test]
fn typed_search_responses_reject_pages_that_leave_the_request_window_or_cursor() {
    let request = search_request();
    for (member, replacement) in [
        ("/query", json!("other")),
        ("/mode", json!("prefix")),
        ("/snippetLimit", json!(4)),
        ("/page/offset", json!(1)),
        ("/page/offset", json!(10_000)),
        ("/page/limit", json!(0)),
        ("/page/limit", json!(21)),
        ("/page/limit", json!(101)),
        ("/page/total", json!(0)),
        ("/page/hasMore", json!(true)),
        ("/page/nextOffset", json!(0)),
        ("/removedStaleResultCount", json!(20)),
        ("/results/0/chatId", json!("")),
        ("/results/0/transcriptViewId", json!("")),
        ("/results/0/matchedMessageCount", json!(-1)),
        ("/index/indexedChatCount", json!(9_007_199_254_740_992_u64)),
        ("/index/unsupportedChatCount", json!(-1)),
    ] {
        let body = mutated(search_page(), &[set(member, replacement)]);
        search_rejected(member, &request, &body);
    }
    for (member, replacement) in [
        ("/page/nextOffset", json!(0)),
        ("/page/nextOffset", json!(2)),
        ("/page/nextOffset", json!(21)),
        ("/page/nextOffset", json!(10_001)),
        ("/page/total", json!(10)),
    ] {
        let body = mutated(
            search_page(),
            &[
                set("/page/hasMore", json!(true)),
                set("/page/nextOffset", json!(20)),
                set(member, replacement),
            ],
        );
        search_rejected(member, &request, &body);
    }
    let more = mutated(
        search_page(),
        &[
            set("/page/hasMore", json!(true)),
            set("/page/nextOffset", json!(20)),
            set("/page/total", json!(30)),
        ],
    );
    accepted::<ChatSearchResponse>(&more);
}

#[test]
fn typed_search_responses_enforce_the_snippet_limit_and_snippet_shape() {
    let request = search_request();
    let snippet = search_page()["results"][0]["snippets"][0].clone();
    let mut overflowing = search_page();
    overflowing["results"][0]["snippets"] = Value::Array(vec![snippet.clone(); 4]);
    search_rejected(
        "four snippets under a limit of three",
        &request,
        &overflowing,
    );
    let mut full = search_page();
    full["results"][0]["snippets"] = Value::Array(vec![snippet; 3]);
    accepted::<ChatSearchResponse>(&full);
    for member in [
        "/results/0/snippets/0/ordinal",
        "/results/0/snippets/0/role",
        "/results/0/snippets/0/timestamp",
        "/results/0/snippets/0/text",
        "/results/0/chatId",
        "/results/0/transcriptViewId",
        "/results/0/score",
        "/results/0/matchedMessageCount",
        "/results/0/snippets",
        "/results",
    ] {
        let body = mutated(search_page(), &[remove(member)]);
        search_rejected(member, &request, &body);
    }
    for (member, replacement) in [
        ("/results/0/snippets/0/ordinal", json!(0)),
        ("/results/0/snippets/0/ordinal", json!(-1)),
        ("/results/0/snippets/0/ordinal", json!(1.5)),
        (
            "/results/0/snippets/0/ordinal",
            json!(9_007_199_254_740_992_u64),
        ),
        ("/results/0/snippets/0/role", json!("")),
        ("/results/0/snippets/0/role", json!("Assistant")),
        ("/results/0/snippets/0/role", json!(["assistant"])),
        ("/results/0/snippets/0/role", json!([["assistant"]])),
        ("/results/0/snippets/0/role", json!(["assistant", "user"])),
        ("/results/0/snippets/0/role", json!({"toString": null})),
        ("/results/0/snippets/0/timestamp", json!(5)),
        ("/results/0/snippets/0/text", json!(null)),
        ("/results/0/score", json!("1.25")),
    ] {
        let body = mutated(search_page(), &[set(member, replacement)]);
        search_rejected(member, &request, &body);
    }
    for (member, replacement) in [
        ("/results/0/snippets/0/timestamp", json!(null)),
        ("/results/0/snippets/0/timestamp", json!("")),
        ("/results/0/snippets/0/text", json!("")),
        ("/results/0/score", json!(1e21)),
    ] {
        let body = mutated(search_page(), &[set(member, replacement)]);
        accepted::<ChatSearchResponse>(&body);
    }
}

#[test]
fn typed_search_responses_keep_the_prefix_projection() {
    let single = decode_request(
        json!({"query": "needle", "mode": "prefix", "limit": 500, "snippetLimit": 1}),
    );
    let projection = [
        set("/mode", json!("prefix")),
        set("/snippetLimit", json!(1)),
        set("/page/limit", json!(500)),
    ];
    accepted::<ChatSearchResponse>(&mutated(search_page(), &projection));
    for (member, replacement) in [
        ("/page/offset", json!(1)),
        ("/page/limit", json!(499)),
        ("/page/limit", json!(501)),
        ("/snippetLimit", json!(3)),
    ] {
        let mut changes = projection.to_vec();
        changes.push(set(member, replacement));
        search_rejected(member, &single, &mutated(search_page(), &changes));
    }
    let several = decode_request(json!({"query": "needle", "mode": "prefix", "snippetLimit": 3}));
    let body = mutated(search_page(), &[set("/mode", json!("prefix"))]);
    search_rejected("three snippets per prefix match", &several, &body);
    let offset = decode_request(
        json!({"query": "needle", "mode": "prefix", "snippetLimit": 1, "offset": 5, "limit": 500}),
    );
    let body = mutated(
        search_page(),
        &[
            set("/mode", json!("prefix")),
            set("/snippetLimit", json!(1)),
            set("/page/offset", json!(5)),
            set("/page/limit", json!(500)),
        ],
    );
    search_rejected("a prefix page away from the start", &offset, &body);
}

fn row_target() -> Value {
    json!({"success": true, "chatId": "1787000000000000", "transcriptViewId": "view-1"})
}

#[test]
fn typed_chat_row_targets_confirm_only_successful_targets_with_nonempty_ids() {
    for (body, expected) in [
        (row_target(), true),
        (mutated(row_target(), &[set("/extra", json!(1))]), true),
        (mutated(row_target(), &[set("/chatId", json!(" "))]), true),
        (
            mutated(
                row_target(),
                &[set("/transcriptViewId", json!("v".repeat(513)))],
            ),
            true,
        ),
        (
            mutated(row_target(), &[set("/success", json!(false))]),
            false,
        ),
        (mutated(row_target(), &[set("/chatId", json!(""))]), false),
    ] {
        assert_eq!(
            confirms::<ChatRowTargetResponse>(&body, ChatRowTargetResponse::is_confirmation),
            expected,
            "{body}"
        );
    }
    let target: ChatRowTargetResponse = accepted(&row_target());
    assert_eq!(target.chat_id, "1787000000000000");
    for member in ["/success", "/chatId", "/transcriptViewId"] {
        let body = mutated(row_target(), &[remove(member)]);
        rejected(
            member,
            decode_response::<ChatRowTargetResponse>("row target", &body),
        );
    }
    for body in [
        mutated(row_target(), &[set("/transcriptViewId", json!(""))]),
        mutated(row_target(), &[set("/chatId", json!(1))]),
        mutated(row_target(), &[set("/success", json!("true"))]),
        json!(null),
    ] {
        rejected(
            &body,
            decode_response::<ChatRowTargetResponse>("row target", &body),
        );
    }
}

fn added_row() -> Value {
    json!({
        "success": true,
        "commandType": "chat-row-add",
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": "1787000000000000",
        "transcriptViewId": "view-1",
        "ordinal": 7,
        "presentation": {"style": "info"},
        "format": "markdown",
        "disclosure": "collapsed",
        "status": "duplicate",
        "timestamp": "2026-08-18T00:00:00.000Z"
    })
}

fn added_row_rejected(case: impl std::fmt::Display, body: &Value) {
    rejected(
        case,
        decode_response::<AddChatRowResponse>("add-row response", body),
    );
}

#[test]
fn typed_add_row_responses_decode_every_presentation_and_status() {
    for (presentation, expected) in [
        (json!({"style": "info"}), CliPresentation::Info),
        (json!({"style": "notice"}), CliPresentation::Notice),
        (json!({"style": "error"}), CliPresentation::Error),
        (
            json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}),
            CliPresentation::Custom {
                custom_style: CliCustomStyle {
                    light_accent: "#7c3aed".into(),
                    dark_accent: "#c4b5fd".into(),
                },
            },
        ),
    ] {
        let body = mutated(added_row(), &[set("/presentation", presentation)]);
        let response: AddChatRowResponse = accepted(&body);
        assert_eq!(response.presentation, expected);
    }
    let appended = mutated(added_row(), &[set("/status", json!("appended"))]);
    let response: AddChatRowResponse = accepted(&appended);
    assert_eq!(response.status, AddChatRowStatus::Appended);
    let response: AddChatRowResponse = accepted(&added_row());
    assert_eq!(response.status, AddChatRowStatus::Duplicate);
}

#[test]
fn typed_add_row_responses_reject_malformed_presentations() {
    for presentation in [
        json!({"style": "custom"}),
        json!({"style": "custom", "customStyle": null}),
        json!({"style": "custom", "customStyle": {}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed"}}),
        json!({"style": "custom", "customStyle": {"darkAccent": "#c4b5fd"}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7C3AED", "darkAccent": "#c4b5fd"}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "7c3aed", "darkAccent": "#c4b5fd"}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3a", "darkAccent": "#c4b5fd"}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aedd", "darkAccent": "#c4b5fd"}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aeg", "darkAccent": "#c4b5fd"}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd", "extra": 1}}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}, "extra": 1}),
        json!({"style": "info", "customStyle": null}),
        json!({"style": "info", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}),
        json!({"style": "notice", "customStyle": {}}),
        json!({"style": "info", "extra": 1}),
        json!({}),
        json!({"style": "verbose"}),
        json!("info"),
        json!(null),
    ] {
        let body = mutated(added_row(), &[set("/presentation", presentation.clone())]);
        added_row_rejected(presentation, &body);
    }
}

#[test]
fn typed_add_row_responses_reject_malformed_acceptances() {
    for (member, replacement) in [
        ("/ordinal", json!(0)),
        ("/ordinal", json!(-1)),
        ("/ordinal", json!(1.5)),
        ("/ordinal", json!(9_007_199_254_740_992_u64)),
        ("/ordinal", json!("7")),
        ("/status", json!("accepted")),
        ("/commandType", json!("agent-run")),
        ("/format", json!("html")),
        ("/disclosure", json!("hidden")),
        ("/timestamp", json!("")),
        ("/timestamp", json!(7)),
        ("/clientRequestId", json!(1)),
    ] {
        let body = mutated(added_row(), &[set(member, replacement)]);
        added_row_rejected(member, &body);
    }
    for member in [
        "/success",
        "/commandType",
        "/clientRequestId",
        "/clientMessageId",
        "/chatId",
        "/transcriptViewId",
        "/ordinal",
        "/presentation",
        "/format",
        "/disclosure",
        "/status",
        "/timestamp",
    ] {
        let body = mutated(added_row(), &[remove(member)]);
        added_row_rejected(member, &body);
    }
}

#[test]
fn typed_add_row_responses_confirm_only_successful_acceptances_with_nonempty_ids() {
    for (body, expected) in [
        (added_row(), true),
        (mutated(added_row(), &[set("/extra", json!(1))]), true),
        (
            mutated(added_row(), &[set("/success", json!(false))]),
            false,
        ),
        (
            mutated(added_row(), &[set("/clientRequestId", json!(""))]),
            false,
        ),
        (
            mutated(added_row(), &[set("/clientMessageId", json!(""))]),
            false,
        ),
        (mutated(added_row(), &[set("/chatId", json!(""))]), false),
        (
            mutated(added_row(), &[set("/transcriptViewId", json!(""))]),
            false,
        ),
    ] {
        assert_eq!(
            confirms::<AddChatRowResponse>(&body, AddChatRowResponse::is_confirmation),
            expected,
            "{body}"
        );
    }
}

fn title_update() -> Value {
    json!({"success": true, "chatId": "chat-a", "title": "New title", "changed": false})
}

#[test]
fn typed_title_updates_confirm_only_successful_canonical_titles() {
    for (body, expected) in [
        (title_update(), true),
        (
            mutated(title_update(), &[set("/changed", json!(true))]),
            true,
        ),
        (
            mutated(title_update(), &[set("/title", json!("\u{130}"))]),
            true,
        ),
        (
            mutated(title_update(), &[set("/success", json!(false))]),
            false,
        ),
        (mutated(title_update(), &[set("/chatId", json!(""))]), false),
        (
            mutated(title_update(), &[set("/chatId", json!(" "))]),
            false,
        ),
        (
            mutated(title_update(), &[set("/chatId", json!("\u{a0}"))]),
            false,
        ),
        (
            mutated(title_update(), &[set("/chatId", json!(" chat-a"))]),
            false,
        ),
        (
            mutated(title_update(), &[set("/chatId", json!("chat-a "))]),
            false,
        ),
        (mutated(title_update(), &[set("/title", json!(""))]), false),
        (mutated(title_update(), &[set("/title", json!(" "))]), false),
        (
            mutated(title_update(), &[set("/title", json!(" New title"))]),
            false,
        ),
        (
            mutated(title_update(), &[set("/title", json!("New title "))]),
            false,
        ),
    ] {
        assert_eq!(
            confirms::<UpdateChatTitleResponse>(&body, UpdateChatTitleResponse::is_confirmation),
            expected,
            "{body}"
        );
    }
    let response: UpdateChatTitleResponse = accepted(&title_update());
    assert_eq!(response.title, "New title");
    for body in [
        mutated(title_update(), &[set("/extra", json!(true))]),
        mutated(title_update(), &[remove("/success")]),
        mutated(title_update(), &[remove("/chatId")]),
        mutated(title_update(), &[remove("/title")]),
        mutated(title_update(), &[remove("/changed")]),
        mutated(title_update(), &[set("/chatId", json!(5))]),
        mutated(title_update(), &[set("/changed", json!("false"))]),
        json!(null),
    ] {
        rejected(
            &body,
            decode_response::<UpdateChatTitleResponse>("title update", &body),
        );
    }
}

fn tag_state(tags: Value) -> Value {
    json!({"success": true, "chatId": "chat-a", "tags": tags, "changed": true})
}

#[test]
fn typed_tag_states_confirm_only_successful_canonical_tags_for_a_canonical_chat() {
    for (tags, expected) in [
        (json!(["ops", "review-needed"]), true),
        (json!([]), true),
        (json!(["Review Needed"]), false),
        (json!(["ops", ""]), false),
        (json!(["ops "]), false),
        (json!(["o_p_s"]), false),
        (json!(["ops", "ops"]), false),
        (json!(["ops", "OPS"]), false),
        (json!(["review-needed", "ops"]), false),
        (json!(["ops", 1]), false),
        (json!(["ops", null]), false),
        (json!("ops"), false),
        (json!(null), false),
    ] {
        let body = tag_state(tags.clone());
        assert_eq!(
            confirms::<SetChatTagsResponse>(&body, SetChatTagsResponse::is_confirmation),
            expected,
            "{body}"
        );
    }
    for (body, expected) in [
        (tag_state(json!(["ops"])), true),
        (
            mutated(
                tag_state(json!(["ops"])),
                &[set("/chatId", json!("\u{dc}n\u{ef}c\u{f6}d\u{e9}"))],
            ),
            true,
        ),
        (
            mutated(tag_state(json!([])), &[set("/changed", json!(false))]),
            true,
        ),
        (
            mutated(tag_state(json!(["ops"])), &[set("/success", json!(false))]),
            false,
        ),
        (
            mutated(tag_state(json!(["ops"])), &[set("/chatId", json!(""))]),
            false,
        ),
        (
            mutated(tag_state(json!(["ops"])), &[set("/chatId", json!(" "))]),
            false,
        ),
        (
            mutated(
                tag_state(json!(["ops"])),
                &[set("/chatId", json!("\u{a0}"))],
            ),
            false,
        ),
        (
            mutated(
                tag_state(json!(["ops"])),
                &[set("/chatId", json!(" chat-a"))],
            ),
            false,
        ),
        (
            mutated(
                tag_state(json!(["ops"])),
                &[set("/chatId", json!("chat-a "))],
            ),
            false,
        ),
    ] {
        assert_eq!(
            confirms::<SetChatTagsResponse>(&body, SetChatTagsResponse::is_confirmation),
            expected,
            "{body}"
        );
    }
    let response: SetChatTagsResponse = accepted(&tag_state(json!(["ops", "review-needed"])));
    assert_eq!(response.tags, ["ops", "review-needed"]);
    for body in [
        mutated(tag_state(json!(["ops"])), &[set("/extra", json!(true))]),
        mutated(tag_state(json!(["ops"])), &[remove("/success")]),
        mutated(tag_state(json!(["ops"])), &[remove("/chatId")]),
        mutated(tag_state(json!(["ops"])), &[remove("/tags")]),
        mutated(tag_state(json!(["ops"])), &[remove("/changed")]),
        mutated(tag_state(json!(["ops"])), &[set("/success", json!("true"))]),
        mutated(tag_state(json!(["ops"])), &[set("/chatId", json!(5))]),
        json!(null),
    ] {
        rejected(
            &body,
            decode_response::<SetChatTagsResponse>("tag state", &body),
        );
    }
}

fn tag_recovery(tags: Value) -> Value {
    json!({"success": true, "chatId": "chat-1", "tags": tags})
}

#[test]
fn typed_tag_recoveries_confirm_only_successful_canonical_tags() {
    for (body, expected) in [
        (tag_recovery(json!(["ready"])), true),
        (tag_recovery(json!([])), true),
        (
            mutated(tag_recovery(json!(["ready"])), &[set("/chatId", json!(""))]),
            true,
        ),
        (
            mutated(
                tag_recovery(json!(["ready"])),
                &[set("/chatId", json!("\u{65e5}\u{672c}\u{8a9e}\u{96ea}"))],
            ),
            true,
        ),
        (
            mutated(
                tag_recovery(json!(["ready"])),
                &[set("/success", json!(false))],
            ),
            false,
        ),
        (tag_recovery(json!(["Ready"])), false),
        (tag_recovery(json!([""])), false),
        (tag_recovery(json!(["ready", "ready"])), false),
        (tag_recovery(json!(["z", "a"])), false),
        (tag_recovery(json!(["ready", 1])), false),
        (tag_recovery(json!("ready")), false),
        (
            mutated(
                tag_recovery(json!(["ready"])),
                &[set("/extra", json!(true))],
            ),
            false,
        ),
        (
            mutated(tag_recovery(json!(["ready"])), &[remove("/tags")]),
            false,
        ),
        (
            mutated(tag_recovery(json!(["ready"])), &[remove("/chatId")]),
            false,
        ),
        (
            mutated(tag_recovery(json!(["ready"])), &[remove("/success")]),
            false,
        ),
        (
            mutated(tag_recovery(json!(["ready"])), &[set("/chatId", json!(5))]),
            false,
        ),
        (json!(null), false),
    ] {
        assert_eq!(
            confirms::<RecoverChatTagsResponse>(&body, |recovery| recovery.success),
            expected,
            "{body}"
        );
    }
    let response: RecoverChatTagsResponse = accepted(&tag_recovery(json!(["ready"])));
    assert_eq!(response.chat_id, "chat-1");
}

const STATUS_FIELDS: &[&str] = &[
    "version",
    "phase",
    "chats",
    "queuedJobs",
    "resync",
    "backlogRows",
    "activeChat",
    "lastErrorCode",
    "updatedAt",
    "queryStats",
];
const CHAT_COUNT_FIELDS: &[&str] = &["total", "indexed", "pending", "failed", "unindexed"];
const RESYNC_FIELDS: &[&str] = &["completedChats", "totalChats"];
const ACTIVE_CHAT_FIELDS: &[&str] = &["position", "total"];
const QUERY_STAT_FIELDS: &[&str] = &[
    "served",
    "timedOut",
    "rejectedBusy",
    "p50Ms",
    "p95Ms",
    "maxMs",
    "admissionP50Ms",
    "admissionP95Ms",
    "admissionMaxMs",
    "totalP50Ms",
    "totalP95Ms",
    "totalMaxMs",
];
const RESULT_FIELDS: &[&str] = &[
    "chatId",
    "transcriptViewId",
    "score",
    "matchedMessageCount",
    "snippets",
];
const SNIPPET_FIELDS: &[&str] = &["ordinal", "role", "timestamp", "text"];
const PAGE_FIELDS: &[&str] = &["offset", "limit", "total", "hasMore", "nextOffset"];
const INDEX_FIELDS: &[&str] = &[
    "indexedChatCount",
    "pendingChatCount",
    "failedChatCount",
    "unindexedChatCount",
    "unsupportedChatCount",
    "resultsTruncated",
    "failedChats",
    "failedChatsOmittedCount",
];
const FAILED_CHAT_FIELDS: &[&str] = &[
    "chatId",
    "transcriptViewId",
    "stage",
    "errorCode",
    "indexedThroughOrdinal",
    "targetThroughOrdinal",
    "recovery",
];
const ADD_ROW_FIELDS: &[&str] = &[
    "success",
    "commandType",
    "clientRequestId",
    "clientMessageId",
    "chatId",
    "transcriptViewId",
    "ordinal",
    "presentation",
    "format",
    "disclosure",
    "status",
    "timestamp",
];

fn positional(body: &Value, fields: &[&str]) -> Value {
    Value::Array(fields.iter().map(|field| body[field].clone()).collect())
}

fn strict_text_decode<T: DeserializeOwned>(body: &Value) -> Result<T, CaseError> {
    let text = serde_json::to_string(body).map_err(|_| CaseError::unhandled("strict text"))?;
    let parsed: Value = garcon_js::json::from_str_in_transcript_envelope(&text)
        .map_err(|error| CaseError::new("Error", error.to_string()))?;
    strict_json::decode(&parsed)
        .map_err(|_| CaseError::new("Error", "strict response does not decode"))
}

fn refuse_strict<T: DeserializeOwned>(body: &Value) {
    assert!(
        decode_response::<T>("strict response", body).is_err(),
        "{body} was accepted through the value path"
    );
    assert!(
        strict_text_decode::<T>(body).is_err(),
        "{body} was accepted through the text path"
    );
}

fn accept_strict<T: DeserializeOwned + Serialize>(body: &Value) -> T {
    let value: T = decode_response("strict response", body).unwrap();
    let text: T = strict_text_decode(body).unwrap();
    assert_eq!(
        serde_json::to_string(&value).unwrap(),
        serde_json::to_string(&text).unwrap()
    );
    value
}

fn order_state() -> Value {
    json!({
        "success": true,
        "chatId": "chat-a",
        "orderGroup": "pinned",
        "isPinned": true,
        "isArchived": false,
        "changed": false
    })
}

fn parent_state() -> Value {
    json!({
        "success": true,
        "chatId": "1783725900000200",
        "parentChatId": null,
        "changed": false
    })
}

fn native_lookup() -> Value {
    json!({"chatId": "1783725900000200"})
}

#[test]
fn strict_response_decoders_refuse_all_27_array_positions() {
    let mut covered = 0;
    let mut variants = 0;
    {
        let body = positional(
            &order_state(),
            &[
                "success",
                "chatId",
                "orderGroup",
                "isPinned",
                "isArchived",
                "changed",
            ],
        );

        refuse_strict::<garcon_contract::chat_order_contracts::SetChatOrderStateResponse>(&body);
        covered += 1;
    }
    {
        let body = positional(
            &parent_state(),
            &["success", "chatId", "parentChatId", "changed"],
        );

        refuse_strict::<garcon_contract::chat_parent_contracts::SetChatParentResponse>(&body);
        covered += 1;
    }
    {
        let body = positional(
            &tag_state(json!(["ops", "review-needed"])),
            &["success", "chatId", "tags", "changed"],
        );

        refuse_strict::<SetChatTagsResponse>(&body);
        covered += 1;
    }
    {
        let body = positional(
            &tag_recovery(json!(["ready"])),
            &["success", "chatId", "tags"],
        );

        refuse_strict::<RecoverChatTagsResponse>(&body);
        covered += 1;
    }
    {
        let body = positional(&title_update(), &["success", "chatId", "title", "changed"]);

        refuse_strict::<UpdateChatTitleResponse>(&body);
        covered += 1;
    }
    {
        let body = positional(&row_target(), &["success", "chatId", "transcriptViewId"]);

        refuse_strict::<ChatRowTargetResponse>(&body);
        covered += 1;
    }
    for body in [
        positional(&added_row(), ADD_ROW_FIELDS),
        mutated(added_row(), &[set("/presentation", json!(["info"]))]),
        mutated(
            added_row(),
            &[
                set(
                    "/presentation",
                    json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}),
                ),
                set("/presentation/customStyle", json!(["#7c3aed", "#c4b5fd"])),
            ],
        ),
    ] {
        refuse_strict::<AddChatRowResponse>(&body);
        covered += 1;
    }
    {
        let body = mutated(
            added_row(),
            &[set(
                "/presentation",
                json!(["custom", {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}]),
            )],
        );

        refuse_strict::<AddChatRowResponse>(&body);
        variants += 1;
    }
    {
        let body = positional(&native_lookup(), &["chatId"]);

        refuse_strict::<NativeSessionLookupResponse>(&body);
        covered += 1;
    }
    let status = search_status();
    for body in [
        positional(&status, STATUS_FIELDS),
        mutated(
            status.clone(),
            &[set(
                "/chats",
                positional(&status["chats"], CHAT_COUNT_FIELDS),
            )],
        ),
        mutated(
            status.clone(),
            &[set("/resync", positional(&status["resync"], RESYNC_FIELDS))],
        ),
        mutated(
            status.clone(),
            &[set(
                "/activeChat",
                positional(&status["activeChat"], ACTIVE_CHAT_FIELDS),
            )],
        ),
        mutated(
            status.clone(),
            &[set(
                "/queryStats",
                positional(&status["queryStats"], QUERY_STAT_FIELDS),
            )],
        ),
    ] {
        refuse_strict::<TranscriptSearchStatusResponse>(&body);
        covered += 1;
    }
    let rebuild = rebuild_response();
    let rebuild_status = rebuild["status"].clone();
    for body in [
        positional(&rebuild, &["success", "status"]),
        mutated(
            rebuild.clone(),
            &[set("/status", positional(&status, STATUS_FIELDS))],
        ),
        mutated(
            rebuild.clone(),
            &[set(
                "/status/chats",
                positional(&rebuild_status["chats"], CHAT_COUNT_FIELDS),
            )],
        ),
        mutated(
            rebuild.clone(),
            &[set(
                "/status/resync",
                positional(&status["resync"], RESYNC_FIELDS),
            )],
        ),
        mutated(
            rebuild.clone(),
            &[set(
                "/status/activeChat",
                positional(&status["activeChat"], ACTIVE_CHAT_FIELDS),
            )],
        ),
        mutated(
            rebuild.clone(),
            &[set(
                "/status/queryStats",
                positional(&status["queryStats"], QUERY_STAT_FIELDS),
            )],
        ),
    ] {
        refuse_strict::<TranscriptSearchRebuildResponse>(&body);
        covered += 1;
    }
    let page = mutated(search_page(), &[set("/index", search_index(1, 1, 0))]);
    for body in [
        positional(
            &page,
            &[
                "query",
                "mode",
                "snippetLimit",
                "results",
                "page",
                "index",
                "removedStaleResultCount",
            ],
        ),
        mutated(
            page.clone(),
            &[set(
                "/results/0",
                positional(&page["results"][0], RESULT_FIELDS),
            )],
        ),
        mutated(
            page.clone(),
            &[set(
                "/results/0/snippets/0",
                positional(&page["results"][0]["snippets"][0], SNIPPET_FIELDS),
            )],
        ),
        mutated(
            page.clone(),
            &[set("/page", positional(&page["page"], PAGE_FIELDS))],
        ),
        mutated(
            page.clone(),
            &[set("/index", positional(&page["index"], INDEX_FIELDS))],
        ),
        mutated(
            page.clone(),
            &[set(
                "/index/failedChats/0",
                positional(&page["index"]["failedChats"][0], FAILED_CHAT_FIELDS),
            )],
        ),
    ] {
        refuse_strict::<ChatSearchResponse>(&body);
        covered += 1;
    }
    assert_eq!((covered, variants), (27, 1));
}

#[test]
fn strict_response_decoders_refuse_all_unit_variant_object_positions() {
    let mut covered = 0;
    let mut variants = 0;
    {
        let body = mutated(
            order_state(),
            &[set("/orderGroup", json!({"pinned": null}))],
        );

        refuse_strict::<garcon_contract::chat_order_contracts::SetChatOrderStateResponse>(&body);
        covered += 1;
    }
    for body in [
        mutated(
            added_row(),
            &[set("/commandType", json!({"chat-row-add": null}))],
        ),
        mutated(added_row(), &[set("/format", json!({"markdown": null}))]),
        mutated(
            added_row(),
            &[set("/disclosure", json!({"collapsed": null}))],
        ),
        mutated(added_row(), &[set("/status", json!({"duplicate": null}))]),
        mutated(
            added_row(),
            &[set("/presentation/style", json!({"info": null}))],
        ),
    ] {
        refuse_strict::<AddChatRowResponse>(&body);
        covered += 1;
    }
    {
        let body = mutated(
            added_row(),
            &[
                set(
                    "/presentation",
                    json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}),
                ),
                set("/presentation/style", json!({"custom": null})),
            ],
        );

        refuse_strict::<AddChatRowResponse>(&body);
        variants += 1;
    }
    {
        let body = mutated(
            search_status(),
            &[set("/phase", json!({"rebuilding": null}))],
        );

        refuse_strict::<TranscriptSearchStatusResponse>(&body);
        covered += 1;
    }
    {
        let body = mutated(
            rebuild_response(),
            &[set("/status/phase", json!({"rebuilding": null}))],
        );

        refuse_strict::<TranscriptSearchRebuildResponse>(&body);
        covered += 1;
    }
    {
        let body = mutated(search_page(), &[set("/mode", json!({"page": null}))]);

        refuse_strict::<ChatSearchResponse>(&body);
        covered += 1;
    }
    assert_eq!((covered, variants), (9, 1));
}

#[test]
fn strict_response_status_version_accepts_one_as_integer_or_double() {
    for variant in ["1", "1.0", "1e0"] {
        let text = serde_json::to_string(&search_status()).unwrap().replacen(
            "\"version\":1",
            &format!("\"version\":{variant}"),
            1,
        );
        let parsed: Value = garcon_js::json::from_str_in_transcript_envelope(&text).unwrap();
        let status: TranscriptSearchStatusResponse = strict_json::decode(&parsed).unwrap();
        assert_eq!(status.status.version, 1);
    }
    for variant in ["0", "1.5", "2"] {
        let text = serde_json::to_string(&search_status()).unwrap().replacen(
            "\"version\":1",
            &format!("\"version\":{variant}"),
            1,
        );
        let parsed: Value = garcon_js::json::from_str_in_transcript_envelope(&text).unwrap();
        assert!(strict_json::decode::<TranscriptSearchStatusResponse>(&parsed).is_err());
    }
    let mut body = search_status();
    body["version"] = json!(1.0);
    assert_eq!(
        accept_strict::<TranscriptSearchStatusResponse>(&body)
            .status
            .version,
        1
    );
    let text = serde_json::to_string(&rebuild_response())
        .unwrap()
        .replacen("\"version\":1", "\"version\":1.0", 1);
    let parsed: Value = garcon_js::json::from_str_in_transcript_envelope(&text).unwrap();
    let rebuild: TranscriptSearchRebuildResponse = strict_json::decode(&parsed).unwrap();
    assert_eq!(rebuild.status.status.version, 1);
}

#[test]
fn strict_response_decoders_preserve_required_nullable_members() {
    let page = mutated(search_page(), &[set("/index", search_index(1, 1, 0))]);
    {
        let body = parent_state();

        accept_strict::<garcon_contract::chat_parent_contracts::SetChatParentResponse>(&body);
    }
    {
        let body = mutated(parent_state(), &[remove("/parentChatId")]);

        refuse_strict::<garcon_contract::chat_parent_contracts::SetChatParentResponse>(&body);
    }
    for member in ["resync", "activeChat", "lastErrorCode"] {
        let pointer = format!("/{member}");
        let body = mutated(search_status(), &[set(pointer.clone(), json!(null))]);
        accept_strict::<TranscriptSearchStatusResponse>(&body);
        let body = mutated(search_status(), &[remove(pointer)]);
        refuse_strict::<TranscriptSearchStatusResponse>(&body);
    }
    {
        let body = mutated(
            search_page(),
            &[set("/results/0/snippets/0/timestamp", json!(null))],
        );

        accept_strict::<ChatSearchResponse>(&body);
    }
    {
        let body = mutated(search_page(), &[remove("/results/0/snippets/0/timestamp")]);

        refuse_strict::<ChatSearchResponse>(&body);
    }
    for member in [
        "transcriptViewId",
        "indexedThroughOrdinal",
        "targetThroughOrdinal",
    ] {
        let pointer = format!("/index/failedChats/0/{member}");
        let body = mutated(page.clone(), &[set(pointer.clone(), json!(null))]);
        accept_strict::<ChatSearchResponse>(&body);
        let body = mutated(page.clone(), &[remove(pointer)]);
        refuse_strict::<ChatSearchResponse>(&body);
    }
    {
        let body = mutated(search_page(), &[set("/page/nextOffset", json!(null))]);

        accept_strict::<ChatSearchResponse>(&body);
    }
    {
        let body = mutated(page.clone(), &[remove("/page/nextOffset")]);

        refuse_strict::<ChatSearchResponse>(&body);
    }
    for presentation in [
        json!({"style": "info", "customStyle": null}),
        json!({"style": "custom", "customStyle": null}),
    ] {
        let body = mutated(added_row(), &[set("/presentation", presentation)]);
        refuse_strict::<AddChatRowResponse>(&body);
    }
}
