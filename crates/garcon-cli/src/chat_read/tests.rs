use garcon_contract::{
    chat_id::parse_chat_id, cli_runtime_paths::RuntimeSelection,
    transcript_entry_categories::TranscriptEntryOptionalCategory,
};
use serde_json::{Value, json};

use crate::{
    connection_options::CliConnectionOptions,
    errors::{CliErrorPhase, CliExitCode},
    garcon_client::fake_runtime::{CHAT_ID, FakeRuntime, Recorded, Reply, failure, message},
    output::CliOutput,
};

use super::*;

/// A transcript that answers page requests as the controller pages its view.
struct Transcript {
    view: &'static str,
    entries: Vec<(u64, Value)>,
    last_ordinal: u64,
}

impl Transcript {
    fn new(entries: Vec<(u64, Value)>) -> Self {
        let last_ordinal = entries.last().map_or(0, |(ordinal, _)| *ordinal);
        Self {
            view: "view-1",
            entries,
            last_ordinal,
        }
    }

    /// `count` assistant messages at ordinals one through `count`.
    fn assistant(count: u64) -> Self {
        Self::new(
            (1..=count)
                .map(|ordinal| {
                    (
                        ordinal,
                        message("assistant-message", &format!("m{ordinal}")),
                    )
                })
                .collect(),
        )
    }

    fn page(&self, request: &Recorded) -> Reply {
        assert_eq!(request.path(), "/api/v1/chats/messages");
        assert_eq!(request.param("chatId").as_deref(), Some(CHAT_ID));
        if request
            .param("transcriptViewId")
            .is_some_and(|view| view != self.view)
        {
            return Reply::error(409, "STALE_TRANSCRIPT_VIEW", "The transcript view changed");
        }
        let number = |name: &str| {
            request
                .param(name)
                .map(|value| value.parse::<u64>().unwrap())
        };
        let limit = number("limit").unwrap();
        let before = number("beforeOrdinal")
            .unwrap_or(u64::MAX)
            .min(self.last_ordinal + 1);
        let newest = before - 1;
        let continuation = (newest + 1).saturating_sub(limit);
        let messages = self
            .entries
            .iter()
            .filter(|(ordinal, _)| *ordinal >= continuation.max(1) && *ordinal <= newest)
            .map(|(ordinal, message)| json!({ "ordinal": ordinal, "message": message }))
            .collect::<Vec<_>>();
        let next = (continuation > 1).then_some(continuation);
        Reply::ok(json!({
            "historyState": { "kind": "complete" },
            "chatId": CHAT_ID,
            "messages": messages,
            "resendCandidates": [],
            "transcriptViewId": self.view,
            "lastOrdinal": self.last_ordinal,
            "pageOldestOrdinal": messages.first().map_or(json!(0), |first| first["ordinal"].clone()),
            "pageNewestOrdinal": newest,
            "nextBeforeOrdinal": next,
            "hasMore": next.is_some(),
            "limit": limit,
        }))
    }
}

/// Ordinals 1 to 8: a conversation interleaved with reasoning and a provider error.
fn mixed() -> Transcript {
    Transcript::new(vec![
        (1, message("user-message", "u1")),
        (2, message("assistant-message", "a2")),
        (3, message("thinking", "t3")),
        (4, message("user-message", "u4")),
        (5, message("thinking", "t5")),
        (6, message("assistant-message", "a6")),
        (7, message("error", "e7")),
        (8, message("assistant-message", "a8")),
    ])
}

fn command(anchor_ordinal: u64, before_context: usize, after_context: usize) -> ReadCliCommand {
    ReadCliCommand {
        connection: CliConnectionOptions {
            config_dir: "/config".into(),
            runtime: RuntimeSelection::Controller,
        },
        chat_id: parse_chat_id(&json!(CHAT_ID)).unwrap(),
        anchor_ordinal,
        before_context,
        after_context,
        included_categories: Vec::new(),
        transcript_view_id: None,
        json: false,
    }
}

async fn read(
    transcript: &Transcript,
    command: &ReadCliCommand,
) -> (Result<Vec<u64>, GarconClientError>, Vec<Recorded>) {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve_with(
            |request| transcript.page(request),
            read_chat_window(command, &client, None),
        )
        .await;
    let ordinals = result.map(|result| {
        result
            .messages
            .iter()
            .map(|entry| entry.ordinal.0 as u64)
            .collect()
    });
    (ordinals, requests)
}

#[tokio::test]
async fn reads_the_anchor_with_its_conversation_context_in_one_view() {
    let (ordinals, requests) = read(&mixed(), &command(4, 2, 2)).await;
    assert_eq!(ordinals.unwrap(), [1, 2, 4, 6, 8]);
    let targets = requests
        .iter()
        .map(|request| request.target.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            format!("/api/v1/chats/messages?chatId={CHAT_ID}&limit=1"),
            format!(
                "/api/v1/chats/messages?chatId={CHAT_ID}&limit=200&beforeOrdinal=5&transcriptViewId=view-1"
            ),
            format!(
                "/api/v1/chats/messages?chatId={CHAT_ID}&limit=4&beforeOrdinal=9&transcriptViewId=view-1"
            ),
        ]
    );
}

#[tokio::test]
async fn includes_only_the_selected_optional_categories() {
    let mut reasoning = command(4, 2, 2);
    reasoning.included_categories = vec![TranscriptEntryOptionalCategory::Reasoning];
    assert_eq!(read(&mixed(), &reasoning).await.0.unwrap(), [2, 3, 4, 5, 6]);

    let mut all = command(4, 10, 10);
    all.included_categories = vec![
        TranscriptEntryOptionalCategory::Reasoning,
        TranscriptEntryOptionalCategory::Diagnostics,
    ];
    assert_eq!(
        read(&mixed(), &all).await.0.unwrap(),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
}

#[tokio::test]
async fn pages_backward_and_forward_past_the_page_limit() {
    let transcript = Transcript::assistant(450);
    let (ordinals, requests) = read(&transcript, &command(420, 250, 0)).await;
    let ordinals = ordinals.unwrap();
    assert_eq!(ordinals.len(), 251);
    assert_eq!(ordinals.first(), Some(&170));
    assert_eq!(ordinals.last(), Some(&420));
    assert!(ordinals.windows(2).all(|pair| pair[1] == pair[0] + 1));
    assert_eq!(requests.len(), 3);

    let (ordinals, requests) = read(&transcript, &command(10, 0, 250)).await;
    let ordinals = ordinals.unwrap();
    assert_eq!(ordinals.len(), 251);
    assert_eq!(ordinals.first(), Some(&10));
    assert_eq!(ordinals.last(), Some(&260));
    assert_eq!(requests.len(), 4);
}

#[tokio::test]
async fn stops_at_the_ends_of_the_transcript() {
    let (ordinals, _) = read(&mixed(), &command(2, 5, 0)).await;
    assert_eq!(ordinals.unwrap(), [1, 2]);
    let (ordinals, _) = read(&mixed(), &command(6, 0, 5)).await;
    assert_eq!(ordinals.unwrap(), [6, 8]);
}

#[tokio::test]
async fn refuses_an_anchor_past_the_watermark_after_one_read() {
    let (result, requests) = read(&mixed(), &command(9, 0, 0)).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Arguments,
            "anchor ordinal 9 exceeds the transcript watermark 8".into(),
            CliExitCode::InvalidArguments
        )
    );
}

#[tokio::test]
async fn refuses_an_anchor_without_a_presented_message() {
    let sparse = Transcript::new(vec![
        (1, message("user-message", "u1")),
        (2, message("assistant-message", "a2")),
        (4, message("assistant-message", "a4")),
    ]);
    assert_eq!(
        failure(read(&sparse, &command(3, 0, 0)).await.0),
        (
            CliErrorPhase::Arguments,
            "no presented transcript message exists at ordinal 3".into(),
            CliExitCode::InvalidArguments
        )
    );
}

#[tokio::test]
async fn refuses_an_anchor_in_an_excluded_category() {
    assert_eq!(
        failure(read(&mixed(), &command(3, 0, 0)).await.0),
        (
            CliErrorPhase::Arguments,
            "anchor ordinal 3 is reasoning; rerun with --include reasoning".into(),
            CliExitCode::InvalidArguments
        )
    );
}

#[tokio::test]
async fn reports_unavailable_history() {
    let degraded = json!({
        "historyState": {
            "kind": "degraded",
            "errorCode": "TRANSCRIPT_UNAVAILABLE",
            "retryable": true,
        },
        "chatId": CHAT_ID,
        "messages": [],
    });
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let command = command(1, 0, 0);
    let (result, _) = runtime
        .serve(
            [Reply::ok(degraded)],
            read_chat_window(&command, &client, None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatRead,
            "transcript history is unavailable (TRANSCRIPT_UNAVAILABLE, retryable: yes)".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

async fn run(
    transcript: &Transcript,
    command: &ReadCliCommand,
) -> (Result<(), GarconClientError>, String) {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut output = CliOutput::new(&mut stdout, &mut stderr, false);
    let (result, _) = runtime
        .serve_with(
            |request| transcript.page(request),
            run_chat_read(command, &client, &mut output, None),
        )
        .await;
    assert!(stderr.is_empty());
    (result, String::from_utf8(stdout).unwrap())
}

#[tokio::test]
async fn prints_the_window_as_text_or_json() {
    let (result, text) = run(&mixed(), &command(4, 1, 1)).await;
    result.unwrap();
    assert!(
        text.starts_with(&format!(
            "chat id: {CHAT_ID}\ntranscript view: view-1\nanchor ordinal: 4\n\n"
        )),
        "{text}"
    );
    let positions = ["a2", "u4", "a6"].map(|content| text.find(content).unwrap());
    assert!(positions.is_sorted(), "{text}");

    let mut json = command(4, 1, 1);
    json.json = true;
    json.included_categories = vec![TranscriptEntryOptionalCategory::Reasoning];
    let (result, text) = run(&mixed(), &json).await;
    result.unwrap();
    let value: Value = garcon_js::json::from_str(&text).unwrap();
    assert_eq!(value["chatId"], CHAT_ID);
    assert_eq!(value["transcriptViewId"], "view-1");
    assert_eq!(value["anchorOrdinal"], 4);
    assert_eq!(value["includedCategories"], json!(["reasoning"]));
    assert_eq!(
        value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["ordinal"].clone())
            .collect::<Vec<_>>(),
        [json!(3), json!(4), json!(5)]
    );
}

#[tokio::test]
async fn reports_a_stale_requested_view_with_a_rerun_hint() {
    let mut stale = command(4, 1, 1);
    stale.transcript_view_id = Some("view-0".into());
    let (result, text) = run(&mixed(), &stale).await;
    assert!(text.is_empty());
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::ChatRead,
            "the transcript view changed; rerun search or read without --transcript-view-id".into(),
            CliExitCode::ConnectionFailure
        )
    );
}
