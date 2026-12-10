use super::*;

const DEFAULT_SEARCH_TIMEOUT: Duration = Duration::from_secs(5);

impl TranscriptSearchController {
    pub(crate) fn validate_result_view(&self, chat_id: &str, view: &str) -> ExecutorResult<bool> {
        if !self.enabled() || !(self.deps.has_chat)(chat_id) {
            return Ok(false);
        }
        match self.deps.store.existing_current_view(chat_id) {
            Ok(current) => Ok(current.is_some_and(|current| current.view_id.as_str() == view)),
            Err(error)
                if fenced(error.as_ref())
                    || matches!(
                        error.downcast_ref::<LedgerAdmissionError>(),
                        Some(
                            LedgerAdmissionError::Unprobed
                                | LedgerAdmissionError::Retired
                                | LedgerAdmissionError::UnknownChat
                        )
                    ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn search(
        &self,
        options: TranscriptSearchOptions<'_>,
    ) -> ExecutorResult<ChatSearchResponse> {
        if !self.enabled() {
            return Err(if self.admission_failed.get() || self.closed.get() {
                unavailable(
                    ErrorCode::SEARCH_INDEX_UNAVAILABLE,
                    "Transcript search is unavailable",
                    true,
                )
            } else {
                unavailable(
                    ErrorCode::TRANSCRIPT_SEARCH_DISABLED,
                    "Transcript search is disabled",
                    false,
                )
            }
            .into());
        }
        let execution = self
            .enable_abort
            .borrow()
            .as_ref()
            .map_or_else(CancellationToken::new, CancellationToken::child_token);
        let timeout = self.deps.timeout.unwrap_or(DEFAULT_SEARCH_TIMEOUT);
        let deadline = tokio::time::sleep_until(Instant::now() + timeout);
        let timeout_signal = execution.clone();
        let cancel = async {
            deadline.await;
            timeout_signal.cancel();
        };
        let search = self.search_current_views(&options, &execution);
        tokio::pin!(search);
        let result = tokio::select! {
            biased;
            result = &mut search => result,
            () = cancel => search.await,
        };
        result.map_err(|error| {
            let js_abort = error
                .downcast_ref::<SearchServiceError>()
                .is_some_and(|error| matches!(error, SearchServiceError::Aborted));
            if js_abort && options.signal.is_some_and(CancellationToken::is_cancelled) {
                return abort_error_with_message("Aborted").into();
            }
            self.translate_search_error(error.as_ref()).into()
        })
    }

    async fn search_current_views(
        &self,
        options: &TranscriptSearchOptions<'_>,
        execution: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse> {
        if options.signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(SearchServiceError::Aborted.into());
        }
        let start = Instant::now();
        let (allowed, failures, unindexed, unique) = self.admit(options.allowed_chat_ids);
        let snapshot_ms = elapsed_ms(start);
        let mode = options.mode.unwrap_or(ChatSearchResultMode::Page);
        let snippet_limit = clamp(
            options.snippet_limit,
            1,
            CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64,
            CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64,
        );
        let offset = clamp(Some(options.offset), 0, CHAT_SEARCH_MAX_OFFSET, 0);
        if mode == ChatSearchResultMode::Prefix && (offset != 0 || snippet_limit != 1) {
            return Err(NamedError {
                name: "RangeError".into(),
                message: "Invalid transcript search prefix projection".into(),
                code: None,
            }
            .into());
        }
        let compile_started = Instant::now();
        let query = compile_chat_search_query(options.query, options.text_tokens);
        let clause_count = query.clauses.len();
        let compile_ms = elapsed_ms(compile_started);
        let order = match options.sort {
            ChatSearchSort::Relevance => TranscriptSearchOrder::Relevance,
            _ => TranscriptSearchOrder::Allowlist,
        };
        let limit = clamp(
            options.limit,
            1,
            match mode {
                ChatSearchResultMode::Page => CHAT_SEARCH_MAX_PAGE_SIZE,
                ChatSearchResultMode::Prefix => CHAT_SEARCH_MAX_PREFIX_SIZE,
            },
            CHAT_SEARCH_DEFAULT_PAGE_SIZE,
        );
        let allowed_views: HashMap<_, _> = allowed
            .iter()
            .map(|chat| (chat.chat_id.clone(), chat.transcript_view_id.clone()))
            .collect();
        let mut result = match self
            .deps
            .service
            .search(TranscriptSearchRequest {
                search: ReaderSearch {
                    query,
                    order,
                    mode,
                    offset,
                    limit,
                    snippet_limit: snippet_limit as usize,
                },
                allowed_chats: allowed,
                admission_signal: options.signal,
                execution_signal: execution,
            })
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if matches!(
                    error,
                    SearchServiceError::Timeout | SearchServiceError::Aborted
                ) && !options.signal.is_some_and(CancellationToken::is_cancelled)
                {
                    self.warn(
                        "Transcript search controller timed out",
                        "SEARCH_TIMEOUT",
                        [
                            (
                                "requestedCandidateCount",
                                json!(options.allowed_chat_ids.len()),
                            ),
                            ("uniqueCandidateCount", json!(unique)),
                            ("admittedChatCount", json!(allowed_views.len())),
                            ("controllerFailureCount", json!(failures.len())),
                            ("unindexedChatCount", json!(unindexed)),
                            ("clauseCount", json!(clause_count)),
                            ("snapshotMs", json!(snapshot_ms)),
                            ("compileMs", json!(compile_ms)),
                            ("totalMs", json!(elapsed_ms(start))),
                        ],
                    );
                }
                return Err(error.into());
            }
        };
        let total_results = result.results.len();
        let mut results = Vec::with_capacity(total_results);
        for row in result.results.drain(..) {
            if allowed_views.get(&row.chat_id) == Some(&row.transcript_view_id)
                && self.validate_result_view(&row.chat_id, &row.transcript_view_id)?
            {
                results.push(row);
            }
        }
        Ok(ChatSearchResponse {
            query: options.query.into(),
            mode: result.mode,
            snippet_limit: Number(result.snippet_limit as f64),
            removed_stale_result_count: (total_results - results.len()) as u64,
            results,
            page: result.page,
            index: merge_search_failures(result.index, failures, unindexed),
        })
    }

    fn admit(
        &self,
        ids: &[String],
    ) -> (
        Vec<TranscriptSearchAllowedChat>,
        Vec<ChatSearchFailedChat>,
        u64,
        usize,
    ) {
        let state = self.admissions.borrow();
        let mut unique = HashSet::new();
        let mut allowed = Vec::new();
        let mut failures = Vec::new();
        let mut unindexed = 0;
        for id in ids.iter().filter(|id| unique.insert(*id)) {
            if let Some(snapshot) = state.snapshots.get(id) {
                allowed.push(TranscriptSearchAllowedChat {
                    chat_id: id.clone(),
                    transcript_view_id: snapshot.view_id.to_string(),
                    through_ordinal: snapshot.ordinal,
                });
            } else if let Some(code) = state.fenced.get(id) {
                failures.push(search_failure_detail(
                    id,
                    ChatSearchFailureStage::Ledger,
                    code,
                ));
            } else if let Some(code) = state.adoption_failed.get(id) {
                failures.push(search_failure_detail(
                    id,
                    ChatSearchFailureStage::Adoption,
                    code,
                ));
            } else {
                unindexed += 1;
            }
        }
        (allowed, failures, unindexed, unique.len())
    }

    fn translate_search_error(&self, error: &(dyn Error + 'static)) -> DomainError {
        let message = error.to_string();
        if message == "SEARCH_TIMEOUT" || is_abort(error) {
            return unavailable(
                ErrorCode::SEARCH_TIMEOUT,
                "Transcript search timed out",
                true,
            );
        }
        if message == "SEARCH_INDEX_BUSY" {
            return unavailable(
                ErrorCode::SEARCH_INDEX_BUSY,
                "Transcript search is busy",
                true,
            );
        }
        let name = error_metadata(error).name;
        let name = if name.len() <= 64
            && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            name
        } else {
            "UNKNOWN"
        };
        self.warn(
            "Transcript search request failed",
            safe_code(&message).unwrap_or("SEARCH_INTERNAL"),
            [("errorName", json!(name))],
        );
        unavailable(
            ErrorCode::SEARCH_INDEX_UNAVAILABLE,
            "Transcript search is unavailable",
            true,
        )
    }
}

fn unavailable(code: ErrorCode, message: &str, retryable: bool) -> DomainError {
    DomainError::new(
        code,
        message,
        if code == ErrorCode::TRANSCRIPT_SEARCH_DISABLED {
            409
        } else {
            503
        },
        retryable,
    )
}

pub(super) fn elapsed_ms(started: Instant) -> u64 {
    (started.elapsed().as_secs_f64() * 1000.0).round() as u64
}

pub(super) fn safe_code(value: &str) -> Option<&str> {
    (value.len() <= 64
        && value.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'))
    .then_some(value)
}

pub(super) fn is_abort(error: &(dyn Error + 'static)) -> bool {
    is_abort_error(error)
        || error
            .downcast_ref::<SearchServiceError>()
            .is_some_and(|error| matches!(error, SearchServiceError::Aborted))
}

fn clamp(value: Option<f64>, minimum: u64, maximum: u64, default: u64) -> u64 {
    value
        .filter(|&value| is_integer(value))
        .map_or(default, |value| {
            value.clamp(minimum as f64, maximum as f64) as u64
        })
}

fn search_failure_detail(
    chat_id: &str,
    stage: ChatSearchFailureStage,
    code: &str,
) -> ChatSearchFailedChat {
    let recovery = classify_chat_search_failure_recovery(&stage, code);
    ChatSearchFailedChat {
        chat_id: chat_id.into(),
        transcript_view_id: None,
        stage,
        error_code: code.into(),
        indexed_through_ordinal: None,
        target_through_ordinal: None,
        recovery,
    }
}

fn merge_search_failures(
    mut index: ChatSearchIndexStatus,
    mut failures: Vec<ChatSearchFailedChat>,
    unindexed: u64,
) -> ChatSearchIndexStatus {
    index.failed_chat_count += failures.len() as u64;
    failures.sort_by(|left, right| left.chat_id.cmp(&right.chat_id));
    let mut seen = HashSet::new();
    index.failed_chats = failures
        .into_iter()
        .chain(index.failed_chats)
        .filter(|failure| seen.insert(failure.chat_id.clone()))
        .take(CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS)
        .collect();
    index.unindexed_chat_count = unindexed;
    index.failed_chats_omitted_count = index
        .failed_chat_count
        .saturating_sub(index.failed_chats.len() as u64);
    index
}

pub(super) fn fenced(error: &(dyn Error + 'static)) -> bool {
    matches!(
        error.downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_failed_chats_by_identifier_bytes() {
        let index = ChatSearchIndexStatus {
            indexed_chat_count: 0,
            pending_chat_count: 0,
            failed_chat_count: 0,
            unindexed_chat_count: 0,
            unsupported_chat_count: 0,
            results_truncated: false,
            failed_chats: Vec::new(),
            failed_chats_omitted_count: 0,
        };
        let failures = ["b", "A", "a", "B"]
            .into_iter()
            .map(|id| search_failure_detail(id, ChatSearchFailureStage::Ledger, "FENCED"))
            .collect();
        let merged = merge_search_failures(index, failures, 0);
        let ids: Vec<_> = merged
            .failed_chats
            .iter()
            .map(|failure| failure.chat_id.as_str())
            .collect();
        assert_eq!(ids, ["A", "B", "a", "b"]);
    }
}
