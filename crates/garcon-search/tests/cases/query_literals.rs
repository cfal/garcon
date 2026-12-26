use garcon_contract::chat_filter_query::parse_chat_search;
use garcon_contract::chat_search::{
    CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS, ChatSearchClauseV1, ChatSearchQueryV1,
    ChatSearchResultMode, ChatSearchSnippetRole, TranscriptSearchAllowedChat,
    compile_chat_search_query,
};
use garcon_contract::chat_types::{ChatMessage, UserMessage};
use garcon_js::{Number, clock::ManualClock};
use garcon_search::{
    message_projector::project_search_message,
    query::{
        SEARCH_QUERY_MATCH_ROW_LIMIT, SearchError, SearchIndexOptions, SearchIndexResult,
        TranscriptSearchOrder, search_transcript_index_v1,
    },
    rows::{HistoricalSearchMessageRow, SearchMessageRowInput},
    schema::{
        InsertRowsBatch, PlanChatSync, SEARCH_INGEST_TXN_MAX_ROWS, SearchSyncMode,
        finish_chat_sync, insert_rows_batch, open_search_database, plan_chat_sync,
    },
};
use rusqlite::Connection;
use serde_json::json;

const CLOCK_MS: i64 = 1_767_225_600_000;

struct Index {
    _directory: tempfile::TempDir,
    db: Connection,
    clock: ManualClock,
    allowed_chats: Vec<TranscriptSearchAllowedChat>,
}

impl Index {
    fn new() -> Self {
        let parent = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join("tmp")
            .join("interface");
        std::fs::create_dir_all(&parent).unwrap();
        let directory = tempfile::Builder::new()
            .prefix("search-literals-")
            .tempdir_in(parent)
            .unwrap();
        let db = open_search_database(&directory.path().join("index.sqlite"))
            .unwrap()
            .db;
        Self {
            _directory: directory,
            db,
            clock: ManualClock::new(CLOCK_MS),
            allowed_chats: Vec::new(),
        }
    }

    fn add_chat(&mut self, chat_id: &str, bodies: &[&str]) {
        let transcript_view_id = format!("view-{chat_id}");
        let current = self
            .allowed_chats
            .iter_mut()
            .find(|chat| chat.chat_id == chat_id);
        let after = current.as_ref().map_or(0, |chat| chat.through_ordinal);
        let target_through = after + bodies.len() as u64;
        plan_chat_sync(
            &self.db,
            PlanChatSync {
                mode: if current.is_some() {
                    SearchSyncMode::Append
                } else {
                    SearchSyncMode::Replace
                },
                chat_id,
                transcript_view_id: &transcript_view_id,
                target_through,
                expected_after_ordinal: after,
            },
            &self.clock,
        )
        .unwrap();
        let rows: Vec<HistoricalSearchMessageRow> = bodies
            .iter()
            .enumerate()
            .map(|(index, body)| HistoricalSearchMessageRow {
                ordinal: after + index as u64 + 1,
                row: SearchMessageRowInput {
                    role: ChatSearchSnippetRole::Tool,
                    timestamp: None,
                    body: (*body).to_owned(),
                },
            })
            .collect();
        for batch in rows.chunks(SEARCH_INGEST_TXN_MAX_ROWS) {
            insert_rows_batch(
                &self.db,
                InsertRowsBatch {
                    chat_id,
                    transcript_view_id: &transcript_view_id,
                    rows: batch,
                    advance_to: batch.last().unwrap().ordinal,
                },
                &self.clock,
            )
            .unwrap();
        }
        finish_chat_sync(&self.db, chat_id, &transcript_view_id, &self.clock).unwrap();
        if let Some(chat) = current {
            chat.through_ordinal = target_through;
            return;
        }
        self.allowed_chats.push(TranscriptSearchAllowedChat {
            chat_id: chat_id.to_owned(),
            transcript_view_id,
            through_ordinal: target_through,
        });
    }

    fn search_with(
        &self,
        query: &str,
        text_tokens: Option<&[String]>,
        offset: u64,
        limit: u64,
        snippet_limit: Option<u64>,
    ) -> SearchIndexResult {
        search_transcript_index_v1(
            &self.db,
            SearchIndexOptions {
                role: None,
                query: &compile_chat_search_query(query, text_tokens),
                allowed_chats: &self.allowed_chats,
                order: TranscriptSearchOrder::Allowlist,
                mode: ChatSearchResultMode::Page,
                offset: Some(Number::from(offset as f64)),
                limit: Some(Number::from(limit as f64)),
                snippet_limit: snippet_limit.map(|limit| Number::from(limit as f64)),
            },
        )
        .unwrap()
    }

    fn search(&self, query: &str) -> SearchIndexResult {
        self.search_with(query, None, 0, 20, None)
    }
}

fn chats(result: &SearchIndexResult) -> Vec<&str> {
    result
        .results
        .iter()
        .map(|hit| hit.chat_id.as_str())
        .collect()
}

fn user(body: &str) -> String {
    project_search_message(&ChatMessage::User(UserMessage {
        timestamp: String::new(),
        content: body.to_owned(),
        images: None,
        metadata: None,
        presentation: None,
    }))
    .unwrap()
    .body
}

fn browser(query: &str) -> Vec<String> {
    parse_chat_search(query).text_tokens
}

#[test]
fn rejects_numeric_noise_and_longer_identifiers_quoted_or_unquoted() {
    let mut index = Index::new();
    index.add_chat("wanted", &["Review #731."]);
    index.add_chat("adjacent", &["Review PR#731."]);
    index.add_chat(
        "noise",
        &[
            "731: synthetic source line",
            "00:00:00.731Z",
            "731123 numeric identifier",
        ],
    );
    index.add_chat("longer", &["Review #7310 and #731suffix and #731_suffix."]);
    for query in ["#731", "\"#731\"", "'#731'"] {
        let result = index.search(query);
        assert_eq!(chats(&result), ["wanted", "adjacent"]);
        assert_eq!(result.page.total, 2);
        assert!(
            result
                .results
                .iter()
                .all(|entry| entry.matched_message_count == 1)
        );
        assert!(
            result
                .results
                .iter()
                .all(|entry| entry.snippets[0].text.contains("#731"))
        );
    }
    assert_eq!(index.search("731").page.total, 4);
    assert_eq!(index.search("\"731\"").page.total, 4);
}

#[test]
fn retains_exact_fts_candidates_when_newer_symbols_or_private_use_glyphs_join_an_identifier() {
    let mut index = Index::new();
    index.add_chat("separated", &["#731."]);
    for (position, suffix) in ['\u{1f914}', '\u{1fae1}', '\u{20bf}', '\u{e0a0}']
        .into_iter()
        .enumerate()
    {
        index.add_chat(&format!("attached-{position}"), &[&format!("#731{suffix}")]);
    }
    for query in ["#731", "\"#731\""] {
        let result = index.search(query);
        assert_eq!(chats(&result), ["separated"]);
        assert!(!result.index.results_truncated);
    }
}

fn preserves_literal_punctuation(query: &str, body: &str, decoy: &str, longer: &str) {
    let mut index = Index::new();
    index.add_chat("wanted", &[body]);
    index.add_chat("decoy", &[decoy]);
    index.add_chat("longer", &[longer]);
    assert_eq!(chats(&index.search(query)), ["wanted"]);
    assert_eq!(index.search(query).results[0].snippets[0].text, body);
}

#[test]
fn preserves_literal_punctuation_in_abc_123() {
    preserves_literal_punctuation("ABC-123", "abc-123", "ABC 123", "ABC-123suffix");
}

#[test]
fn preserves_literal_punctuation_in_a_workspace_path() {
    preserves_literal_punctuation(
        "/workspace/src/index.ts",
        "/WORKSPACE/src/index.ts",
        "/workspace/src/index ts",
        "/workspace/src/index.tsx",
    );
}

#[test]
fn preserves_literal_punctuation_in_a_windows_path() {
    preserves_literal_punctuation(
        "C:\\workspace\\index.ts",
        "C:\\workspace\\index.ts",
        "C workspace index ts",
        "C:\\workspace\\index.tsx",
    );
}

#[test]
fn preserves_literal_punctuation_in_an_underscored_identifier() {
    preserves_literal_punctuation("file_name", "file_name", "file name", "file_names");
}

#[test]
fn preserves_literal_punctuation_in_c() {
    preserves_literal_punctuation("C++", "C++", "C", "XC++");
}

#[test]
fn preserves_literal_punctuation_in_an_email_address() {
    preserves_literal_punctuation(
        "dev@example.test",
        "DEV@example.test",
        "dev example test",
        "otherdev@example.test",
    );
}

#[test]
fn preserves_literal_punctuation_in_an_indexed_member() {
    preserves_literal_punctuation("x.y[1]", "x.y[1]", "xay 1", "ax.y[1]");
}

#[test]
fn preserves_literal_punctuation_in_a_quoted_issue_reference() {
    preserves_literal_punctuation("\"PR #731\"", "PR #731", "PR 731", "PR #7310");
}

#[test]
fn filters_before_paging_chat_scope_intersection_counts_and_snippet_selection() {
    let mut index = Index::new();
    index.add_chat("noise-first", &["731 marker"]);
    index.add_chat(
        "wanted-first",
        &["731 decoy before the real match", "#731", "marker"],
    );
    index.add_chat("wrong-clause", &["#731"]);
    index.add_chat("wanted-last", &["#731 marker"]);
    let first = index.search_with("#731 marker", None, 0, 1, None);
    assert_eq!(chats(&first), ["wanted-first"]);
    assert_eq!(
        serde_json::to_value(&first.page).unwrap(),
        json!({ "offset": 0, "limit": 1, "total": 2, "hasMore": true, "nextOffset": 1 })
    );
    assert_eq!(first.results[0].matched_message_count, 2);
    let ordinals: Vec<_> = first.results[0]
        .snippets
        .iter()
        .map(|snippet| snippet.ordinal)
        .collect();
    assert_eq!(ordinals, [2, 3]);
    let last = index.search_with("#731 marker", None, 1, 1, None);
    assert_eq!(chats(&last), ["wanted-last"]);
    assert_eq!(
        serde_json::to_value(&last.page).unwrap(),
        json!({ "offset": 1, "limit": 1, "total": 2, "hasMore": false, "nextOffset": null })
    );
}

#[test]
fn anchors_snippets_at_the_literal_occurrence_rather_than_an_earlier_numeric_decoy() {
    let mut index = Index::new();
    index.add_chat(
        "wanted",
        &[&format!("731 {}#731.", "synthetic context ".repeat(40))],
    );
    let snippet = &index.search("#731").results[0].snippets[0].text;
    assert!(snippet.contains("#731"));
    assert!(snippet.starts_with("... "));
    index.add_chat("leading", &["#731."]);
    assert_eq!(index.search("#731").results[1].snippets[0].text, "#731.");
}

#[test]
fn anchors_mixed_clause_snippets_on_the_verified_literal_rather_than_an_earlier_word() {
    let mut index = Index::new();
    index.add_chat(
        "wanted",
        &[&format!(
            "marker {}#731 useful trailing explanation",
            "synthetic context ".repeat(100)
        )],
    );
    let result = index.search_with("marker #731", None, 0, 20, Some(1));
    assert_eq!(result.results[0].snippets.len(), 1);
    assert!(result.results[0].snippets[0].text.contains("#731"));
}

fn retains_trailing_context_after(query: &str) {
    let mut index = Index::new();
    index.add_chat(
        "wanted",
        &[&format!(
            "{} {query} useful trailing explanation",
            "=".repeat(600)
        )],
    );
    let snippet = index.search(query).results[0].snippets[0].text.clone();
    assert!(
        snippet.contains(&format!("{query} useful trailing explanation")),
        "{snippet:?}"
    );
    assert!(snippet.chars().count() <= CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS);
}

#[test]
fn retains_trailing_context_after_needle_with_a_long_punctuation_prefix() {
    retains_trailing_context_after("needle");
}

#[test]
fn retains_trailing_context_after_an_issue_reference_with_a_long_punctuation_prefix() {
    retains_trailing_context_after("#731");
}

#[test]
fn retains_browser_lexical_case_folding_without_changing_literal_spelling_recovery() {
    let mut index = Index::new();
    index.add_chat(
        "wanted",
        &[&user("\u{10d0}\u{10d1}\u{10d2}\u{10d3}\u{10d0}")],
    );
    let query = "\u{1c90}\u{1c91}\u{1c92}";
    let tokens = browser(query);
    let result = index.search_with(query, Some(&tokens), 0, 20, None);
    assert_eq!(chats(&result), ["wanted"]);
    assert!(!result.index.results_truncated);
}

fn keeps_visible_after_long_context(query: &str) {
    let mut index = Index::new();
    index.add_chat("punctuation", &[&format!("{}{query}.", "=".repeat(600))]);
    index.add_chat(
        "long-word",
        &[&format!("{} {query}.", "context".repeat(100))],
    );
    let result = index.search(query);
    assert_eq!(result.page.total, 2);
    for hit in &result.results {
        let snippet = &hit.snippets[0].text;
        assert!(snippet.contains(query), "{snippet:?}");
        assert!(snippet.chars().count() <= CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS);
    }
}

#[test]
fn keeps_an_issue_reference_visible_after_long_punctuation_or_word_context() {
    keeps_visible_after_long_context("#731");
}

#[test]
fn keeps_needle_visible_after_long_punctuation_or_word_context() {
    keeps_visible_after_long_context("needle");
}

#[test]
fn keeps_a_workspace_path_visible_after_long_punctuation_or_word_context() {
    keeps_visible_after_long_context("/workspace/src/index.ts");
}

#[test]
fn keeps_c_visible_after_long_punctuation_or_word_context() {
    keeps_visible_after_long_context("C++");
}

#[test]
fn preserves_original_unicode_literals_from_actual_browser_parsing() {
    let mut index = Index::new();
    let query = "#K\u{130}-123";
    index.add_chat("wanted", &[query]);
    let tokens = browser(query);
    let result = index.search_with(query, Some(&tokens), 0, 20, None);
    assert_eq!(chats(&result), ["wanted"]);
}

fn preserves_browser_literal_spelling(query: &str, body: &str) {
    let mut index = Index::new();
    index.add_chat("wanted", &[&user(body)]);
    let tokens = browser(query);
    let result = index.search_with(query, Some(&tokens), 0, 20, None);
    assert_eq!(chats(&result), ["wanted"]);
    assert!(!result.index.results_truncated);
}

#[test]
fn preserves_browser_literal_spelling_for_a_nbsp_inside_the_identifier() {
    preserves_browser_literal_spelling("PR\u{a0}#K\u{130}-123", "PR #K\u{130}-123");
}

#[test]
fn preserves_browser_literal_spelling_for_a_quote_inside_the_identifier() {
    preserves_browser_literal_spelling("foo\"#K\u{130}-123\"", "foo #K\u{130}-123");
}

#[test]
fn preserves_browser_literal_spelling_for_an_unclosed_quote() {
    preserves_browser_literal_spelling("\"PR #K\u{130}-123", "PR #K\u{130}-123");
}

#[test]
fn preserves_browser_literal_spelling_for_a_trailing_quote() {
    preserves_browser_literal_spelling("#K\u{130}-123\"", "#K\u{130}-123");
}

#[test]
fn preserves_browser_literal_spelling_after_a_filter() {
    preserves_browser_literal_spelling(
        "title:\"synthetic #ki\u{307}-123 label\" #K\u{130}-123",
        "#K\u{130}-123",
    );
}

fn retains_short_leading_punctuation(body: &str) {
    let mut index = Index::new();
    index.add_chat("wanted", &[body]);
    let query = if body.contains("needle") {
        "needle"
    } else {
        "#731"
    };
    assert_eq!(index.search(query).results[0].snippets[0].text, body);
}

#[test]
fn retains_short_leading_punctuation_in_a_list_item() {
    retains_short_leading_punctuation("- needle in a list item");
}

#[test]
fn retains_short_leading_punctuation_in_a_heading() {
    retains_short_leading_punctuation("# Heading needle");
}

#[test]
fn retains_short_leading_punctuation_in_parentheses() {
    retains_short_leading_punctuation("(#731) fixed");
}

#[test]
fn keeps_nul_literal_verification_without_passing_nul_to_fts_syntax() {
    let mut index = Index::new();
    let query = "foo\0bar";
    index.add_chat("wanted", &[&user(query)]);
    index.add_chat("decoy", &["foo bar"]);
    assert_eq!(chats(&index.search(query)), ["wanted"]);
    assert_eq!(index.search("bar").page.total, 2);
}

#[test]
fn keeps_format_characters_lexical_rather_than_requiring_their_exact_spelling() {
    let mut index = Index::new();
    index.add_chat(
        "spaced",
        &["\u{645}\u{6cc} \u{624}\u{648}\u{627}\u{647}\u{645} soft hyphens"],
    );
    for query in [
        "\u{645}\u{6cc}\u{200c}\u{624}\u{648}\u{627}\u{647}\u{645}",
        "soft\u{ad}hyphen",
    ] {
        assert_eq!(chats(&index.search(query)), ["spaced"], "{query:?}");
    }
}

#[test]
fn keeps_asterisks_literal_and_supports_apostrophes_inside_double_quoted_phrases() {
    let mut index = Index::new();
    index.add_chat("wanted", &["needle* don't stop user's config"]);
    index.add_chat("decoy", &["needle needles stop config"]);
    for query in ["needle*", "\"don't stop\"", "\"user's config\""] {
        assert_eq!(chats(&index.search(query)), ["wanted"], "{query:?}");
    }
}

fn finds_quoted_fragment_on_both_paths(query: &str) {
    let mut index = Index::new();
    index.add_chat("wanted", &[&user(query)]);
    let tokens = browser(query);
    for text_tokens in [None, Some(tokens.as_slice())] {
        let result = index.search_with(query, text_tokens, 0, 20, None);
        assert_eq!(chats(&result), ["wanted"]);
        assert!(!result.index.results_truncated);
    }
}

#[test]
fn finds_the_original_quoted_fragment_type_tool_use_on_raw_and_browser_paths() {
    finds_quoted_fragment_on_both_paths("\"type\":\"tool_use\"");
}

#[test]
fn finds_the_original_quoted_fragment_braced_type_tool_use_on_raw_and_browser_paths() {
    finds_quoted_fragment_on_both_paths("{\"type\":\"tool_use\"}");
}

#[test]
fn finds_the_original_quoted_fragment_key_value_on_raw_and_browser_paths() {
    finds_quoted_fragment_on_both_paths("key:\"value\"");
}

fn keeps_shared_quote_delimiters(query: &str, decoy: &[&str]) {
    let mut index = Index::new();
    index.add_chat("wanted", &[&user(query)]);
    let bodies: Vec<String> = decoy.iter().map(|body| user(body)).collect();
    let bodies: Vec<&str> = bodies.iter().map(String::as_str).collect();
    index.add_chat("split", &bodies);
    for text in [query.to_owned(), format!("'{query}'")] {
        let tokens = browser(&text);
        for text_tokens in [None, Some(tokens.as_slice())] {
            let result = index.search_with(&text, text_tokens, 0, 20, None);
            assert_eq!(
                chats(&result),
                if text == query {
                    vec!["wanted", "split"]
                } else {
                    vec!["wanted"]
                },
                "{text:?}"
            );
            assert!(!result.index.results_truncated);
        }
    }
}

#[test]
fn keeps_shared_quote_delimiters_in_an_attribute() {
    keeps_shared_quote_delimiters(
        "class=\"banner\"",
        &["class= is set elsewhere", "the banner text"],
    );
}

#[test]
fn keeps_shared_quote_delimiters_in_a_quoted_value() {
    keeps_shared_quote_delimiters(
        "API_MODE=\"safe mode\"",
        &["API_MODE= unset", "enter safe mode now"],
    );
}

#[test]
fn keeps_shared_quote_delimiters_in_a_quoted_type() {
    keeps_shared_quote_delimiters(
        "\"type\":\"tool_use\"",
        &["{\"type\":\"text\"}", "{\"kind\":\"tool_use\"}"],
    );
}

#[test]
fn keeps_shared_quote_delimiters_in_a_braced_type() {
    keeps_shared_quote_delimiters(
        "{\"type\":\"tool_use\"}",
        &["{\"type\":\"text\"}", "{\"kind\":\"tool_use\"}"],
    );
}

fn keeps_unquoted_prefixes_independent(whitespace: &str) {
    let mut index = Index::new();
    index.add_chat("wanted", &["alphabet", "betamax"]);
    let query = format!("alpha{whitespace}beta");
    let tokens = browser(&query);
    for text_tokens in [None, Some(tokens.as_slice())] {
        let result = index.search_with(&query, text_tokens, 0, 20, None);
        assert_eq!(chats(&result), ["wanted"], "{query:?}");
    }
}

#[test]
fn keeps_unquoted_newline_separated_prefixes_independent_across_messages() {
    keeps_unquoted_prefixes_independent("\n");
}

#[test]
fn keeps_unquoted_nbsp_separated_prefixes_independent_across_messages() {
    keeps_unquoted_prefixes_independent("\u{a0}");
}

#[test]
fn keeps_unquoted_em_space_separated_prefixes_independent_across_messages() {
    keeps_unquoted_prefixes_independent("\u{2003}");
}

#[test]
fn keeps_unquoted_nel_separated_prefixes_independent_across_messages() {
    keeps_unquoted_prefixes_independent("\u{85}");
}

#[test]
fn normalizes_unicode_whitespace_in_literal_phrases_without_requiring_an_index_rebuild() {
    let mut index = Index::new();
    index.add_chat("nel", &[&user("PR\u{85}#731")]);
    index.add_chat("space", &[&user("PR #731")]);
    for query in ["\"PR\u{85}#731\"", "\"PR #731\""] {
        let tokens = browser(query);
        for text_tokens in [None, Some(tokens.as_slice())] {
            let result = index.search_with(query, text_tokens, 0, 20, None);
            assert_eq!(chats(&result), ["nel", "space"], "{query:?}");
        }
    }
}

#[test]
fn keeps_verified_literals_and_trailing_context_visible_across_long_unicode_whitespace_runs() {
    let mut index = Index::new();
    index.add_chat(
        "wanted",
        &[&user(&format!(
            "PR{}#731 useful trailing explanation",
            "\u{85}".repeat(600)
        ))],
    );
    let snippet = index.search("\"PR #731\"").results[0].snippets[0]
        .text
        .clone();
    assert!(
        snippet.contains("PR #731 useful trailing explanation"),
        "{snippet:?}"
    );
    assert!(snippet.chars().count() <= CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS);
}

fn keeps_unpaired_surrogate_out_of_fts_syntax(surrogate: &str) {
    let mut index = Index::new();
    index.add_chat("wanted", &["foo bar #731"]);
    for wire in [
        format!(r#""foo\u{surrogate}bar""#),
        format!(r##""#731\u{surrogate}""##),
    ] {
        let query: String = garcon_js::json::from_str(&wire).unwrap();
        assert!(index.search(&query).results.is_empty(), "{query:?}");
    }
    assert_eq!(chats(&index.search("#731")), ["wanted"]);
}

#[test]
fn keeps_an_unpaired_high_surrogate_out_of_fts_syntax_without_changing_literal_verification() {
    keeps_unpaired_surrogate_out_of_fts_syntax("d800");
}

#[test]
fn keeps_an_unpaired_low_surrogate_out_of_fts_syntax_without_changing_literal_verification() {
    keeps_unpaired_surrogate_out_of_fts_syntax("dc00");
}

#[test]
fn keeps_internal_combining_marks_intact_in_literal_fts_candidates() {
    let mut index = Index::new();
    let query = "/workspace/Cafe\u{301}x/file.ts";
    index.add_chat("wanted", &[query]);
    assert_eq!(chats(&index.search(query)), ["wanted"]);
}

#[test]
fn enforces_identifier_boundaries_at_combining_marks() {
    let mut index = Index::new();
    index.add_chat("wanted", &["#cafe\u{301}"]);
    index.add_chat("suffix", &["#cafe\u{301}_suffix"]);
    index.add_chat("prefix", &["prefix\u{301}cafe#"]);
    index.add_chat("leading", &["\u{301}cafe#"]);
    assert_eq!(chats(&index.search("#cafe\u{301}")), ["wanted"]);
    assert_eq!(chats(&index.search("\u{301}cafe#")), ["leading"]);
}

#[test]
fn matches_normalized_production_whitespace_in_quoted_literals() {
    let mut index = Index::new();
    for (position, whitespace) in [" ", "  ", "\n", "\t", "\u{a0}"].into_iter().enumerate() {
        let projected = user(&format!("PR{whitespace}#731"));
        assert_eq!(projected, "PR #731");
        index.add_chat(&format!("whitespace-{position}"), &[projected.as_str()]);
    }
    for whitespace in [" ", "  ", "\n", "\t", "\u{a0}"] {
        assert_eq!(
            index.search(&format!("\"PR{whitespace}#731\"")).page.total,
            5,
            "{whitespace:?}"
        );
    }
}

#[test]
fn keeps_prose_punctuation_and_accent_spelling_significant_in_literal_queries() {
    let mut index = Index::new();
    index.add_chat(
        "ascii",
        &["don't TypeError: failing? /workspace/Caf\u{e9}/a.ts"],
    );
    index.add_chat(
        "other-spelling",
        &["don\u{2019}t TypeError failing /workspace/Cafe\u{301}/a.ts"],
    );
    for query in [
        "don't",
        "TypeError:",
        "failing?",
        "/workspace/Caf\u{e9}/a.ts",
    ] {
        assert_eq!(chats(&index.search(query)), ["ascii"], "{query:?}");
    }
    assert_eq!(
        chats(&index.search("/workspace/Cafe\u{301}/a.ts")),
        ["other-spelling"]
    );
}

#[test]
fn keeps_sampling_truthful_when_literal_candidates_exceed_the_row_ceiling() {
    let mut index = Index::new();
    let mut bodies = vec!["#731"];
    bodies.extend(std::iter::repeat_n(
        "731: synthetic source line",
        SEARCH_QUERY_MATCH_ROW_LIMIT,
    ));
    index.add_chat("sampled", &bodies);
    let sampled = index.search("#731");
    assert!(sampled.results.is_empty());
    assert_eq!(sampled.page.total, 0);
    assert!(sampled.index.results_truncated);
    assert_eq!(
        index.search("\"731\"").results[0].matched_message_count,
        SEARCH_QUERY_MATCH_ROW_LIMIT as u64
    );
}

#[test]
fn keeps_current_view_frontiers_and_allowlists_authoritative_for_literal_results() {
    let mut index = Index::new();
    index.add_chat("wanted", &["731", "#731"]);
    index.add_chat("excluded", &vec!["#731"; SEARCH_QUERY_MATCH_ROW_LIMIT]);
    index.add_chat("newer", &["#731"]);
    index.allowed_chats.remove(1);
    index.db.progress_handler(20_000, Some(|| true)).unwrap();
    let result = index.search("#731");
    assert_eq!(result.page.total, 2);
    assert!(
        result
            .results
            .iter()
            .all(|hit| hit.matched_message_count == 1)
    );
    index.allowed_chats.truncate(1);
    index.allowed_chats[0].through_ordinal = 1;
    assert!(index.search("#731").results.is_empty());
    index.allowed_chats[0].through_ordinal = 2;
    assert_eq!(chats(&index.search("#731")), ["wanted"]);
    index.allowed_chats[0].transcript_view_id = "stale-view".into();
    assert!(index.search("#731").results.is_empty());
}

#[test]
fn sparse_chat_ranges_skip_unrelated_chunks_and_never_sample_a_partial_scope() {
    let mut index = Index::new();
    index.add_chat("a", &["#731"]);
    index.add_chat("middle", &vec!["#731"; 9_999]);
    index.add_chat("a", &["#731 appended"]);
    index.add_chat("z", &["#731 newest"]);
    let middle = index.allowed_chats.remove(1);
    index.db.progress_handler(65_000, Some(|| true)).unwrap();
    let result = index.search("#731");
    assert_eq!(chats(&result), ["a", "z"]);
    assert_eq!(result.results[0].matched_message_count, 2);
    assert_eq!(result.results[1].matched_message_count, 1);
    assert!(!result.index.results_truncated);
    index.db.progress_handler(0, None::<fn() -> bool>).unwrap();

    assert!(
        !index
            .db
            .prepare("SELECT 1 FROM temp.search_scoped_chunks")
            .unwrap()
            .exists([])
            .unwrap()
    );
    index.allowed_chats.push(middle);
    let mut padding = vec!["other"; 240_001];
    padding[..128].fill("newest");
    index.add_chat("padding", &padding);
    index
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER reject_staging BEFORE INSERT ON search_scoped_chunks
         BEGIN SELECT RAISE(ABORT, 'oversized scope staged'); END;",
        )
        .unwrap();
    let result = index.search("newest");
    assert_eq!(chats(&result), ["z", "padding"]);
    assert!(!result.index.results_truncated);
}

#[test]
fn separated_ranges_share_one_newest_first_match_limit() {
    let mut index = Index::new();
    index.add_chat("older", &vec!["marker"; 5_000]);
    index.add_chat("gap", &vec!["marker"; 10_000]);
    index.add_chat("newer", &vec!["marker"; 5_001]);
    index.allowed_chats.remove(1);
    for extra in [0, 1] {
        index.allowed_chats[1].through_ordinal = 5_000 + extra;
        let result = index.search("marker");
        assert_eq!(result.index.results_truncated, extra == 1);
        assert_eq!(chats(&result), ["older", "newer"]);
        let older = &result.results[0];
        assert_eq!(older.matched_message_count, 5_000 - extra);
        assert_eq!(older.snippets[0].ordinal, 1 + extra);
        assert_eq!(result.results[1].matched_message_count, 5_000 + extra);
    }
}

#[test]
fn interrupted_staging_leaves_the_reader_ready_for_a_different_scope() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let mut index = Index::new();
    let mut bodies = vec!["common"; 10_001];
    bodies[0] = "common rare";
    index.add_chat("first", &bodies);
    index.add_chat("second", &bodies);
    let second = index.allowed_chats.pop().unwrap();
    index.db.progress_handler(20_000, Some(|| true)).unwrap();
    assert_eq!(chats(&index.search("rare")), ["first"]);
    assert!(index.search("absent").results.is_empty());

    let staging = Arc::new(AtomicBool::new(false));
    let inserting = staging.clone();
    index
        .db
        .authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Insert {
                    table_name: "search_scoped_chunks"
                }
            ) {
                inserting.store(true, Ordering::Relaxed);
            }
            Authorization::Allow
        }))
        .unwrap();
    index
        .db
        .progress_handler(2_000, Some(move || staging.swap(false, Ordering::Relaxed)))
        .unwrap();
    let query = compile_chat_search_query("common", None);
    let result = search_transcript_index_v1(
        &index.db,
        SearchIndexOptions {
            role: None,
            query: &query,
            allowed_chats: &index.allowed_chats,
            order: TranscriptSearchOrder::Relevance,
            mode: ChatSearchResultMode::Page,
            offset: None,
            limit: None,
            snippet_limit: None,
        },
    );
    assert!(
        matches!(result, Err(SearchError::Sql(error)) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted))
    );
    index.db.progress_handler(0, None::<fn() -> bool>).unwrap();
    index
        .db
        .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    index.allowed_chats = vec![second];
    let next = index.search("common");
    assert_eq!(chats(&next), ["second"]);
    assert!(next.index.results_truncated);
}

#[test]
fn rejects_literal_clauses_whose_candidate_tokens_do_not_describe_their_text() {
    let index = Index::new();
    let compiled = compile_chat_search_query("#731", None);
    let ChatSearchClauseV1::Literal { tokens, .. } = &compiled.clauses[0] else {
        panic!("a literal clause");
    };
    let query = ChatSearchQueryV1 {
        version: compiled.version,
        clauses: vec![ChatSearchClauseV1::Literal {
            text: "#732".into(),
            tokens: tokens.clone(),
        }],
    };
    let error = search_transcript_index_v1(
        &index.db,
        SearchIndexOptions {
            role: None,
            query: &query,
            allowed_chats: &index.allowed_chats,
            order: TranscriptSearchOrder::Allowlist,
            mode: ChatSearchResultMode::Page,
            offset: None,
            limit: None,
            snippet_limit: None,
        },
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Transcript search literal is invalid"),
        "{error}"
    );
}
