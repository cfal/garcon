pub(super) mod attention;
pub(crate) mod links;
#[cfg(test)]
mod tests;

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use rusqlite::{Connection, Row};
use tokio_util::sync::CancellationToken;

use super::{
    errors::{FaultResult, cancelled},
    limits::MAX_LIVE_RUNS,
    records::{RunAttention, SidebarRun, SidebarSnapshot},
    store::{json_column, rows, uint},
};

const HISTORY_PAGE_SIZE: usize = 256;
const MAX_CACHED_RUNS: usize = MAX_LIVE_RUNS as usize + HISTORY_PAGE_SIZE;

const LIVE_RUNS_SQL: &str = "SELECT summary_json FROM workflow_runs INDEXED BY workflow_runs_live
WHERE status IN ('active','blocked') AND archived=0 ORDER BY updated_at DESC,id ASC";
const TERMINAL_RUNS_SQL: &str = "SELECT summary_json FROM workflow_runs INDEXED BY workflow_runs_sidebar_terminal
WHERE archived=0 AND status IN ('completed','failed','stopped','abandoned') ORDER BY updated_at DESC,id ASC";

#[derive(Default)]
pub(crate) struct SidebarCache {
    revision: Option<u64>,
    entries: HashMap<String, CachedRun>,
    next: Option<HistoryPosition>,
}

struct HistoryPosition {
    offset: usize,
    updated_at: String,
    id: String,
}

struct CachedRun {
    attention: RunAttention,
    links: links::RunLinkCandidates,
}

impl SidebarCache {
    pub(crate) fn commit(&mut self, revision: u64, change: super::store::SidebarChange) {
        use super::store::SidebarChange;

        self.next = None;
        let continuous = self
            .revision
            .is_some_and(|current| current.checked_add(1) == Some(revision));
        match change {
            SidebarChange::Unchanged if continuous => {}
            SidebarChange::Run(run_id) if continuous => {
                self.entries.remove(&run_id);
            }
            _ => self.entries.clear(),
        }
        self.revision = Some(revision);
    }
}

pub(crate) fn cached_sidebar_runs(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
) -> FaultResult<SidebarSnapshot> {
    check_cancelled(signal)?;
    let live = rows(db, LIVE_RUNS_SQL, [], read_sidebar_run)?;
    let terminal = rows(db, TERMINAL_RUNS_SQL, [], read_sidebar_run)?;
    snapshot(db, signal, cache, merge_runs(live, terminal))
}

const HISTORY_SQL: &str = "SELECT summary_json FROM workflow_runs
    ORDER BY updated_at DESC,id ASC LIMIT ? OFFSET ?";
const CONTINUE_SQL: &str = "SELECT summary_json,updated_at,id FROM workflow_runs
    WHERE updated_at=?1 AND id>?2
    UNION ALL SELECT summary_json,updated_at,id FROM workflow_runs WHERE updated_at<?1
    ORDER BY updated_at DESC,id ASC LIMIT ?3";

pub(crate) fn history_page(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
    offset: usize,
) -> FaultResult<SidebarSnapshot> {
    check_cancelled(signal)?;
    let limit = HISTORY_PAGE_SIZE as i64 + 1;
    let mut runs = match &cache.next {
        Some(next) if next.offset == offset && cache.revision == Some(meta_revision(db)?) => rows(
            db,
            CONTINUE_SQL,
            rusqlite::params![next.updated_at, next.id, limit],
            read_sidebar_run,
        )?,
        _ => {
            let start = i64::try_from(offset)
                .map_err(|_| super::errors::invalid("Invalid sidebar offset."))?;
            rows(db, HISTORY_SQL, [limit, start], read_sidebar_run)?
        }
    };
    let more = runs.len() > HISTORY_PAGE_SIZE;
    runs.truncate(HISTORY_PAGE_SIZE);
    let mut page = snapshot(db, signal, cache, runs)?;
    page.has_more_terminal = more;
    cache.next = page
        .runs
        .last()
        .filter(|_| more)
        .map(|last| HistoryPosition {
            offset: offset + page.runs.len(),
            updated_at: last.updated_at.clone(),
            id: last.run_id.clone(),
        });
    Ok(page)
}

fn snapshot(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
    mut runs: Vec<SidebarRun>,
) -> FaultResult<SidebarSnapshot> {
    check_cancelled(signal)?;
    let revision = meta_revision(db)?;
    let cache_current = cache.revision == Some(revision);
    let count = runs.len();
    let mut reused = Vec::with_capacity(count);
    let mut cached = Vec::with_capacity(count);
    for run in &mut runs {
        check_cancelled(signal)?;
        let entry = cache.entries.get(&run.run_id).filter(|_| cache_current);
        run.attention = match entry {
            Some(entry) => entry.attention,
            None => run.attention,
        };
        reused.push(entry.is_some());
        cached.push(entry);
    }
    check_cancelled(signal)?;
    let mut remaining_bytes = links::reserve_link_bytes(&runs)?;
    let mut fresh_links: Vec<links::RunLinkCandidates> = (0..count)
        .map(|_| links::RunLinkCandidates::default())
        .collect();
    for (index, run) in runs.iter().enumerate() {
        check_cancelled(signal)?;
        if !reused[index] {
            fresh_links[index] = db
                .prepare_cached("SELECT links_json FROM workflow_runs WHERE id=?")?
                .query_row([&run.run_id], |row| json_column(row, 0))?;
        }
    }
    check_cancelled(signal)?;
    let candidates: Vec<&links::RunLinkCandidates> = cached
        .iter()
        .enumerate()
        .map(|(index, entry)| match entry {
            Some(entry) => &entry.links,
            None => &fresh_links[index],
        })
        .collect();
    let admitted = links::admit_links(&runs, &candidates, &mut remaining_bytes);
    check_cancelled(signal)?;
    for (index, run) in runs.iter_mut().enumerate() {
        run.has_unresolved_attempts = candidates[index].has_unresolved_attempts;
        links::apply_admitted(run, candidates[index], admitted[index]);
    }
    check_cancelled(signal)?;
    if !cache_current {
        cache.entries.clear();
    }
    let selected: HashSet<&str> = runs.iter().map(|run| run.run_id.as_str()).collect();
    cache
        .entries
        .retain(|run_id, _| selected.contains(run_id.as_str()));
    for (index, run) in runs.iter().enumerate() {
        if reused[index] {
            continue;
        }
        if cache.entries.len() >= MAX_CACHED_RUNS {
            break;
        }
        let links = std::mem::take(&mut fresh_links[index]);
        cache.entries.insert(
            run.run_id.clone(),
            CachedRun {
                attention: run.attention,
                links,
            },
        );
    }
    cache.revision = Some(revision);
    Ok(SidebarSnapshot {
        revision,
        runs,
        has_more_terminal: false,
    })
}

pub(super) fn check_cancelled(signal: &CancellationToken) -> FaultResult<()> {
    if signal.is_cancelled() {
        return Err(cancelled());
    }
    Ok(())
}

fn meta_revision(db: &Connection) -> FaultResult<u64> {
    Ok(db
        .prepare_cached("SELECT revision FROM workflow_meta WHERE singleton = 1")?
        .query_row([], |row| uint(row, 0))?)
}

fn read_sidebar_run(row: &Row<'_>) -> rusqlite::Result<SidebarRun> {
    let summary: super::records::RunSummary = json_column(row, 0)?;
    Ok(SidebarRun {
        is_archived: summary.archived_at.is_some(),
        run_id: summary.id,
        name: summary.name,
        status: summary.status,
        origin: summary.origin,
        definition_id: summary.definition_id,
        updated_at: summary.updated_at,
        journal_version: summary.journal_version,
        attention: summary.attention,
        has_unresolved_attempts: false,
        links: Vec::new(),
        links_truncated: false,
    })
}

fn merge_runs(live: Vec<SidebarRun>, terminal: Vec<SidebarRun>) -> Vec<SidebarRun> {
    let mut merged = Vec::with_capacity(live.len() + terminal.len());
    let mut live = live.into_iter().peekable();
    let mut terminal = terminal.into_iter().peekable();
    loop {
        let take_live = match (live.peek(), terminal.peek()) {
            (Some(a), Some(b)) => sidebar_precedes(a, b),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let next = if take_live {
            live.next()
        } else {
            terminal.next()
        };
        if let Some(run) = next {
            merged.push(run);
        }
    }
    merged
}

fn sidebar_precedes(a: &SidebarRun, b: &SidebarRun) -> bool {
    match a.updated_at.cmp(&b.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => a.run_id < b.run_id,
    }
}
