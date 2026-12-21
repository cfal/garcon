use garcon_cases::{CaseError, replay, round_tripped, text, unknown};
use garcon_contract::{chat_filter_query, chat_search};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::helpers::decode_response;

fn typed<T: DeserializeOwned>(function: &str, value: &Value) -> Result<T, CaseError> {
    serde_json::from_value(value.clone()).map_err(|_| CaseError::unhandled(function))
}

fn result(value: impl Serialize) -> Value {
    garcon_js::json::from_str(&serde_json::to_string(&value).unwrap()).unwrap()
}

fn required_text<'a>(function: &str, value: Option<&'a Value>) -> Result<&'a str, CaseError> {
    text(function, value)?.ok_or_else(|| CaseError::unhandled(function))
}

fn run(unit: &str, dispatch: impl Fn(&str, &[Value]) -> Result<Value, CaseError>) {
    let cases = format!("{}/tests/cases/common/{unit}", env!("CARGO_MANIFEST_DIR"));
    let stats = replay(cases, dispatch);
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn filter_keys_follow_their_first_valid_operator() {
    let spec = chat_filter_query::parse_chat_search(
        "status:invalid source:1783725900000201 status:active is:pinned status:unread",
    );
    assert_eq!(
        serde_json::to_string(&spec).unwrap(),
        r#"{"textTokens":[],"titles":[],"tags":[],"agents":[],"models":[],"project":[],"sources":[["1783725900000201"]],"status":"unread","orderGroup":{"group":"pinned","negated":false}}"#,
    );
}

#[test]
fn recovers_original_literal_spelling_from_normalized_browser_tokens() {
    use chat_search::ChatSearchClauseV1::Literal;

    for query in [
        "#K\u{130}-123",
        "\"#K\u{130}-123\"",
        "\"PR #K\u{130}-123\"",
        "PR\u{a0}#K\u{130}-123",
        "foo\"#K\u{130}-123\"",
        "\"PR #K\u{130}-123",
        "#K\u{130}-123\"",
    ] {
        let browser = browser_query(query);
        let raw = chat_search::compile_chat_search_query(query, None);
        assert!(
            browser
                .clauses
                .iter()
                .filter(|clause| matches!(clause, Literal { .. }))
                .eq(raw
                    .clauses
                    .iter()
                    .filter(|clause| matches!(clause, Literal { .. }))),
            "{query}"
        );
        assert!(
            browser.clauses.iter().any(
                |clause| matches!(clause, Literal { text, .. } if text.contains("#K\u{130}-123"))
            ),
            "{query}"
        );
    }
}

fn browser_query(query: &str) -> chat_search::ChatSearchQueryV1 {
    chat_search::compile_chat_search_query(
        query,
        Some(&chat_filter_query::parse_chat_search(query).text_tokens),
    )
}

#[test]
fn retains_supplied_browser_spelling_for_lexical_prefixes() {
    let query = browser_query("\u{1c90}\u{1c91}\u{1c92}");
    let spelling = "\u{10d0}\u{10d1}\u{10d2}";
    assert_eq!(
        result(query)["clauses"],
        json!([{
            "kind": "all-words", "tokens": [{"text": spelling, "normalized": spelling, "match": "prefix"}]
        }])
    );
}

#[test]
fn recovers_repeated_normalized_tokens_in_their_original_order() {
    let query = "ABC-123 abc-123";
    assert_eq!(
        browser_query(query),
        chat_search::compile_chat_search_query(query, None)
    );
}

#[test]
fn does_not_recover_literal_spelling_from_metadata_filter_values() {
    assert_eq!(
        browser_query("title:\"synthetic #ki\u{307}-123 label\" #K\u{130}-123"),
        chat_search::compile_chat_search_query("#K\u{130}-123", None),
    );
}

#[test]
fn separates_all_unquoted_whitespace_but_retains_quoted_unicode_whitespace() {
    let expected = chat_search::compile_chat_search_query("alpha beta", None);
    for whitespace in [
        " ", "\t", "\n", "\r\n", "\u{a0}", "\u{2003}", "\u{85}", "\u{feff}",
    ] {
        let query = format!("alpha{whitespace}beta");
        assert_eq!(
            chat_search::compile_chat_search_query(&query, None),
            expected,
            "{query:?}"
        );
        assert_eq!(browser_query(&query), expected, "{query:?}");
    }
    for whitespace in ["\u{a0}", "\u{85}", "\u{feff}"] {
        let token = format!("alpha{whitespace}beta");
        let filter = chat_filter_query::parse_chat_search(&format!("\"{token}\""));
        assert_eq!(filter.text_tokens, [token]);
        assert_eq!(
            chat_filter_query::parse_chat_search(&chat_filter_query::serialize_chat_filter(
                &filter
            )),
            filter
        );
    }
}

#[test]
fn chat_filter_query_cases_match() {
    use chat_filter_query::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OrderFlags {
        is_pinned: bool,
        is_archived: bool,
    }

    run("chat-filter-query", |function, args| {
        let first = unknown(function, args.first())?;
        Ok(match function {
            "emptyFilterSpec" => result(empty_filter_spec()),
            "isEmptyFilter" => json!(is_empty_filter(&typed(function, &first)?)),
            "parseChatFilterQuery" => result(parse_chat_filter_query(required_text(
                function,
                args.first(),
            )?)),
            "parseChatSearch" => result(parse_chat_search(required_text(function, args.first())?)),
            "matchesChatFilter" => {
                let chat = typed(function, &first)?;
                let second = unknown(function, args.get(1))?;
                let spec = typed(function, &second)?;
                json!(matches_chat_filter(&chat, &spec))
            }
            "chatOrderGroupFor" => {
                let flags: OrderFlags = typed(function, &first)?;
                result(chat_order_group_for(flags.is_pinned, flags.is_archived))
            }
            "serializeChatFilter" => json!(serialize_chat_filter(&typed(function, &first)?)),
            "addTagToQuery" | "removeTagFromQuery" | "queryHasTag" => {
                let query = required_text(function, args.first())?;
                let tag = required_text(function, args.get(1))?;
                match function {
                    "addTagToQuery" => json!(add_tag_to_query(query, tag)),
                    "removeTagFromQuery" => json!(remove_tag_from_query(query, tag)),
                    _ => json!(query_has_tag(query, tag)),
                }
            }
            "hasChatFilterWhitespace" => json!(has_chat_filter_whitespace(required_text(
                function,
                args.first()
            )?)),
            "tokenizeChatFilter" => {
                result(tokenize_chat_filter(required_text(function, args.first())?))
            }
            _ => return Err(CaseError::unhandled(function)),
        })
    });
}

#[test]
fn chat_search_cases_match() {
    use chat_search::*;
    run("chat-search", |function, args| {
        let first = unknown(function, args.first())?;
        match function {
            "compileChatSearchQuery" => {
                let query = required_text(function, args.first())?;
                let tokens: Option<Vec<String>> = round_tripped(function, args.get(1))?
                    .map(|tokens| typed(function, &tokens))
                    .transpose()?
                    .flatten();
                Ok(result(compile_chat_search_query(query, tokens.as_deref())))
            }
            "classifyChatSearchFailureRecovery" => {
                let stage = typed(function, &first)?;
                let code = required_text(function, args.get(1))?;
                Ok(result(classify_chat_search_failure_recovery(&stage, code)))
            }
            "isTranscriptSearchStatusV1" => {
                Ok(json!(is_transcript_search_status_v1(&first).is_some()))
            }
            "parseChatSearchResponse" => {
                let request: ChatSearchRequest = typed(function, &first)?;
                let response: ChatSearchResponse =
                    decode_response(function, unknown(function, args.get(1))?.as_ref())?;
                response
                    .validate_for(&request)
                    .map_err(|error| CaseError::new("Error", error.to_string()))?;
                Ok(result(response))
            }
            "parseTranscriptSearchStatusResponse" => Ok(result(decode_response::<
                TranscriptSearchStatusResponse,
            >(function, &first)?)),
            "parseTranscriptSearchRebuildResponse" => {
                let response: TranscriptSearchRebuildResponse = decode_response(function, &first)?;
                if !response.success {
                    return Err(CaseError::new(
                        "Error",
                        "Invalid transcript search rebuild response: rebuild was not accepted",
                    ));
                }
                Ok(result(response))
            }
            _ => Err(CaseError::unhandled(function)),
        }
    });
}
