use garcon_contract::{
    chat_types::ChatMessage,
    chat_view::{ChatHistoryState, TranscriptMessage, TranscriptPage},
    error_codes::ErrorCode,
    transcript_entry_categories::{TranscriptEntryCategory, transcript_entry_category_for_message},
    workspace_reads::{READ_CHAT_MAX_CONTEXT, ReadChatRequest, ReadChatRow, ReadChatWindow},
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::errors::LedgerError;
use garcon_ledger::view_reader::TranscriptHistoryReadError;
use tokio_util::sync::CancellationToken;

use crate::{chat_message_reader::TranscriptPageReader, store::ChatRegistry};

use super::{ChatListAccess, MAX_SAFE_OFFSET, check_signal};

const PAGE_ROWS: u64 = 32;
const MAX_SCAN_PAGES: u64 = 256;
const DEFAULT_TAIL_LIMIT: u32 = 20;

pub async fn read_chat(
    registry: &ChatRegistry,
    pages: &dyn TranscriptPageReader,
    request: &ReadChatRequest,
    access: ChatListAccess<'_>,
    max_result_bytes: usize,
    signal: &CancellationToken,
) -> ExecutorResult<ReadChatWindow> {
    if request.text_limit == Some(0)
        || request.before > READ_CHAT_MAX_CONTEXT
        || request.after > READ_CHAT_MAX_CONTEXT
        || request.included_categories.len() > 6
        || request
            .transcript_view_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 512)
        || match request.ordinal {
            Some(ordinal) => !(1..MAX_SAFE_OFFSET).contains(&ordinal) || request.limit.is_some(),
            None => {
                request.before != 0
                    || request.after != 0
                    || request
                        .limit
                        .is_some_and(|limit| !(1..=READ_CHAT_MAX_CONTEXT).contains(&limit))
            }
        }
    {
        return Err(DomainError::new_validation("invalid chat read window").into());
    }
    let not_found = || {
        DomainError::new(
            ErrorCode::SESSION_NOT_FOUND,
            "Session not found",
            404,
            false,
        )
    };
    let ownership = access
        .executor_id
        .map(|executor| {
            registry
                .chat_ownership(&request.chat_id, executor)
                .ok_or_else(not_found)
        })
        .transpose()?;
    if !registry.has_chat(&request.chat_id) {
        return Err(not_found().into());
    }
    let check_scope = || -> ExecutorResult<()> {
        check_signal(signal)?;
        if let Some(executor) = access.executor_id
            && registry.chat_ownership(&request.chat_id, executor) != ownership
        {
            return Err(not_found().into());
        }
        Ok(())
    };
    let result = read_window(pages, request, max_result_bytes, signal, &check_scope).await;
    check_scope()?;
    result
}

async fn read_window(
    pages: &dyn TranscriptPageReader,
    request: &ReadChatRequest,
    max_result_bytes: usize,
    signal: &CancellationToken,
    check_scope: &dyn Fn() -> ExecutorResult<()>,
) -> ExecutorResult<ReadChatWindow> {
    let read = ReadPages {
        pages,
        request,
        signal,
        check_scope,
    };
    let newest = read
        .page(None, request.transcript_view_id.as_deref(), 1)
        .await?;
    let view = newest.transcript_view_id;
    let mut window = ReadChatWindow {
        chat_id: request.chat_id.clone(),
        transcript_view_id: view.clone(),
        messages: Vec::new(),
        truncated: false,
    };
    let header_size = serde_json::to_vec(&window)?.len();
    let mut remaining = max_result_bytes
        .checked_sub(header_size)
        .ok_or_else(oversized)?;
    let mut scan = Scan {
        read,
        view: &view,
        remaining: MAX_SCAN_PAGES,
    };
    let high = newest.last_ordinal;
    let Some(anchor_ordinal) = request.ordinal else {
        let mut before = scan
            .backward(
                high + 1,
                request.limit.unwrap_or(DEFAULT_TAIL_LIMIT) as usize,
                &mut remaining,
            )
            .await?;
        before.messages.reverse();
        window.messages = before.messages;
        window.truncated = before.truncated;
        scan.page(None, 1).await?;
        return Ok(window);
    };

    if anchor_ordinal > high {
        return Err(DomainError::new_validation(format!(
            "anchor ordinal {anchor_ordinal} exceeds the transcript watermark {high}"
        ))
        .into());
    }
    let anchor = scan
        .page(Some(anchor_ordinal + 1), 1)
        .await?
        .messages
        .into_iter()
        .find(|entry| entry.ordinal.0 == anchor_ordinal as f64)
        .ok_or_else(|| {
            DomainError::new_validation(format!(
                "no presented transcript message exists at ordinal {anchor_ordinal}"
            ))
        })?;
    if let TranscriptEntryCategory::Optional(category) =
        transcript_entry_category_for_message(&anchor.message)
        && !script_default_row(&anchor.message, request.include_errors)
        && !request.included_categories.contains(&category)
    {
        let label = serde_json::to_value(category)?;
        let category = label.as_str().unwrap_or("that category");
        return Err(DomainError::new_validation(format!(
            "anchor ordinal {anchor_ordinal} is {category}; rerun with --include {category}"
        ))
        .into());
    }
    let mut anchored = retain_messages(vec![anchor], request, 1, remaining).await?;
    let anchor = anchored.messages.pop().ok_or_else(oversized)?;
    remaining = anchored.remaining;
    let mut before = scan
        .backward(anchor_ordinal, request.before as usize, &mut remaining)
        .await?;
    before.messages.reverse();
    window.messages = before.messages;
    window.messages.push(anchor);
    let after = scan
        .forward(
            anchor_ordinal + 1,
            high,
            request.after as usize,
            &mut remaining,
        )
        .await?;
    window.messages.extend(after.messages);
    window.truncated = before.truncated || after.truncated;
    scan.page(None, 1).await?;
    Ok(window)
}

struct Scan<'a> {
    read: ReadPages<'a>,
    view: &'a str,
    remaining: u64,
}

struct ReadPages<'a> {
    pages: &'a dyn TranscriptPageReader,
    request: &'a ReadChatRequest,
    signal: &'a CancellationToken,
    check_scope: &'a dyn Fn() -> ExecutorResult<()>,
}

#[derive(Default)]
struct Context {
    messages: Vec<ReadChatRow>,
    truncated: bool,
}

impl Scan<'_> {
    async fn page(&self, before: Option<u64>, limit: u64) -> ExecutorResult<TranscriptPage> {
        self.read.page(before, Some(self.view), limit).await
    }

    async fn backward(
        &mut self,
        mut cursor: u64,
        limit: usize,
        bytes: &mut usize,
    ) -> ExecutorResult<Context> {
        let mut result = Context::default();
        while cursor > 1 && result.messages.len() < limit {
            if self.remaining == 0 {
                result.truncated = true;
                break;
            }
            self.remaining -= 1;
            let page = self.page(Some(cursor), PAGE_ROWS).await?;
            let mut messages = page.messages;
            messages.reverse();
            let retained = retain_messages(
                messages,
                self.read.request,
                limit - result.messages.len(),
                *bytes,
            )
            .await?;
            result.messages.extend(retained.messages);
            *bytes = retained.remaining;
            if retained.truncated {
                result.truncated = true;
                break;
            }
            let Some(next) = page.next_before_ordinal.filter(|next| *next < cursor) else {
                break;
            };
            cursor = next;
        }
        Ok(result)
    }

    async fn forward(
        &mut self,
        mut lower: u64,
        high: u64,
        limit: usize,
        bytes: &mut usize,
    ) -> ExecutorResult<Context> {
        let mut result = Context::default();
        while lower <= high && result.messages.len() < limit {
            if self.remaining == 0 {
                result.truncated = true;
                break;
            }
            self.remaining -= 1;
            let upper = (lower + PAGE_ROWS).min(high + 1);
            let mut page = self.page(Some(upper), upper - lower).await?;
            page.messages
                .retain(|entry| entry.ordinal.0 >= lower as f64);
            let retained = retain_messages(
                page.messages,
                self.read.request,
                limit - result.messages.len(),
                *bytes,
            )
            .await?;
            result.messages.extend(retained.messages);
            *bytes = retained.remaining;
            if retained.truncated {
                result.truncated = true;
                break;
            }
            lower = upper;
        }
        Ok(result)
    }
}

impl ReadPages<'_> {
    async fn page(
        &self,
        before: Option<u64>,
        view: Option<&str>,
        limit: u64,
    ) -> ExecutorResult<TranscriptPage> {
        (self.check_scope)()?;
        let result = self
            .pages
            .page(
                &self.request.chat_id,
                limit,
                before,
                view,
                self.signal,
                None,
            )
            .await;
        (self.check_scope)()?;
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                if matches!(
                    &error,
                    TranscriptHistoryReadError::Ledger(LedgerError::StaleView { .. })
                ) {
                    return Err(stale_view().into());
                }
                if let TranscriptHistoryReadError::Unavailable(unavailable) = &error
                    && let ChatHistoryState::Degraded {
                        error_code,
                        retryable,
                        message,
                    } = &unavailable.history_state
                {
                    let mut details = format!(
                        "transcript history is unavailable ({error_code}, retryable: {})",
                        if *retryable { "yes" } else { "no" }
                    );
                    if let Some(message) = message {
                        details.push_str(": ");
                        details.push_str(message);
                    }
                    return Err(DomainError::new(
                        ErrorCode::TRANSCRIPT_UNAVAILABLE,
                        details,
                        422,
                        *retryable,
                    )
                    .into());
                }
                return Err(error.into());
            }
        };
        if view.is_some_and(|expected| expected != page.transcript_view_id) {
            return Err(stale_view().into());
        }
        Ok(page)
    }
}

fn stale_view() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "Transcript view changed while paging",
        409,
        false,
    )
}

fn oversized() -> DomainError {
    DomainError::new(
        ErrorCode::CLI_RESULT_TOO_LARGE,
        "Transcript read window exceeds its byte limit",
        413,
        false,
    )
}

struct Retained {
    messages: Vec<ReadChatRow>,
    remaining: usize,
    truncated: bool,
}

fn script_default_row(message: &ChatMessage, include_errors: bool) -> bool {
    include_errors
        && (matches!(message, ChatMessage::Error(_))
            || matches!(message, ChatMessage::Notice(_))
                && garcon_contract::transcript_seed::is_user_turn(message))
}

async fn retain_messages(
    entries: Vec<TranscriptMessage>,
    request: &ReadChatRequest,
    limit: usize,
    remaining: usize,
) -> ExecutorResult<Retained> {
    let text_limit = request.text_limit;
    let categories = request.included_categories.clone();
    let include_errors = request.include_errors;
    Ok(tokio::task::spawn_blocking(move || {
        let mut selected = Retained {
            messages: Vec::new(),
            remaining,
            truncated: false,
        };
        for mut entry in entries
            .into_iter()
            .filter(|entry| {
                script_default_row(&entry.message, include_errors)
                    || match transcript_entry_category_for_message(&entry.message) {
                        TranscriptEntryCategory::Conversation => true,
                        TranscriptEntryCategory::Optional(category) => {
                            categories.contains(&category)
                        }
                    }
            })
            .take(limit)
        {
            let text_truncated =
                text_limit.is_some_and(|limit| shorten(&mut entry.message, limit as usize));
            let entry = ReadChatRow {
                entry,
                text_truncated,
            };
            let bytes = garcon_js::json::to_vec(&entry)?.len() + 1;
            let Some(remaining) = selected.remaining.checked_sub(bytes) else {
                selected.truncated = true;
                break;
            };
            selected.remaining = remaining;
            selected.messages.push(entry);
        }
        Ok::<_, serde_json::Error>(selected)
    })
    .await??)
}

fn shorten(message: &mut garcon_contract::chat_types::ChatMessage, mut limit: usize) -> bool {
    use garcon_contract::chat_types::ChatMessage::*;
    let text = match message {
        User(m) => &mut m.content,
        Assistant(m) => &mut m.content,
        AssistantProgress(m) => &mut m.content,
        CommandOutput(m) => &mut m.content,
        CommandResult(m) => &mut m.content,
        ToolResult(m) => return shorten_tool_output(&mut m.content, limit),
        Compaction(m) => &mut m.summary,
        Thinking(m) => &mut m.content,
        Error(m) => &mut m.content,
        Notice(m) => &mut m.content,
        CliRow(m) => &mut m.content,
        _ => return false,
    };
    cut_text(text, &mut limit)
}

fn cut_text(text: &mut String, remaining: &mut usize) -> bool {
    let mut chars = text.char_indices();
    while *remaining > 0 {
        if chars.next().is_none() {
            return false;
        }
        *remaining -= 1;
    }
    let Some((end, _)) = chars.next() else {
        return false;
    };
    text.truncate(end);
    text.shrink_to_fit();
    true
}

fn shorten_tool_output(content: &mut garcon_js::json::Opaque, mut remaining: usize) -> bool {
    use serde_json::Value;
    if garcon_contract::tool_result_message::is_reserved_script_result_content(content.as_value()) {
        return false;
    }
    let mut value = std::mem::take(content).into_value();
    let mut cut = false;
    if let Value::String(text) = &mut value {
        cut = cut_text(text, &mut remaining);
    }
    if let Some(Value::String(text)) = value.get_mut("raw") {
        cut |= cut_text(text, &mut remaining);
    }
    if let Some(Value::Array(items)) = value.get_mut("items") {
        for item in items {
            let text = if item["type"] == "content" && item["content"]["type"] == "text" {
                item.pointer_mut("/content/text")
            } else if item["type"] == "text" {
                item.get_mut("text")
            } else {
                Some(item)
            };
            if let Some(Value::String(text)) = text {
                cut |= cut_text(text, &mut remaining);
            }
        }
    }
    *content = garcon_js::json::Opaque::from_value(value);
    cut
}

#[tokio::test]
async fn outline_shortens_before_budgeting_and_marks_only_cut_rows() {
    let request = serde_json::from_value(
        serde_json::json!({"chatId":"1700000000000001","limit":100,"textLimit":2}),
    )
    .unwrap();
    let mut entries: Vec<_> = (1..=100)
        .map(|i| TranscriptMessage {
            ordinal: garcon_js::Number(i as f64),
            message: garcon_contract::chat_types::ChatMessage::Assistant(
                garcon_contract::chat_types::AssistantMessage {
                    content: if i == 1 {
                        "界é".into()
                    } else {
                        "界é".repeat(1000)
                    },
                    timestamp: "2026-01-01T00:00:00Z".into(),
                    questions: None,
                },
            ),
        })
        .collect();
    entries[1].message = garcon_contract::chat_types::ChatMessage::Compaction(
        garcon_contract::chat_types::CompactionMessage {
            timestamp: "2026-01-01T00:00:00Z".into(),
            summary: "界é".repeat(16000),
            trigger: garcon_contract::chat_types::CompactionTrigger::Auto,
            pre_tokens: None,
            post_tokens: None,
        },
    );
    let page = retain_messages(entries, &request, 100, 56 << 10)
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 100);
    assert!(!page.truncated);
    let data = serde_json::to_value(page.messages).unwrap();
    assert!(data[0].get("textTruncated").is_none());
    assert_eq!(data[1]["textTruncated"], true);
    assert_eq!(data[1]["message"]["summary"], "界é");
    assert_eq!(data[99]["textTruncated"], true);
    assert_eq!(data[99]["message"]["content"], "界é");
}
