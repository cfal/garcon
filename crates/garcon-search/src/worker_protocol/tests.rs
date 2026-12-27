use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::chat_search::compile_chat_search_query;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::query_frames::search_frames;

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedSearch {
    text: String,
    order: TranscriptSearchOrder,
    mode: ChatSearchResultMode,
    offset: u64,
    limit: u64,
    snippet_limit: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedRows {
    frame_index: u64,
    rows: Vec<HistoricalSearchMessageRow>,
    advance_to: u64,
}

fn read<T: serde::de::DeserializeOwned>(
    function: &str,
    value: Option<&Value>,
) -> Result<T, CaseError> {
    let input = garcon_js::json::Opaque::from_value(unknown(function, value)?.into_owned());
    let wire = serde_json::to_string(&input).unwrap();
    garcon_js::json::from_str(&wire)
        .map_err(|error| CaseError::new("InputError", error.to_string()))
}

fn read_search(function: &str, input: Option<&Value>) -> Result<ReaderSearch, CaseError> {
    let value: RecordedSearch = read(function, input)?;
    Ok(ReaderSearch {
        role: None,
        started: tokio::time::Instant::now(),
        query: compile_chat_search_query(&value.text, None),
        order: value.order,
        mode: value.mode,
        offset: value.offset,
        limit: value.limit,
        snippet_limit: value.snippet_limit as usize,
    })
}

fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    match function {
        "buildReaderFrames" => {
            let frames = search_frames(
                read_search(function, args.first())?,
                read(function, args.get(1))?,
            )
            .map_err(|error| CaseError::new("Error", error.code))?;
            let wire = serde_json::to_string(&frames).unwrap();
            Ok(garcon_js::json::from_str(&wire).unwrap())
        }
        "validateReaderStart" => Ok(json!(valid_reader_request(&ReaderRequest::Search(
            ReaderFrame::SearchStart(read_search(function, args.first())?)
        )))),
        "validateReaderChunk" => Ok(json!(valid_reader_request(&ReaderRequest::Search(
            ReaderFrame::SearchAllowlistChunk {
                chunk_index: 0,
                allowed_chats: read(function, args.first())?,
                done: true,
            }
        )))),
        "validateIndexerRows" => {
            let RecordedRows {
                frame_index,
                rows,
                advance_to,
            } = read(function, args.first())?;
            Ok(json!(valid_indexer_request(&IndexerRequest::SyncRows {
                frame_index,
                rows,
                advance_to
            })))
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

#[test]
fn typed_worker_frames_match_bun() {
    let cases = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/search-worker-frames"
        ),
        dispatch,
    );
    assert_eq!(cases.total, 254);
    assert_eq!(cases.total, cases.passed);
    assert_eq!(cases.with_wildcards, 0);
}

fn search_start(query: ChatSearchQueryV1) -> ReaderRequest {
    ReaderRequest::Search(ReaderFrame::SearchStart(ReaderSearch {
        role: None,
        started: tokio::time::Instant::now(),
        query,
        order: TranscriptSearchOrder::Relevance,
        mode: ChatSearchResultMode::Page,
        offset: 0,
        limit: 20,
        snippet_limit: 3,
    }))
}

#[test]
fn bounds_expanded_literal_queries_by_encoded_bytes() {
    for punctuation in ["", "?"] {
        let line = format!(
            "{}{punctuation}",
            "\u{754c}".repeat(1_024 - punctuation.len())
        );
        let query = compile_chat_search_query("", Some(&vec![line; 8]));
        let over_budget =
            serde_json::to_vec(&query).unwrap().len() > CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES;
        assert_eq!(over_budget, punctuation == "?");
        assert_eq!(
            valid_reader_request(&search_start(query)),
            punctuation.is_empty()
        );
    }
}

#[test]
fn accepts_typed_literal_queries_and_rejects_malformed_literal_clauses() {
    let query = compile_chat_search_query("#731", None);
    assert!(valid_reader_request(&search_start(query.clone())));
    let mut empty = query.clone();
    let Some(ChatSearchClauseV1::Literal { text, .. }) = empty.clauses.first_mut() else {
        panic!("expected a literal clause");
    };
    text.clear();
    assert!(!valid_reader_request(&search_start(empty)));

    let mut prefix = query;
    let ChatSearchClauseV1::Literal { tokens, .. } = &mut prefix.clauses[0] else {
        panic!("expected a literal clause");
    };
    tokens[0].match_kind = ChatSearchTokenMatch::Prefix;
    assert!(!valid_reader_request(&search_start(prefix)));
}

#[test]
fn validates_every_indexer_event_tuple() {
    use IndexerEvent::*;
    let state = SearchChatState {
        chat_id: "chat-0001".into(),
        transcript_view_id: "view-0001".into(),
        status: SearchChatStatus::Indexed,
        indexed_through: 4,
        target_through: 4,
        last_error_code: None,
    };
    for event in [
        Opened { recreated: false },
        ChatStates {
            generation: 1,
            more: false,
            states: vec![state.clone()],
        },
        SyncAccepted {
            indexed_through: 0,
            current: false,
            stale_rows: true,
        },
        CleanupProgress {
            deleted_rows: 8,
            remaining: true,
        },
        SyncProgress {
            frame_index: 0,
            indexed_through: 4,
        },
        SyncComplete {
            state: state.clone(),
        },
        DeleteProgress { deleted_rows: 8 },
        Status {
            counts: SearchStatusCounts {
                indexed: 1,
                pending: 0,
                failed: 0,
                backlog_rows: 0,
            },
        },
        CheckpointComplete { busy: 0 },
        Ack,
        Closed,
    ] {
        assert!(valid_indexer_event(&event), "{event:?}");
    }
    for event in [
        ChatStates {
            generation: 1,
            more: false,
            states: vec![SearchChatState {
                indexed_through: 3,
                ..state
            }],
        },
        SyncAccepted {
            indexed_through: 0,
            current: true,
            stale_rows: true,
        },
        DeleteProgress { deleted_rows: 0 },
        CheckpointComplete { busy: 2 },
    ] {
        assert!(!valid_indexer_event(&event), "{event:?}");
    }
}

#[test]
fn validates_typed_reader_events_and_page_bounds() {
    use garcon_contract::chat_search::{
        ChatSearchIndexStatus, ChatSearchPage, ChatSearchResult, ChatSearchSnippet,
    };
    use garcon_js::Number;

    let identity = WorkerIdentity {
        epoch: 1,
        request_id: 1,
    };
    assert!(valid_reader_event(&ReaderEvent::Opened, identity));
    assert!(valid_reader_event(&ReaderEvent::Closed, identity));
    let hit = ChatSearchResult {
        chat_id: "chat-0001".into(),
        transcript_view_id: "view-0001".into(),
        score: Number::from(1.0),
        matched_message_count: 1,
        snippets: vec![ChatSearchSnippet {
            ordinal: 1,
            role: ChatSearchSnippetRole::User,
            timestamp: None,
            text: "alpha".into(),
        }],
    };
    let sample = SearchIndexResult {
        mode: ChatSearchResultMode::Page,
        snippet_limit: 3,
        results: vec![hit.clone()],
        page: ChatSearchPage {
            offset: 0,
            limit: 20,
            total: 1,
            has_more: false,
            next_offset: None,
        },
        index: ChatSearchIndexStatus {
            indexed_chat_count: 1,
            pending_chat_count: 0,
            failed_chat_count: 0,
            unindexed_chat_count: 0,
            unsupported_chat_count: 0,
            results_truncated: false,
            failed_chats: Vec::new(),
            failed_chats_omitted_count: 0,
        },
    };
    let valid = |result| valid_reader_event(&ReaderEvent::SearchResult(result), identity);
    assert!(valid(sample.clone()));
    for (offset, limit, total, next_offset, result_count, expected) in [
        (0, 20, 2, Some(1), 1, true),
        (0, 20, 2, Some(2), 1, false),
        (0, 20, 3, Some(2), 1, false),
        (0, 0, 1, None, 1, false),
        (9_999, 1, 10_001, Some(10_000), 1, false),
        (2, 20, 1, None, 0, true),
        (0, 1, 2, Some(1), 2, false),
    ] {
        assert_eq!(
            valid(SearchIndexResult {
                results: vec![hit.clone(); result_count],
                page: ChatSearchPage {
                    offset,
                    limit,
                    total,
                    has_more: next_offset.is_some(),
                    next_offset,
                },
                ..sample.clone()
            }),
            expected,
            "{offset}/{limit}/{total}/{next_offset:?}/{result_count}"
        );
    }

    let maximum = ChatSearchResult {
        chat_id: "c".repeat(256),
        transcript_view_id: "v".repeat(256),
        score: Number::from(-f64::MAX),
        matched_message_count: MAX_SAFE_ORDINAL,
        snippets: vec![ChatSearchSnippet {
            ordinal: MAX_SAFE_ORDINAL,
            role: ChatSearchSnippetRole::Assistant,
            timestamp: Some("t".repeat(SEARCH_TIMESTAMP_MAX_BYTES)),
            text: "\0".repeat(CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS),
        }],
    };
    let mut prefix = SearchIndexResult {
        mode: ChatSearchResultMode::Prefix,
        snippet_limit: 1,
        results: vec![maximum.clone(); 500],
        page: ChatSearchPage {
            offset: 0,
            limit: 500,
            total: 501,
            has_more: true,
            next_offset: Some(500),
        },
        ..sample
    };
    assert!(serde_json::to_vec(&prefix).unwrap().len() < MAX_FRAME_BYTES);
    assert!(valid(prefix.clone()));
    prefix.page.total = 1;
    prefix.page.has_more = false;
    prefix.page.next_offset = None;
    prefix.results = vec![maximum.clone()];
    prefix.results[0].snippets[0].timestamp = Some("t".repeat(SEARCH_TIMESTAMP_MAX_BYTES + 1));
    assert!(!valid(prefix.clone()));
    prefix.results = vec![maximum];
    prefix.results[0].snippets[0].text = "x".repeat(CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS + 1);
    assert!(!valid(prefix));
}

#[test]
fn frame_split_preserves_every_entry_in_order() {
    let input: Vec<_> = (1..=2_001)
        .rev()
        .map(|id| TranscriptSearchAllowedChat {
            chat_id: format!("{id:016}"),
            transcript_view_id: "view".into(),
            through_ordinal: id,
        })
        .collect();
    let frames = search_frames(
        ReaderSearch {
            role: None,
            started: tokio::time::Instant::now(),
            query: compile_chat_search_query("synthetic", None),
            order: TranscriptSearchOrder::Allowlist,
            mode: ChatSearchResultMode::Page,
            offset: 0,
            limit: 20,
            snippet_limit: 1,
        },
        input.clone(),
    )
    .unwrap();
    assert_eq!(frames.len(), 3);
    assert_eq!(
        frames[1],
        ReaderFrame::SearchAllowlistChunk {
            chunk_index: 0,
            allowed_chats: input[..2_000].to_vec(),
            done: false
        }
    );
    assert_eq!(
        frames[2],
        ReaderFrame::SearchAllowlistChunk {
            chunk_index: 1,
            allowed_chats: input[2_000..].to_vec(),
            done: true
        }
    );
}

#[test]
fn state_frames_keep_the_row_and_compact_byte_limits() {
    let mut states = (0..=MAX_ROWS_PER_FRAME)
        .map(|i| SearchChatState {
            chat_id: format!("{i:016}"),
            transcript_view_id: "\u{1}".repeat(256),
            status: SearchChatStatus::Indexed,
            indexed_through: 1,
            target_through: 1,
            last_error_code: None,
        })
        .collect::<Vec<_>>();
    assert!(!valid_state_page(&states, 1, false));
    states.pop();
    assert!(valid_indexer_event(&IndexerEvent::ChatStates {
        states,
        generation: 1,
        more: true
    }));
    let mut text = "x".repeat(MAX_FRAME_BYTES - 4);
    assert!(json_bytes_within(&[&text], MAX_FRAME_BYTES));
    text.push('x');
    assert!(!json_bytes_within(&[&text], MAX_FRAME_BYTES));
}
