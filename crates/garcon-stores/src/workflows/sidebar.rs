mod attention;
mod links;
#[cfg(test)]
mod tests;

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use garcon_contract::workflows::WorkflowRunOrigin;
use rusqlite::{Connection, Row};
use tokio_util::sync::CancellationToken;

use super::{
    codes::read_run_status,
    errors::{FaultResult, cancelled},
    limits::MAX_LIVE_RUNS,
    records::{RunAttention, SidebarRun, SidebarSnapshot},
    store::{optional_json_column, rows, uint},
};

pub(super) const TERMINAL_SIDEBAR_LIMIT: usize = 50;

const MAX_CACHED_RUNS: usize = MAX_LIVE_RUNS as usize + TERMINAL_SIDEBAR_LIMIT;

pub(super) const LIVE_RUNS_SQL: &str = "SELECT id, name, status, definition_id, updated_at,
       journal_version, origin_json
     FROM workflow_runs INDEXED BY workflow_runs_live
     WHERE status IN ('active','blocked') AND archived = 0
     ORDER BY updated_at DESC, id ASC";

pub(super) const TERMINAL_RUNS_SQL: &str = "SELECT id, name, status, definition_id, updated_at,
       journal_version, origin_json
     FROM workflow_runs INDEXED BY workflow_runs_sidebar_terminal
     WHERE archived = 0 AND status IN ('completed','failed','stopped','abandoned')
     ORDER BY updated_at DESC, id ASC
     LIMIT ?";

#[derive(Default)]
pub(crate) struct SidebarCache {
    revision: Option<u64>,
    entries: HashMap<String, CachedRun>,
}

struct CachedRun {
    attention: RunAttention,
    claimed: bool,
    unknown: bool,
    links: links::RunLinkCandidates,
}

impl SidebarCache {
    pub(crate) fn commit(&mut self, revision: u64, dirty_run: Option<&str>) {
        let continuous = self
            .revision
            .is_some_and(|current| current.checked_add(1) == Some(revision));
        if !continuous {
            self.entries.clear();
        } else if let Some(run_id) = dirty_run {
            self.entries.remove(run_id);
        } else {
            self.entries.clear();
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
    let (revision, mut runs, has_more_terminal) = select_runs(db)?;
    let cache_current = cache.revision == Some(revision);
    let count = runs.len();
    let mut attentions = Vec::with_capacity(count);
    let mut claimed = Vec::with_capacity(count);
    let mut unknown = Vec::with_capacity(count);
    let mut reused = Vec::with_capacity(count);
    let mut cached = Vec::with_capacity(count);
    let mut unknown_positions = HashMap::new();
    for (index, run) in runs.iter().enumerate() {
        check_cancelled(signal)?;
        if cache_current && let Some(entry) = cache.entries.get(&run.run_id) {
            attentions.push(entry.attention);
            claimed.push(entry.claimed);
            unknown.push(entry.unknown);
            reused.push(true);
            cached.push(Some(entry));
            continue;
        }
        let attention = attention::run_attention(db, &run.run_id)?;
        let is_claimed = attention::has_claimed_attempt(db, &run.run_id)?;
        attentions.push(attention);
        claimed.push(is_claimed);
        unknown.push(false);
        reused.push(false);
        cached.push(None);
        if !is_claimed {
            unknown_positions.insert(run.run_id.clone(), index);
        }
    }
    if !unknown_positions.is_empty() {
        attention::scan_unknown_attempts(db, signal, &mut unknown_positions, |index| {
            unknown[index] = true;
        })?;
    }
    for (index, run) in runs.iter_mut().enumerate() {
        run.attention = attentions[index];
        run.has_unresolved_attempts = claimed[index] || unknown[index];
    }
    check_cancelled(signal)?;
    let mut remaining_bytes = links::reserve_link_bytes(&runs)?;
    let mut fresh_links: Vec<links::RunLinkCandidates> = (0..count)
        .map(|_| links::RunLinkCandidates::default())
        .collect();
    for (index, run) in runs.iter().enumerate() {
        check_cancelled(signal)?;
        if !reused[index] {
            fresh_links[index] = links::collect_run_links(db, signal, &run.run_id)?;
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
                attention: attentions[index],
                claimed: claimed[index],
                unknown: unknown[index],
                links,
            },
        );
    }
    cache.revision = Some(revision);
    Ok(SidebarSnapshot {
        revision,
        runs,
        has_more_terminal,
    })
}

fn select_runs(db: &Connection) -> FaultResult<(u64, Vec<SidebarRun>, bool)> {
    let revision = meta_revision(db)?;
    let live = rows(db, LIVE_RUNS_SQL, [], read_sidebar_run)?;
    let mut terminal = rows(
        db,
        TERMINAL_RUNS_SQL,
        [TERMINAL_SIDEBAR_LIMIT as i64 + 1],
        read_sidebar_run,
    )?;
    let has_more_terminal = terminal.len() > TERMINAL_SIDEBAR_LIMIT;
    if has_more_terminal {
        terminal.truncate(TERMINAL_SIDEBAR_LIMIT);
    }
    let runs = merge_runs(live, terminal);
    Ok((revision, runs, has_more_terminal))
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
    let origin: Option<WorkflowRunOrigin> = optional_json_column(row, 6)?;
    Ok(SidebarRun {
        run_id: row.get(0)?,
        name: row.get(1)?,
        status: read_run_status(row, 2)?,
        origin: origin.unwrap_or_default(),
        definition_id: row.get(3)?,
        updated_at: row.get(4)?,
        journal_version: uint(row, 5)?,
        attention: RunAttention::default(),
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
