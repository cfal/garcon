use std::{
    cmp::Ordering,
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering as AtomicOrdering},
    },
    time::{Duration, Instant},
};

use garcon_contract::chat_search::{
    CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_OFFSET, CHAT_SEARCH_MAX_PAGE_SIZE,
    CHAT_SEARCH_MAX_PREFIX_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, ChatSearchIndexStatus,
    ChatSearchPage, ChatSearchQueryV1, ChatSearchResult, ChatSearchResultMode, ChatSearchSnippet,
    ChatSearchSnippetRole, TranscriptSearchAllowedChat,
};
use garcon_js::{Number, collation::Collation, is_safe_integer};
use indexmap::IndexMap;
use rusqlite::{CachedStatement, Connection, params};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use thiserror::Error;

use super::{
    CompiledSearchTerm, SearchQueryError,
    allowlist::{index_status, prepare_allowed, stage_allowed},
    compile_structured_terms,
    snippet::snippet,
};
use crate::schema::{ChunkBodyDecoder, ChunkBodyError, read_counter};

pub const SEARCH_QUERY_MATCH_ROW_LIMIT: usize = 10_000;
pub(crate) const SEARCH_QUERY_SCAN_BUDGET: Duration = Duration::from_millis(3_500);
pub(crate) const FIRST_PASS_LIMIT: Duration = Duration::from_millis(350);
const HYDRATION_BUDGET: Duration = Duration::from_millis(4_500);

#[derive(Clone)]
pub(crate) struct SearchScanBudget {
    started: Instant,
    duration: Duration,
    first_pass_limit: Duration,
    deadline: Arc<AtomicU64>,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl SearchScanBudget {
    pub(crate) fn new(
        started: Instant,
        duration: Duration,
        first_pass_limit: Duration,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            started,
            duration,
            first_pass_limit,
            deadline: Arc::new(AtomicU64::new(nanos(duration))),
            cancelled: Arc::new(cancelled),
        }
    }

    pub(crate) fn should_interrupt(&self) -> bool {
        (self.cancelled)() || self.cut_by_budget()
    }

    pub(crate) fn cut_by_budget(&self) -> bool {
        !(self.cancelled)()
            && nanos(self.started.elapsed()) >= self.deadline.load(AtomicOrdering::Relaxed)
    }

    pub(crate) fn interrupted_by_budget(&self, error: &rusqlite::Error) -> bool {
        self.cut_by_budget()
            && matches!(
                error,
                rusqlite::Error::SqliteFailure(error, _)
                    if error.code == rusqlite::ErrorCode::OperationInterrupted
            )
    }

    fn interrupted_search(&self, error: &SearchError) -> bool {
        matches!(error, SearchError::Sql(error) if self.interrupted_by_budget(error))
    }

    fn remaining(&self) -> Duration {
        self.duration.saturating_sub(self.started.elapsed())
    }

    fn set_relative(&self, duration: Duration) {
        self.deadline.store(
            nanos(self.started.elapsed().saturating_add(duration)),
            AtomicOrdering::Relaxed,
        );
    }

    fn preliminary(&self) {
        self.set_relative(
            self.duration
                .max(HYDRATION_BUDGET)
                .saturating_sub(self.started.elapsed()),
        );
    }

    fn stage(&self) {
        self.set_relative(self.remaining() / 3);
    }

    fn lift(&self) {
        self.set_relative(Duration::MAX);
    }

    fn start_term(&self, remaining_terms: usize, maximum: Duration) {
        let share = (self.remaining() / remaining_terms as u32).min(maximum);
        self.set_relative(share);
    }

    fn hydrate(&self) {
        self.set_relative(HYDRATION_BUDGET.saturating_sub(self.started.elapsed()));
    }
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn interrupted() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
        None,
    )
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptSearchOrder {
    #[default]
    Relevance,
    Allowlist,
}

#[derive(Debug, Clone, Copy)]
pub struct SearchIndexOptions<'a> {
    pub query: &'a ChatSearchQueryV1,
    pub allowed_chats: &'a [TranscriptSearchAllowedChat],
    pub order: TranscriptSearchOrder,
    pub mode: ChatSearchResultMode,
    pub offset: Option<Number>,
    pub limit: Option<Number>,
    pub snippet_limit: Option<Number>,
    pub role: Option<garcon_contract::chat_search::ChatSearchRole>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchIndexResult {
    pub mode: ChatSearchResultMode,
    pub snippet_limit: usize,
    pub results: Vec<ChatSearchResult>,
    pub page: ChatSearchPage,
    #[serde(serialize_with = "serialize_index")]
    pub index: ChatSearchIndexStatus,
}

fn serialize_index<S: Serializer>(
    value: &ChatSearchIndexStatus,
    writer: S,
) -> Result<S::Ok, S::Error> {
    if value.indexed_chat_count == 0
        && value.pending_chat_count == 0
        && value.failed_chat_count == 0
    {
        return value.serialize(writer);
    }
    let mut object = writer.serialize_struct("ChatSearchIndexStatus", 8)?;
    object.serialize_field("indexedChatCount", &value.indexed_chat_count)?;
    object.serialize_field("failedChatCount", &value.failed_chat_count)?;
    object.serialize_field("unindexedChatCount", &value.unindexed_chat_count)?;
    object.serialize_field("unsupportedChatCount", &value.unsupported_chat_count)?;
    object.serialize_field("resultsTruncated", &value.results_truncated)?;
    object.serialize_field("failedChats", &value.failed_chats)?;
    object.serialize_field("failedChatsOmittedCount", &value.failed_chats_omitted_count)?;
    object.serialize_field("pendingChatCount", &value.pending_chat_count)?;
    object.end()
}

#[derive(Debug, Error)]
pub enum SearchError {
    #[error("Transcript search prefix offset must be zero")]
    PrefixOffset,
    #[error("Transcript search prefix requires one snippet")]
    PrefixSnippetLimit,
    #[error("Transcript search allowlist frontier is invalid")]
    AllowlistFrontier,
    #[error("Transcript search allowlist has contradictory snapshots")]
    ContradictoryAllowlist,
    #[error("SEARCH_TIMEOUT")]
    Timeout,
    #[error(transparent)]
    Query(#[from] SearchQueryError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    ChunkBody(#[from] ChunkBodyError),
}

type Key = (String, String);

struct Candidate {
    id: i64,
    ordinal: u64,
    rank: f64,
}

struct TermMatch {
    rank: f64,
    rows: Vec<Candidate>,
}

#[derive(Default)]
struct TermMatches {
    matches: IndexMap<Key, TermMatch>,
    truncated: bool,
    budget_cut: bool,
    progress: usize,
}

const READ_CHUNK: &str = "SELECT body_zstd, role, timestamp FROM search_chunks WHERE id = ?";

fn read_chunk(
    statement: &mut CachedStatement<'_>,
    decoder: &mut ChunkBodyDecoder,
    id: i64,
) -> Result<(String, ChatSearchSnippetRole, Option<String>), SearchError> {
    let mut rows = statement.query([id])?;
    let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    Ok((
        decoder.decode_value(row.get_ref(0)?)?,
        role(row.get(1)?),
        row.get(2)?,
    ))
}

const MAX_SCOPED_CHATS: usize = 8;
const MAX_STAGED_CHUNKS: i64 = 250_000;
const ROLE_SCAN_LIMIT: usize = 12_000;
const STAGING_HIT_THRESHOLD: i64 = 128;

const SCOPED: &str = "SELECT chunks.id, allowed.rowid, chunks.ordinal
         FROM temp.search_allowed_chats allowed
         CROSS JOIN search_chunks chunks ON chunks.chat_id = allowed.chat_id
            AND chunks.transcript_view_id = allowed.transcript_view_id
            AND chunks.ordinal <= allowed.through_ordinal";

fn has_enough_hits_to_stage(
    db: &Connection,
    ranges: &[(i64, i64)],
    terms: &[CompiledSearchTerm<'_>],
) -> rusqlite::Result<bool> {
    let mut probe = db.prepare_cached(
        "SELECT count(*) FROM (
            SELECT rowid FROM search_chunks_fts
            WHERE search_chunks_fts MATCH ? AND rowid BETWEEN ? AND ? LIMIT ?
         )",
    )?;
    let mut remaining = STAGING_HIT_THRESHOLD;
    'terms: for term in terms {
        let query = format!("body:({})", term.fts_query);
        for &(start, end) in ranges {
            remaining -= probe.query_row(params![query, start, end, remaining], |row| {
                row.get::<_, i64>(0)
            })?;
            if remaining == 0 {
                break 'terms;
            }
        }
    }
    Ok(remaining == 0)
}

fn stage_chunks(
    db: &Connection,
    role: Option<i64>,
    budget: &SearchScanBudget,
) -> rusqlite::Result<bool> {
    let scoped = match role {
        Some(code) => format!("{SCOPED} AND chunks.role = {code}"),
        None => SCOPED.to_owned(),
    };
    if db
        .prepare_cached(&format!("{scoped} LIMIT 1 OFFSET ?"))?
        .exists([MAX_STAGED_CHUNKS])?
    {
        return Ok(false);
    }
    budget.lift();
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS search_scoped_chunks (
            id INTEGER PRIMARY KEY,
            allowed_id INTEGER NOT NULL,
            ordinal INTEGER NOT NULL
         ) STRICT;",
    )?;
    db.prepare_cached(&format!("INSERT INTO temp.search_scoped_chunks {scoped}"))?
        .execute([])?;
    Ok(true)
}

fn candidate_ranges(db: &Connection, chat_count: usize) -> rusqlite::Result<Vec<(i64, i64)>> {
    if chat_count > MAX_SCOPED_CHATS {
        return Ok(vec![(i64::MIN, i64::MAX)]);
    }
    let mut statement = db.prepare_cached(
        "SELECT
           (SELECT id FROM search_chunks WHERE chat_id = allowed.chat_id
              AND transcript_view_id = allowed.transcript_view_id
              AND ordinal <= allowed.through_ordinal ORDER BY ordinal LIMIT 1),
           (SELECT id FROM search_chunks WHERE chat_id = allowed.chat_id
              AND transcript_view_id = allowed.transcript_view_id
              AND ordinal <= allowed.through_ordinal ORDER BY ordinal DESC LIMIT 1)
         FROM temp.search_allowed_chats allowed ORDER BY 2 DESC",
    )?;
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    for span in statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))? {
        let (Some(start), Some(end)) = span? else {
            continue;
        };
        if let Some((lower, _)) = ranges.last_mut()
            && lower.saturating_sub(end) <= SEARCH_QUERY_MATCH_ROW_LIMIT as i64
        {
            *lower = (*lower).min(start);
        } else {
            ranges.push((start, end));
        }
    }
    Ok(ranges)
}

fn term_matches(
    db: &Connection,
    ranges: &[(i64, i64)],
    staged: bool,
    role: Option<i64>,
    term: &CompiledSearchTerm<'_>,
    budget: &SearchScanBudget,
    decoder: &mut ChunkBodyDecoder,
) -> Result<TermMatches, SearchError> {
    if budget.should_interrupt() {
        if budget.cut_by_budget() {
            return Ok(TermMatches {
                truncated: true,
                budget_cut: true,
                ..TermMatches::default()
            });
        }
        return Err(interrupted().into());
    }
    let (source, scope) = if staged {
        (
            "temp.search_scoped_chunks",
            "allowed.rowid = chunks.allowed_id",
        )
    } else {
        (
            "search_chunks",
            "allowed.chat_id = chunks.chat_id AND allowed.transcript_view_id = chunks.transcript_view_id",
        )
    };
    let role_column = match (role, staged) {
        (None, _) => "",
        (Some(_), false) => ", chunks.role",
        (Some(_), true) => ", (SELECT role FROM search_chunks WHERE id=chunks.id)",
    };
    let mut statement = db.prepare_cached(&format!(
        "SELECT chunks.id, allowed.chat_id, allowed.transcript_view_id, chunks.ordinal,
            search_chunks_fts.rank{role_column}
         FROM search_chunks_fts
         JOIN {source} chunks ON chunks.id = search_chunks_fts.rowid
         JOIN temp.search_allowed_chats allowed ON {scope}
            AND chunks.ordinal <= allowed.through_ordinal
         JOIN search_chat_state state ON state.chat_id = allowed.chat_id
            AND state.transcript_view_id = allowed.transcript_view_id
            AND state.status IN ('pending', 'indexed')
            AND chunks.ordinal <= state.indexed_through
         WHERE search_chunks_fts MATCH ? AND search_chunks_fts.rowid BETWEEN ? AND ?
         ORDER BY search_chunks_fts.rowid DESC LIMIT ?",
    ))?;
    let query = format!("body:({})", term.fts_query);
    let mut verify = term
        .literal
        .as_ref()
        .map(|literal| -> Result<_, rusqlite::Error> {
            Ok((literal, db.prepare_cached(READ_CHUNK)?))
        })
        .transpose()?;
    let mut matches = IndexMap::<Key, TermMatch>::new();
    let mut scanned = 0;
    let mut processed = 0;
    let mut candidates = 0;
    let mut budget_cut = false;
    'ranges: for &(start, end) in ranges {
        if budget_cut {
            break;
        }
        let remaining = if role.is_some() {
            ROLE_SCAN_LIMIT + 1 - scanned
        } else {
            SEARCH_QUERY_MATCH_ROW_LIMIT + 1 - candidates
        };
        let mut hits = match statement.query(params![query, start, end, remaining as i64]) {
            Ok(hits) => hits,
            Err(error) if budget.interrupted_by_budget(&error) => {
                budget_cut = true;
                break 'ranges;
            }
            Err(error) => return Err(error.into()),
        };
        loop {
            if budget.should_interrupt() {
                if budget.cut_by_budget() {
                    budget_cut = true;
                    break 'ranges;
                }
                return Err(interrupted().into());
            }
            let row = match hits.next() {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(error) if budget.interrupted_by_budget(&error) => {
                    budget_cut = true;
                    break 'ranges;
                }
                Err(error) => return Err(error.into()),
            };
            scanned += 1;
            if let Some(code) = role {
                if scanned > ROLE_SCAN_LIMIT {
                    break 'ranges;
                }
                if row.get::<_, i64>(5)? != code {
                    processed += 1;
                    continue;
                }
            }
            candidates += 1;
            if candidates > SEARCH_QUERY_MATCH_ROW_LIMIT {
                break 'ranges;
            }
            let candidate = Candidate {
                id: row.get(0)?,
                ordinal: read_counter(row, 3)?,
                rank: row.get(4)?,
            };
            if let Some((literal, body)) = &mut verify {
                let text = match read_chunk(body, decoder, candidate.id) {
                    Ok((text, _, _)) => text,
                    Err(error) if budget.interrupted_search(&error) => {
                        budget_cut = true;
                        break 'ranges;
                    }
                    Err(error) => return Err(error),
                };
                if literal.first_span(&text).is_none() {
                    processed += 1;
                    continue;
                }
            }
            processed += 1;
            let key = (row.get(1)?, row.get(2)?);
            let group = matches.entry(key).or_insert_with(|| TermMatch {
                rank: candidate.rank,
                rows: Vec::new(),
            });
            group.rank = group.rank.min(candidate.rank);
            group.rows.push(candidate);
        }
    }
    let truncated =
        budget_cut || scanned > ROLE_SCAN_LIMIT || candidates > SEARCH_QUERY_MATCH_ROW_LIMIT;
    Ok(TermMatches {
        matches,
        truncated,
        budget_cut,
        progress: processed,
    })
}

fn by_rank(left: f64, right: f64) -> Ordering {
    left.partial_cmp(&right).unwrap_or(Ordering::Equal)
}

fn coverage<'a>(
    terms: &'a [TermMatches],
    allowed: &[TranscriptSearchAllowedChat],
    order: TranscriptSearchOrder,
) -> Vec<(&'a Key, f64)> {
    let Some(first) = terms.first() else {
        return Vec::new();
    };
    let mut rows: Vec<_> = first
        .matches
        .keys()
        .filter_map(|key| {
            let rank = terms.iter().try_fold(0.0, |score, term| {
                term.matches.get(key).map(|matched| score + matched.rank)
            })?;
            Some((key, rank))
        })
        .collect();
    let priorities = (order == TranscriptSearchOrder::Allowlist).then(|| {
        allowed
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.chat_id.as_str(), index))
            .collect::<HashMap<_, _>>()
    });
    let collator = Collation::english();
    rows.sort_by(|(left, left_rank), (right, right_rank)| {
        let primary = if let Some(priorities) = &priorities {
            let priority = |key: &Key| {
                priorities
                    .get(key.0.as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            };
            priority(left).cmp(&priority(right))
        } else {
            by_rank(*left_rank, *right_rank)
        };
        primary
            .then_with(|| collator.compare(&left.0, &right.0))
            .then_with(|| collator.compare(&left.1, &right.1))
    });
    rows
}

fn role(code: i64) -> ChatSearchSnippetRole {
    match code {
        0 => ChatSearchSnippetRole::User,
        1 => ChatSearchSnippetRole::Assistant,
        2 => ChatSearchSnippetRole::Tool,
        _ => ChatSearchSnippetRole::System,
    }
}

fn hydrate(
    db: &Connection,
    page: &[(&Key, f64)],
    terms: &[CompiledSearchTerm<'_>],
    matches: &[TermMatches],
    snippet_limit: usize,
    budget: &SearchScanBudget,
    decoder: &mut ChunkBodyDecoder,
) -> Result<(Vec<ChatSearchResult>, bool), SearchError> {
    budget.hydrate();
    let mut statement = db.prepare_cached(READ_CHUNK)?;
    let mut truncated = false;
    let mut results = Vec::with_capacity(page.len());
    for (key, rank) in page {
        let mut rows = IndexMap::new();
        for term in matches {
            if let Some(group) = term.matches.get(*key) {
                for row in &group.rows {
                    rows.insert(row.id, row);
                }
            }
        }
        let mut best: Vec<&Candidate> = Vec::with_capacity(snippet_limit + 1);
        for &row in rows.values() {
            best.push(row);
            best.sort_by(|left, right| {
                by_rank(left.rank, right.rank).then_with(|| left.ordinal.cmp(&right.ordinal))
            });
            best.truncate(snippet_limit);
        }
        let mut snippets = Vec::with_capacity(best.len());
        for candidate in best {
            if budget.should_interrupt() {
                if budget.cut_by_budget() {
                    truncated = true;
                    break;
                }
                return Err(interrupted().into());
            }
            let (body, role, timestamp) = match read_chunk(&mut statement, decoder, candidate.id) {
                Ok(chunk) => chunk,
                Err(error) if budget.interrupted_search(&error) => {
                    truncated = true;
                    break;
                }
                Err(error) => return Err(error),
            };
            snippets.push(ChatSearchSnippet {
                ordinal: candidate.ordinal,
                role,
                timestamp,
                text: snippet(&body, terms),
            });
        }
        results.push(ChatSearchResult {
            chat_id: key.0.clone(),
            transcript_view_id: key.1.clone(),
            score: Number(-*rank),
            matched_message_count: rows.len() as u64,
            snippets,
        });
    }
    Ok((results, truncated))
}

fn clamp(value: Option<Number>, default: u64, maximum: u64) -> u64 {
    value
        .map(|value| value.0)
        .filter(|value| value.is_finite() && value.trunc() == *value)
        .map_or(default, |value| value.clamp(1.0, maximum as f64) as u64)
}

fn scan_terms(
    db: &Connection,
    ranges: &[(i64, i64)],
    staged: bool,
    role: Option<i64>,
    terms: &[CompiledSearchTerm<'_>],
    budget: &SearchScanBudget,
    decoder: &mut ChunkBodyDecoder,
) -> Result<Vec<TermMatches>, SearchError> {
    let mut matches = Vec::with_capacity(terms.len());
    let mut unfinished = Vec::new();
    for (index, term) in terms.iter().enumerate() {
        let maximum = if terms.len() == 1 {
            SEARCH_QUERY_SCAN_BUDGET
        } else {
            budget.first_pass_limit
        };
        budget.start_term(terms.len() - index, maximum);
        let found = match term_matches(db, ranges, staged, role, term, budget, decoder) {
            Ok(found) => found,
            Err(error) if budget.interrupted_search(&error) => TermMatches {
                truncated: true,
                budget_cut: true,
                ..TermMatches::default()
            },
            Err(error) => return Err(error),
        };
        if found.budget_cut {
            unfinished.push(index);
        }
        matches.push(found);
    }
    for (position, index) in unfinished.iter().copied().enumerate() {
        budget.start_term(unfinished.len() - position, SEARCH_QUERY_SCAN_BUDGET);
        let retry = match term_matches(db, ranges, staged, role, &terms[index], budget, decoder) {
            Ok(found) => found,
            Err(error) if budget.interrupted_search(&error) => TermMatches {
                truncated: true,
                budget_cut: true,
                ..TermMatches::default()
            },
            Err(error) => return Err(error),
        };
        if !retry.budget_cut || retry.progress > matches[index].progress {
            matches[index] = retry;
        }
    }
    Ok(matches)
}

pub fn search_transcript_index_v1(
    db: &mut Connection,
    options: SearchIndexOptions<'_>,
) -> Result<SearchIndexResult, SearchError> {
    let budget = SearchScanBudget::new(
        Instant::now(),
        SEARCH_QUERY_SCAN_BUDGET,
        FIRST_PASS_LIMIT,
        || false,
    );
    let progress = budget.clone();
    db.progress_handler(1000, Some(move || progress.should_interrupt()))?;
    let result =
        search_transcript_index_with(db, options, &mut ChunkBodyDecoder::default(), &budget);
    db.progress_handler(0, None::<fn() -> bool>)?;
    result
}

pub(crate) fn search_transcript_index_with(
    db: &Connection,
    options: SearchIndexOptions<'_>,
    decoder: &mut ChunkBodyDecoder,
    budget: &SearchScanBudget,
) -> Result<SearchIndexResult, SearchError> {
    let maximum_snippets = CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u64;
    let snippet_limit = clamp(
        options.snippet_limit,
        garcon_contract::chat_search::CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT as u64,
        maximum_snippets,
    ) as usize;
    if options.mode == ChatSearchResultMode::Prefix {
        if options.offset.is_some_and(|value| value.0 != 0.0) {
            return Err(SearchError::PrefixOffset);
        }
        if snippet_limit != 1 {
            return Err(SearchError::PrefixSnippetLimit);
        }
    }
    let allowed = prepare_allowed(options.allowed_chats)?;
    let terms = compile_structured_terms(options.query)?;
    let maximum_limit = if options.mode == ChatSearchResultMode::Prefix {
        CHAT_SEARCH_MAX_PREFIX_SIZE
    } else {
        CHAT_SEARCH_MAX_PAGE_SIZE
    };
    let limit = clamp(options.limit, CHAT_SEARCH_DEFAULT_PAGE_SIZE, maximum_limit);
    let offset = options
        .offset
        .map(|value| value.0)
        .filter(|&value| is_safe_integer(value))
        .map_or(0, |value| (value as u64).min(CHAT_SEARCH_MAX_OFFSET));
    let mut page = ChatSearchPage {
        offset,
        limit,
        total: 0,
        has_more: false,
        next_offset: None,
    };
    budget.preliminary();
    if budget.should_interrupt() {
        if budget.cut_by_budget() {
            return Err(SearchError::Timeout);
        }
        return Err(interrupted().into());
    }
    if let Err(error) = stage_allowed(db, &allowed) {
        if budget.interrupted_search(&error) {
            return Err(SearchError::Timeout);
        }
        return Err(error);
    }
    let snapshot = match db.unchecked_transaction() {
        Ok(snapshot) => snapshot,
        Err(error) if budget.interrupted_by_budget(&error) => {
            return Err(SearchError::Timeout);
        }
        Err(error) => return Err(error.into()),
    };
    let mut index = match index_status(&snapshot, allowed.len() as u64) {
        Ok(status) => status,
        Err(error) if budget.interrupted_search(&error) => {
            return Err(SearchError::Timeout);
        }
        Err(error) => return Err(error),
    };
    if allowed.is_empty() || terms.is_empty() {
        snapshot.commit()?;
        return Ok(SearchIndexResult {
            mode: options.mode,
            snippet_limit,
            results: Vec::new(),
            page,
            index,
        });
    }

    budget.stage();
    let ranges = match candidate_ranges(&snapshot, allowed.len()) {
        Ok(ranges) => ranges,
        Err(error) if budget.interrupted_by_budget(&error) => {
            vec![(i64::MIN, i64::MAX)]
        }
        Err(error) => return Err(error.into()),
    };
    let role = options
        .role
        .and_then(|role| crate::schema::role_code(&role.into()));
    let covered = match crate::schema::has_role_index(&snapshot) {
        Ok(covered) => role.is_some() && covered,
        Err(error) if budget.interrupted_by_budget(&error) => false,
        Err(error) => return Err(error.into()),
    };
    let eligible = covered
        || allowed.len() <= MAX_SCOPED_CHATS
            && ranges.iter().any(|(start, end)| {
                end.saturating_sub(*start) >= SEARCH_QUERY_MATCH_ROW_LIMIT as i64
            });
    let mut staged = false;
    if eligible {
        match has_enough_hits_to_stage(&snapshot, &ranges, &terms) {
            Ok(true) => {
                staged = match stage_chunks(&snapshot, role.filter(|_| covered), budget) {
                    Ok(staged) => staged,
                    Err(error) if budget.interrupted_by_budget(&error) => false,
                    Err(error) => return Err(error.into()),
                };
            }
            Ok(false) => {}
            Err(error) if budget.interrupted_by_budget(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let matches = scan_terms(
        &snapshot,
        &ranges,
        staged,
        role.filter(|_| !staged || !covered),
        &terms,
        budget,
        decoder,
    )?;
    budget.hydrate();
    if staged {
        snapshot.execute("DELETE FROM temp.search_scoped_chunks", [])?;
    }
    let ordered = coverage(&matches, &allowed, options.order);
    page.total = ordered.len() as u64;
    let start = (offset.min(page.total)) as usize;
    let end = ((offset + limit).min(page.total)) as usize;
    let next = offset + (end - start) as u64;
    page.has_more = next < page.total;
    page.next_offset = page.has_more.then_some(next);
    index.results_truncated = matches.iter().any(|matches| matches.truncated);
    let (results, hydration_truncated) = hydrate(
        &snapshot,
        &ordered[start..end],
        &terms,
        &matches,
        snippet_limit,
        budget,
        decoder,
    )?;
    index.results_truncated |= hydration_truncated;
    snapshot.commit()?;
    Ok(SearchIndexResult {
        mode: options.mode,
        snippet_limit,
        results,
        page,
        index,
    })
}

#[cfg(test)]
mod tests;
