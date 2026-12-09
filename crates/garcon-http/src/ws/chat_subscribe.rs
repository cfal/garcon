//! Replay and frame sizing for the browser's view-qualified subscription.

use std::{collections::VecDeque, error::Error, rc::Rc};

use bytes::Bytes;
use garcon_base::{
    domain_error::as_domain_error,
    errors::{DiagnosticError, ErrorMetadata},
};
use garcon_chats::{
    chat_message_reader::ResendCandidates, chat_processing_activity::ChatProcessingActivity,
    chat_transient_feed::ChatTransientFeedStore, store::ChatRegistry,
};
use garcon_contract::{
    chat_transient_feed::ChatTransientFeedSnapshot,
    chat_view::{ResendCandidate, TranscriptReplayResult},
    ws_events::{ChatSubscribedMessage, ClientRequestErrorCode, ClientRequestErrorMessage},
    ws_requests::ChatSubscribeRequest,
};
use garcon_js::Number;
use garcon_ledger::{
    contracts::transcript_view_id, errors::LedgerError, view_reader::TranscriptViewReader,
};

const MAX_TRANSCRIPT_REPLAY_FRAME_BYTES: usize = 1024 * 1024;

#[async_trait::async_trait(?Send)]
pub trait ChatSubscriptions {
    async fn subscribe(
        &self,
        request: &ChatSubscribeRequest,
        client_request_id: &str,
        chat_id: &str,
    ) -> Result<Bytes, ClientRequestErrorMessage>;
}

pub struct ChatSubscribeHandler {
    pub registry: Rc<ChatRegistry>,
    pub reader: Rc<TranscriptViewReader>,
    pub processing: Rc<ChatProcessingActivity>,
    pub feeds: Rc<ChatTransientFeedStore>,
    pub resend_candidates: Rc<ResendCandidates>,
}

#[async_trait::async_trait(?Send)]
impl ChatSubscriptions for ChatSubscribeHandler {
    async fn subscribe(
        &self,
        request: &ChatSubscribeRequest,
        client_request_id: &str,
        chat_id: &str,
    ) -> Result<Bytes, ClientRequestErrorMessage> {
        let request_error = |code, message, retryable| {
            ClientRequestErrorMessage::new(
                client_request_id.into(),
                ChatSubscribeRequest::TYPE.into(),
                code,
                message,
                retryable,
                Some(chat_id.into()),
            )
        };
        if !self.registry.has_chat(chat_id) {
            return Err(request_error(
                ClientRequestErrorCode::SessionNotFound,
                format!("Chat not found: {chat_id}"),
                false,
            ));
        }
        let result = async {
            let view = transcript_view_id(&request.transcript_view_id)?;
            let key = self.reader.capture_chat_key(chat_id)?;
            let replay = self
                .reader
                .replay(
                    chat_id,
                    &view,
                    Number(request.after_ordinal as f64),
                    request
                        .through_ordinal
                        .map(|ordinal| Number(ordinal as f64)),
                    None,
                )
                .await?;
            let candidates = if self.processing.phase(chat_id).is_none() {
                let _pin = self.reader.pin_current_view(&key, &view, None).await?;
                if self.processing.phase(chat_id).is_none() {
                    (self.resend_candidates)(chat_id)?
                } else {
                    vec![]
                }
            } else {
                vec![]
            };
            let feed = self
                .feeds
                .snapshot(chat_id, &replay.append.transcript_view_id)?;
            // A ready replay answers before the next buffered request can prepare a reload.
            Ok::<_, Box<dyn Error>>(fit_chat_subscribed_page(
                client_request_id,
                chat_id,
                replay,
                candidates,
                feed,
            )?)
        }
        .await;
        result.map_err(|error| {
            let (code, message, retryable) = replay_failure(error.as_ref());
            request_error(code, message, retryable)
        })
    }
}

fn replay_failure(error: &(dyn Error + 'static)) -> (ClientRequestErrorCode, String, bool) {
    let (code, ordinarily_retryable) = match error.downcast_ref::<LedgerError>() {
        Some(LedgerError::StaleView { .. }) => (ClientRequestErrorCode::StaleTranscriptView, false),
        Some(LedgerError::InvalidReplayRequest(_)) => {
            (ClientRequestErrorCode::RequestValidationFailed, false)
        }
        _ => (
            ClientRequestErrorCode::HistoryLoadFailed,
            !matches!(
                error.downcast_ref(),
                Some(ReplayEncodingError::FrameLimit(_))
            ),
        ),
    };
    let retryable = as_domain_error(error).map_or(ordinarily_retryable, |domain| domain.retryable);
    let mut message = error.to_string();
    if message.is_empty() {
        message = "Failed to replay chat messages".into();
    }
    (code, message, retryable)
}

#[derive(Debug, thiserror::Error)]
#[error("A transcript replay row exceeds the WebSocket response limit")]
struct TranscriptReplayFrameLimitError;

impl DiagnosticError for TranscriptReplayFrameLimitError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "TranscriptReplayFrameLimitError",
            code: None,
        }
    }
}

fn fit_chat_subscribed_page(
    client_request_id: &str,
    chat_id: &str,
    replay: TranscriptReplayResult,
    resend_candidates: Vec<ResendCandidate>,
    transient_feed: ChatTransientFeedSnapshot,
) -> Result<Bytes, ReplayEncodingError> {
    let first_ordinal = replay.append.first_ordinal.0 as u64;
    let next_after_ordinal = replay.next_after_ordinal.0 as u64;
    let through_ordinal = replay.through_ordinal.0 as u64;
    let mut page = ChatSubscribedMessage::new(
        client_request_id.into(),
        chat_id.into(),
        replay.append.transcript_view_id,
        vec![],
        first_ordinal,
        next_after_ordinal,
        next_after_ordinal,
        through_ordinal,
        next_after_ordinal < through_ordinal,
        resend_candidates,
        transient_feed,
    );
    let cursor_bytes = |next: u64| {
        2 * (next.checked_ilog10().unwrap_or(0) as usize + 1)
            + if next < through_ordinal { 4 } else { 5 }
    };
    let fixed_bytes = garcon_js::json::to_vec(&page)?.len() - cursor_bytes(next_after_ordinal);
    let mut suffix = VecDeque::from(replay.append.messages);
    let mut prefix_bytes = vec![0_usize];
    let mut encoded_bytes = 0;
    for (index, row) in suffix.iter().enumerate() {
        encoded_bytes += usize::from(index != 0) + garcon_js::json::to_vec(row)?.len();
        if fixed_bytes + encoded_bytes > MAX_TRANSCRIPT_REPLAY_FRAME_BYTES {
            break;
        }
        prefix_bytes.push(encoded_bytes);
    }

    let after_ordinal = first_ordinal - 1;
    let mut set_prefix = |count: usize| {
        // Move between the candidate and its suffix without cloning row payloads.
        while count > page.messages.len() {
            // INFALLIBLE: the probe is within the original message count.
            page.messages
                .push(suffix.pop_front().expect("row in excluded suffix"));
        }
        while count < page.messages.len() {
            // INFALLIBLE: the candidate has more than count rows.
            suffix.push_front(page.messages.pop().expect("row in candidate"));
        }
        if suffix.is_empty() {
            next_after_ordinal
        } else {
            // INFALLIBLE: the probe excludes at least one row.
            suffix.front().expect("excluded row").ordinal.0 as u64 - 1
        }
    };
    let mut fitted = None;
    let mut lower = 0;
    let mut upper = prefix_bytes.len();
    while lower < upper {
        let count = lower + (upper - lower) / 2;
        let next = set_prefix(count);
        if next <= after_ordinal && next < through_ordinal {
            lower = count + 1;
        } else if fixed_bytes + prefix_bytes[count] + cursor_bytes(next)
            <= MAX_TRANSCRIPT_REPLAY_FRAME_BYTES
        {
            fitted = Some(count);
            lower = count + 1;
        } else {
            upper = count;
        }
    }
    let count = fitted.ok_or(TranscriptReplayFrameLimitError)?;
    let next = set_prefix(count);
    page.last_ordinal = next;
    page.next_after_ordinal = next;
    page.has_more = next < through_ordinal;
    let bytes = garcon_js::json::to_vec(&page)?;
    debug_assert_eq!(
        bytes.len(),
        fixed_bytes + prefix_bytes[count] + cursor_bytes(next)
    );
    if bytes.len() > MAX_TRANSCRIPT_REPLAY_FRAME_BYTES {
        return Err(TranscriptReplayFrameLimitError.into());
    }
    Ok(Bytes::from(bytes))
}

#[derive(Debug, thiserror::Error)]
enum ReplayEncodingError {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    FrameLimit(#[from] TranscriptReplayFrameLimitError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        chat_types::{AssistantMessage, ChatMessage},
        chat_view::{TranscriptAppend, TranscriptMessage},
    };
    use serde_json::Value;

    fn message(ordinal: u64, content: String) -> TranscriptMessage {
        TranscriptMessage {
            ordinal: Number(ordinal as f64),
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: "2001-09-09T01:46:40.000Z".into(),
                content,
                questions: None,
            }),
        }
    }

    fn encode_replay(
        messages: Vec<TranscriptMessage>,
        after: u64,
        next: u64,
        through: u64,
    ) -> Result<Bytes, Box<dyn Error>> {
        Ok(fit_chat_subscribed_page(
            "request",
            "chat",
            TranscriptReplayResult {
                append: TranscriptAppend {
                    transcript_view_id: "view".into(),
                    first_ordinal: Number((after + 1) as f64),
                    last_ordinal: Number(next as f64),
                    messages,
                },
                next_after_ordinal: Number(next as f64),
                through_ordinal: Number(through as f64),
                has_more: next < through,
            },
            vec![],
            ChatTransientFeedSnapshot {
                server_instance_id: "server".into(),
                chat_id: "chat".into(),
                transcript_view_id: "view".into(),
                transient_revision: 0,
                rows: vec![],
            },
        )?)
    }

    #[test]
    fn frame_limit_counts_utf8_bytes_and_keeps_the_watermark_and_raw_cursor() {
        let text = "\u{1f680}".repeat(150_000);
        let frame = encode_replay(
            vec![message(11, text.clone()), message(13, text)],
            10,
            200,
            600,
        )
        .unwrap();
        assert!(frame.len() <= MAX_TRANSCRIPT_REPLAY_FRAME_BYTES);
        let body: Value = garcon_js::json::from_slice(&frame).unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][0]["ordinal"], 11);
        assert_eq!(body["firstOrdinal"], 11);
        assert_eq!(body["lastOrdinal"], 12);
        assert_eq!(body["nextAfterOrdinal"], 12);
        assert_eq!(body["throughOrdinal"], 600);
        assert_eq!(body["hasMore"], true);
    }

    #[test]
    fn rejects_a_replay_row_that_cannot_fit_in_one_bounded_response_frame() {
        let error = encode_replay(
            vec![message(2, "x".repeat(MAX_TRANSCRIPT_REPLAY_FRAME_BYTES))],
            1,
            2,
            2,
        )
        .unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(ReplayEncodingError::FrameLimit(_))
        ));
        assert_eq!(
            error.to_string(),
            "A transcript replay row exceeds the WebSocket response limit"
        );
    }

    #[test]
    fn a_frame_without_visible_messages_can_consume_hidden_rows() {
        let frame = encode_replay(
            vec![message(5, "x".repeat(MAX_TRANSCRIPT_REPLAY_FRAME_BYTES))],
            1,
            5,
            5,
        )
        .unwrap();
        let body: Value = garcon_js::json::from_slice(&frame).unwrap();
        assert!(body["messages"].as_array().unwrap().is_empty());
        assert_eq!(body["nextAfterOrdinal"], 4);
        assert_eq!(body["hasMore"], true);
    }

    #[test]
    fn reports_a_fenced_replay_with_a_fixed_non_retryable_error() {
        let error = garcon_base::domain_error::TranscriptHistoryUnavailableError::new(
            "LEDGER_FENCED",
            false,
            Some("/synthetic-private/ledger.sqlite".into()),
        );
        assert_eq!(
            replay_failure(&error),
            (
                ClientRequestErrorCode::HistoryLoadFailed,
                "The transcript ledger is unavailable".into(),
                false,
            ),
        );
    }

    #[tokio::test]
    async fn suppresses_resend_candidates_while_the_chat_is_processing() {
        tokio::task::LocalSet::new()
            .run_until(async {
                use std::cell::Cell;
                use std::future::ready;

                use futures::future::LocalBoxFuture;
                use garcon_chats::{
                    chat_processing_activity::{RunningChatSource, TurnReservationSource},
                    chat_transient_feed::ChatTransientFeedStore,
                    store::ChatRegistry,
                };
                use garcon_ledger::{
                    contracts::{
                        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, TranscriptView,
                        transcript_view_id,
                    },
                    errors::LedgerError,
                    sqlite_operations::LedgerResult,
                    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptReadSignal},
                    view_reader::{TranscriptViewAdoption, TranscriptViewReader},
                };
                use serde_json::json;

                const CHAT: &str = "1000000000000001";
                const VIEW: &str = "subscribe-view";
                const REQUEST: &str = "req-sub-running";

                struct ExistingView(Rc<TranscriptLedgerStore>);

                impl TranscriptViewAdoption for ExistingView {
                    fn ensure<'a>(
                        &'a self,
                        key: &'a garcon_ledger::store::LedgerKey,
                        signal: Option<TranscriptReadSignal<'a>>,
                    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
                        let chat_id = key.chat_id();
                        Box::pin(ready((|| {
                            if let Some(signal) = signal {
                                signal.check()?;
                            }
                            self.0.existing_current_view(chat_id)?.ok_or_else(|| {
                                LedgerError::ViewNotInitialized {
                                    chat_id: chat_id.into(),
                                }
                                .into()
                            })
                        })()))
                    }
                }

                struct Processing(bool);

                impl RunningChatSource for Processing {
                    fn is_chat_running(&self, chat: &str) -> bool {
                        assert_eq!(chat, CHAT);
                        self.0
                    }

                    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
                        unreachable!()
                    }
                }

                impl TurnReservationSource for Processing {
                    fn is_chat_turn_reserved(&self, _: &str) -> bool {
                        false
                    }

                    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
                        unreachable!()
                    }

                    fn is_chat_stop_in_flight(&self, _: &str) -> bool {
                        false
                    }
                }

                async fn subscribe(running: bool, reads: Rc<Cell<usize>>) -> Bytes {
                    let root = tempfile::tempdir().unwrap();
                    let workspace = root.path().join("workspace");
                    let ledger = root.path().join("ledger");
                    std::fs::create_dir_all(&workspace).unwrap();
                    std::fs::create_dir_all(&ledger).unwrap();
                    std::fs::write(
                workspace.join("chats.json"),
                json!({"version":6,"sessions":{(CHAT):{
                    "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
                    "projectPath":"/synthetic","carryOverSegments":[],"parentChatId":null,
                    "lineage":null,"nativeSeedReceipt":null,"carryOverMigrationQuarantine":null,
                }}})
                .to_string(),
            )
            .unwrap();
                    let store = Rc::new(
                        TranscriptLedgerStore::new_managed(
                            ledger.to_str().unwrap(),
                            Default::default(),
                        )
                        .unwrap(),
                    );
                    store
                        .seed_view_for_test(
                            CHAT,
                            InitializeViewInput {
                                view_id: Some(transcript_view_id(VIEW).unwrap()),
                                content_start_ordinal: 1,
                                rows: &[LedgerRowDraft {
                                    at: "2026-11-28T09:00:00.000Z".into(),
                                    provider_meta: None,
                                    data: LedgerRowData::Notice {
                                        message: "Synthetic notice".into(),
                                        detail: LedgerNoticeDetail::Other(json!({}).into()),
                                    },
                                }],
                            },
                        )
                        .await
                        .unwrap();
                    let processing = Rc::new(Processing(running));
                    let handler = ChatSubscribeHandler {
                        registry: ChatRegistry::open(&workspace).await.unwrap(),
                        reader: Rc::new(TranscriptViewReader::new(
                            store.clone(),
                            Rc::new(ExistingView(store.clone())),
                        )),
                        processing: Rc::new(ChatProcessingActivity {
                            running: processing.clone(),
                            reservations: processing,
                            is_chat_executor_reconnecting: Rc::new(|_| false),
                        }),
                        feeds: Rc::new(
                            ChatTransientFeedStore::new("server-instance".into()).unwrap(),
                        ),
                        resend_candidates: Rc::new(move |chat: &str| {
                            assert_eq!(chat, CHAT);
                            reads.set(reads.get() + 1);
                            Ok(vec![ResendCandidate {
                                ordinal: Number(1.0),
                                content: "hello".into(),
                                attachment_names: vec![],
                            }])
                        }),
                    };
                    let request = ChatSubscribeRequest::new(
                        Some(REQUEST.into()),
                        Some(CHAT.into()),
                        VIEW.into(),
                        1,
                        None,
                    );
                    let reply = handler.subscribe(&request, REQUEST, CHAT).await;
                    store.close_for_test().await.unwrap();
                    reply.unwrap()
                }

                for (running, candidate_reads, candidates) in [
                    (true, 0, json!([])),
                    (
                        false,
                        1,
                        json!([{"ordinal":1,"content":"hello","attachmentNames":[]}]),
                    ),
                ] {
                    let reads = Rc::new(Cell::new(0));
                    let reply: Value =
                        garcon_js::json::from_slice(&subscribe(running, reads.clone()).await)
                            .unwrap();
                    assert_eq!(reply["type"], "chat-subscribed");
                    assert_eq!(reply["clientRequestId"], REQUEST);
                    assert_eq!(
                        reply["resendCandidates"], candidates,
                        "processing: {running}"
                    );
                    assert_eq!(reads.get(), candidate_reads, "processing: {running}");
                }
            })
            .await;
    }
}
