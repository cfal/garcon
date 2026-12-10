//! Tests transcript anchor pages, mirroring
//! `contract/__tests__/transcript-anchor-page.test.js`. Requests and pages are
//! built as plain JSON.

use garcon_contract::chat_view::TranscriptPage;
use garcon_contract::transcript_anchor_page::{
    TranscriptAnchorPage, TranscriptAnchorRequest, TranscriptAnchorResponse,
    parse_transcript_anchor_request, parse_transcript_anchor_response,
    transcript_anchor_continuation, transcript_anchor_window,
};
use serde_json::{Value, json};

const TS: &str = "2026-01-01T00:00:00.000Z";
const VIEW: &str = "synthetic-view";
const BACKWARD: &str = "backward";
const FORWARD: &str = "forward";

fn request_value() -> Value {
    json!({ "chatId": "synthetic-chat", "direction": BACKWARD, "anchorsRemaining": 1 })
}

fn bash(ordinal: u64, tool_id: &str) -> Value {
    json!({
        "ordinal": ordinal,
        "message": { "type": "bash-tool-use", "timestamp": TS, "toolId": tool_id, "command": "true" },
    })
}

fn assistant(ordinal: u64, content: &str) -> Value {
    json!({
        "ordinal": ordinal,
        "message": { "type": "assistant-message", "timestamp": TS, "content": content },
    })
}

fn page_value() -> Value {
    json!({
        "historyState": { "kind": "complete" },
        "chatId": "synthetic-chat",
        "transcriptViewId": VIEW,
        "direction": BACKWARD,
        "watermarkOrdinal": 4,
        "lastOrdinal": 4,
        "startOrdinal": 2,
        "endOrdinal": 5,
        "anchorsRemaining": 0,
        "pageStatus": "complete",
        "messages": [bash(2, "synthetic-tool"), assistant(4, "Synthetic response")],
        "resendCandidates": [],
    })
}

/// Adds or replaces the fields of a JSON object.
fn with(base: &Value, fields: &[(&str, Value)]) -> Value {
    let mut object = base.as_object().cloned().unwrap();
    for (key, value) in fields {
        object.insert((*key).to_owned(), value.clone());
    }
    Value::Object(object)
}

fn parsed_request(value: &Value) -> TranscriptAnchorRequest {
    parse_transcript_anchor_request(value).unwrap()
}

fn parse_request(value: &Value) -> Result<TranscriptAnchorRequest, String> {
    parse_transcript_anchor_request(value).map_err(|error| error.to_string())
}

fn parse(
    request: &TranscriptAnchorRequest,
    page: &Value,
) -> Result<TranscriptAnchorResponse, String> {
    parse_transcript_anchor_response(request, page).map_err(|error| error.to_string())
}

/// Parses the page and checks that it reads back as the same JSON.
fn parses(request: &TranscriptAnchorRequest, page: &Value) -> TranscriptAnchorResponse {
    let response = parse(request, page).unwrap_or_else(|error| panic!("{page}: {error}"));
    assert_eq!(serde_json::to_value(&response).unwrap(), *page);
    response
}

fn complete(response: &TranscriptAnchorResponse) -> &TranscriptAnchorPage {
    match response {
        TranscriptAnchorResponse::Complete(page) => page,
        TranscriptAnchorResponse::Unavailable(_) => panic!("expected a complete page"),
    }
}

fn continuation(page: &TranscriptAnchorPage) -> Value {
    serde_json::to_value(transcript_anchor_continuation(page).unwrap()).unwrap()
}

fn json_of(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn accepts_fresh_view_qualified_cursors_and_zero_budget_continuations() {
    let base = request_value();
    assert_eq!(json_of(parsed_request(&base)), base);
    let fresh = with(
        &base,
        &[
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(3)),
        ],
    );
    assert_eq!(json_of(parsed_request(&fresh)), fresh);
    let next = with(
        &fresh,
        &[
            ("watermarkOrdinal", json!(4)),
            ("anchorsRemaining", json!(0)),
        ],
    );
    assert_eq!(json_of(parsed_request(&next)), next);
}

#[test]
fn rejects_malformed_requests() {
    // Infinity and NaN reach the port as null, the only form JSON gives them.
    let budgets: Vec<Value> = [-1, 0, 201]
        .into_iter()
        .map(|n| json!(n))
        .chain([json!(0.5), Value::Null, Value::Null, json!("1")])
        .collect();
    let mut invalid: Vec<Value> = vec![Value::Null, json!([]), json!({})];
    for fields in [
        vec![("chatId", json!(""))],
        vec![("direction", json!("later"))],
        vec![("cursorOrdinal", json!(3))],
        vec![
            ("cursorOrdinal", json!(0)),
            ("transcriptViewId", json!("view")),
        ],
        vec![
            ("cursorOrdinal", json!(0.5)),
            ("transcriptViewId", json!("view")),
        ],
        vec![("watermarkOrdinal", json!(4))],
        vec![
            ("watermarkOrdinal", json!(4)),
            ("transcriptViewId", json!("view")),
        ],
        vec![
            ("watermarkOrdinal", json!(4)),
            ("cursorOrdinal", json!(6)),
            ("transcriptViewId", json!("view")),
        ],
        vec![
            ("direction", json!(FORWARD)),
            ("watermarkOrdinal", json!(4)),
            ("cursorOrdinal", json!(5)),
            ("transcriptViewId", json!("view")),
        ],
        vec![("purpose", json!("background"))],
        vec![
            ("purpose", json!("activation")),
            ("direction", json!(FORWARD)),
        ],
        vec![
            ("purpose", json!("activation")),
            ("cursorOrdinal", json!(3)),
            ("transcriptViewId", json!("view")),
        ],
    ] {
        invalid.push(with(&request_value(), &fields));
    }
    invalid.extend(
        budgets
            .iter()
            .map(|budget| with(&request_value(), &[("anchorsRemaining", budget.clone())])),
    );
    assert_eq!(invalid.len(), 22);
    for value in invalid {
        let error = parse_request(&value)
            .err()
            .unwrap_or_else(|| panic!("accepted {value}"));
        assert!(
            error.contains("Invalid combined history request"),
            "{error}"
        );
    }
}

#[test]
fn validates_the_excluded_anchor_boundary_and_converts_raw_coverage_separately_from_visible_rows() {
    let request = parsed_request(&request_value());
    let page = page_value();
    let response = parses(&request, &page);
    let window = transcript_anchor_window(complete(&response)).unwrap();
    assert_eq!(
        (
            window.page_oldest_ordinal,
            window.page_newest_ordinal,
            window.next_before_ordinal,
            window.has_more,
        ),
        (2, 4, Some(2), true),
    );
    assert!(transcript_anchor_continuation(complete(&response)).is_none());
}

#[test]
fn accepts_empty_history_in_backward_direction() {
    accepts_empty_history(BACKWARD);
}

#[test]
fn accepts_empty_history_in_forward_direction() {
    accepts_empty_history(FORWARD);
}

fn accepts_empty_history(direction: &str) {
    let empty = with(
        &page_value(),
        &[
            ("direction", json!(direction)),
            ("watermarkOrdinal", json!(0)),
            ("lastOrdinal", json!(0)),
            ("startOrdinal", json!(1)),
            ("endOrdinal", json!(1)),
            ("messages", json!([])),
            ("anchorsRemaining", json!(1)),
            ("pageStatus", json!("exhausted")),
        ],
    );
    let request = parsed_request(&with(&request_value(), &[("direction", json!(direction))]));
    let response = parses(&request, &empty);
    let window: TranscriptPage = transcript_anchor_window(complete(&response)).unwrap();
    assert_eq!(
        (
            window.page_oldest_ordinal,
            window.page_newest_ordinal,
            window.next_before_ordinal,
            window.has_more,
        ),
        (0, 0, None, false),
    );
}

#[test]
fn accepts_zero_budget_empty_completion_in_backward_direction() {
    accepts_zero_budget_empty_completion(BACKWARD, 2);
}

#[test]
fn accepts_zero_budget_empty_completion_in_forward_direction() {
    accepts_zero_budget_empty_completion(FORWARD, 3);
}

fn accepts_zero_budget_empty_completion(direction: &str, edge: u64) {
    let input = with(
        &request_value(),
        &[
            ("direction", json!(direction)),
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(2)),
            ("watermarkOrdinal", json!(4)),
            ("anchorsRemaining", json!(0)),
        ],
    );
    let empty = with(
        &page_value(),
        &[
            ("direction", json!(direction)),
            ("startOrdinal", json!(edge)),
            ("endOrdinal", json!(edge)),
            ("messages", json!([])),
        ],
    );
    let response = parses(&parsed_request(&input), &empty);
    assert!(transcript_anchor_continuation(complete(&response)).is_none());
    assert!(transcript_anchor_window(complete(&response)).is_err());
}

#[test]
fn accepts_forward_exhaustion_at_a_fixed_watermark_below_the_observed_head() {
    let input = with(
        &request_value(),
        &[
            ("direction", json!(FORWARD)),
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(4)),
            ("watermarkOrdinal", json!(4)),
        ],
    );
    let empty = with(
        &page_value(),
        &[
            ("direction", json!(FORWARD)),
            ("startOrdinal", json!(5)),
            ("endOrdinal", json!(5)),
            ("messages", json!([])),
            ("lastOrdinal", json!(6)),
            ("anchorsRemaining", json!(1)),
            ("pageStatus", json!("exhausted")),
        ],
    );
    let response = parses(&parsed_request(&input), &empty);
    assert!(transcript_anchor_continuation(complete(&response)).is_none());
}

#[test]
fn preserves_zero_budget_hidden_only_partial_continuation_and_its_raw_cursor() {
    let input = with(
        &request_value(),
        &[
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(5)),
            ("watermarkOrdinal", json!(4)),
            ("anchorsRemaining", json!(0)),
        ],
    );
    let partial = with(
        &page_value(),
        &[
            ("startOrdinal", json!(3)),
            ("messages", json!([])),
            ("lastOrdinal", json!(8)),
            ("pageStatus", json!("partial")),
        ],
    );
    let response = parses(&parsed_request(&input), &partial);
    let window = transcript_anchor_window(complete(&response)).unwrap();
    assert_eq!(
        (
            window.page_oldest_ordinal,
            window.page_newest_ordinal,
            window.next_before_ordinal,
        ),
        (0, 4, Some(3)),
    );
    assert_eq!(
        continuation(complete(&response)),
        with(&input, &[("cursorOrdinal", json!(3))])
    );
}

#[test]
fn counts_provider_user_messages_as_anchors() {
    let user = with(
        &page_value(),
        &[(
            "messages",
            json!([{
                "ordinal": 4,
                "message": { "type": "user-message", "timestamp": TS, "content": "Synthetic input" },
            }]),
        )],
    );
    parses(&parsed_request(&request_value()), &user);
}

#[test]
fn accepts_wide_public_and_hidden_intervals_in_backward_direction() {
    accepts_wide_intervals(BACKWARD);
}

#[test]
fn accepts_wide_public_and_hidden_intervals_in_forward_direction() {
    accepts_wide_intervals(FORWARD);
}

fn accepts_wide_intervals(direction: &str) {
    let messages: Vec<Value> = (0..5000)
        .map(|index| bash(index + 1, &format!("tool-{index}")))
        .collect();
    let wide = with(
        &page_value(),
        &[
            ("direction", json!(direction)),
            ("startOrdinal", json!(1)),
            ("endOrdinal", json!(5001)),
            ("watermarkOrdinal", json!(5000)),
            ("lastOrdinal", json!(5000)),
            ("anchorsRemaining", json!(1)),
            ("pageStatus", json!("exhausted")),
            ("messages", Value::Array(messages.clone())),
        ],
    );
    let request = parsed_request(&with(&request_value(), &[("direction", json!(direction))]));
    parses(&request, &wide);
    let empty = parses(&request, &with(&wide, &[("messages", json!([]))]));
    assert!(complete(&empty).messages.is_empty());
    assert!(parse(&request, &with(&wide, &[("anchorsRemaining", json!(0))])).is_err());
    let mut reversed = messages.clone();
    reversed.reverse();
    assert!(parse(&request, &with(&wide, &[("messages", json!(reversed))])).is_err());
}

#[test]
fn accepts_the_formerly_width_rejected_sparse_boundary_interval() {
    let wide = with(
        &page_value(),
        &[
            ("startOrdinal", json!(2)),
            ("endOrdinal", json!(203)),
            ("watermarkOrdinal", json!(202)),
            ("lastOrdinal", json!(202)),
        ],
    );
    parses(&parsed_request(&request_value()), &wide);
}

#[test]
fn rejects_invalid_response_relations() {
    let outside = |ordinal| assistant(ordinal, "Outside span");
    let mut reversed = page_value()["messages"].as_array().unwrap().clone();
    reversed.reverse();
    let changes: Vec<Value> = [
        vec![("chatId", json!("other"))],
        vec![("direction", json!(FORWARD))],
        vec![("transcriptViewId", json!(""))],
        vec![("watermarkOrdinal", json!(3))],
        vec![("lastOrdinal", json!(3))],
        vec![("startOrdinal", json!(0))],
        vec![("startOrdinal", json!(6))],
        vec![("endOrdinal", json!(4))],
        vec![("anchorsRemaining", json!(1))],
        vec![("pageStatus", json!("exhausted"))],
        vec![("pageStatus", json!("unknown"))],
        vec![
            ("startOrdinal", json!(1)),
            ("pageStatus", json!("complete")),
        ],
        vec![("messages", json!([outside(1)]))],
        vec![("messages", json!([outside(5)]))],
        vec![("messages", json!(reversed))],
    ]
    .into_iter()
    .map(|fields| with(&page_value(), &fields))
    .collect();
    assert_eq!(changes.len(), 15);
    let request = parsed_request(&request_value());
    for change in changes {
        let error = parse(&request, &change)
            .err()
            .unwrap_or_else(|| panic!("accepted {change}"));
        assert!(error.contains("Invalid combined history page"), "{error}");
    }
}

#[test]
fn rejects_impossible_terminal_statuses_with_otherwise_valid_budgets_in_backward_direction() {
    rejects_impossible_terminal_statuses(BACKWARD, 5, 2, 5, 5);
}

#[test]
fn rejects_impossible_terminal_statuses_with_otherwise_valid_budgets_in_forward_direction() {
    rejects_impossible_terminal_statuses(FORWARD, 0, 1, 4, 1);
}

fn rejects_impossible_terminal_statuses(
    direction: &str,
    cursor: u64,
    start: u64,
    end: u64,
    edge: u64,
) {
    let input = with(
        &request_value(),
        &[
            ("direction", json!(direction)),
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(cursor)),
            ("watermarkOrdinal", json!(4)),
        ],
    );
    let partial = with(
        &page_value(),
        &[
            ("direction", json!(direction)),
            ("pageStatus", json!("partial")),
            ("startOrdinal", json!(start)),
            ("endOrdinal", json!(end)),
            ("messages", json!([])),
            ("anchorsRemaining", json!(1)),
        ],
    );
    let request = parsed_request(&input);
    parses(&request, &partial);
    let complete = parse(
        &request,
        &with(&partial, &[("pageStatus", json!("complete"))]),
    )
    .err()
    .unwrap_or_else(|| panic!("accepted a complete page with a budget left"));
    assert!(complete.contains("completion"), "{complete}");
    let exhausted = parse(
        &request,
        &with(&partial, &[("pageStatus", json!("exhausted"))]),
    )
    .err()
    .unwrap_or_else(|| panic!("accepted an exhausted page away from the edge"));
    assert!(exhausted.contains("exhaustion"), "{exhausted}");
    let stalled = parse(
        &request,
        &with(
            &partial,
            &[("startOrdinal", json!(edge)), ("endOrdinal", json!(edge))],
        ),
    )
    .err()
    .unwrap_or_else(|| panic!("accepted a partial page that makes no progress"));
    assert!(stalled.contains("partial must make progress"), "{stalled}");
    let moved = parse(&request, &with(&partial, &[("lastOrdinal", json!(3))]))
        .err()
        .unwrap_or_else(|| panic!("accepted a changed watermark"));
    assert!(moved.contains("watermark"), "{moved}");
}

#[test]
fn validates_forward_partial_continuation_contiguity_and_resend_eligibility_independently() {
    let input = with(
        &request_value(),
        &[
            ("direction", json!(FORWARD)),
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(0)),
            ("watermarkOrdinal", json!(4)),
        ],
    );
    let partial = with(
        &page_value(),
        &[
            ("direction", json!(FORWARD)),
            ("pageStatus", json!("partial")),
            ("startOrdinal", json!(1)),
            ("endOrdinal", json!(3)),
            ("messages", json!([])),
            ("anchorsRemaining", json!(1)),
        ],
    );
    let request = parsed_request(&input);
    let response = parses(&request, &partial);
    assert_eq!(
        continuation(complete(&response)),
        with(&input, &[("cursorOrdinal", json!(2))])
    );
    let gap = parse(&request, &with(&partial, &[("startOrdinal", json!(2))]))
        .err()
        .unwrap_or_else(|| panic!("accepted a page that leaves a gap"));
    assert!(gap.contains("cursor contiguity"), "{gap}");
    let candidates = json!([{ "ordinal": 1, "content": "Synthetic input", "attachmentNames": [] }]);
    let resent = parse(
        &request,
        &with(&partial, &[("resendCandidates", candidates.clone())]),
    )
    .err()
    .unwrap_or_else(|| panic!("accepted resend candidates on a continuation"));
    assert!(
        resent.contains("resend candidates on continuation"),
        "{resent}"
    );
    let initial = parsed_request(&with(
        &request_value(),
        &[
            ("direction", json!(FORWARD)),
            ("transcriptViewId", json!(VIEW)),
        ],
    ));
    let forwarded = parse(
        &initial,
        &with(&partial, &[("resendCandidates", candidates)]),
    )
    .err()
    .unwrap_or_else(|| panic!("accepted resend candidates on a forward page"));
    assert!(
        forwarded.contains("resend candidates on continuation"),
        "{forwarded}"
    );
}

#[test]
fn rejects_stale_view_changed_continuation_watermark_and_continuation_resend_candidates() {
    let input = with(
        &request_value(),
        &[
            ("transcriptViewId", json!(VIEW)),
            ("cursorOrdinal", json!(5)),
            ("watermarkOrdinal", json!(4)),
        ],
    );
    let request = parsed_request(&input);
    for fields in [
        vec![("transcriptViewId", json!("other"))],
        vec![("watermarkOrdinal", json!(5)), ("lastOrdinal", json!(5))],
        vec![(
            "resendCandidates",
            json!([{ "ordinal": 1, "content": "Synthetic", "attachmentNames": [] }]),
        )],
    ] {
        let page = with(&page_value(), &fields);
        assert!(parse(&request, &page).is_err(), "accepted {page}");
    }
}

#[test]
fn keeps_unavailable_history_separate_from_exhausted_history() {
    let unavailable = json!({
        "chatId": "synthetic-chat",
        "historyState": { "kind": "degraded", "errorCode": "LEDGER_FENCED", "retryable": false },
        "messages": [],
    });
    let request = parsed_request(&request_value());
    parses(&request, &unavailable);
    for field in [
        "pageStatus",
        "lastOrdinal",
        "startOrdinal",
        "watermarkOrdinal",
        "resendCandidates",
    ] {
        let page = with(&unavailable, &[(field, json!(0))]);
        assert!(parse(&request, &page).is_err(), "accepted {page}");
    }
}
