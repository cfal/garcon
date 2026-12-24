pub(super) mod attention;
pub(crate) mod links;
#[cfg(test)]
mod tests;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
};

use rusqlite::{Connection, OptionalExtension, Row};
use tokio_util::sync::CancellationToken;

use super::{
    errors::{FaultResult, cancelled},
    records::{RunSummary, SidebarRun, SidebarSnapshot},
    store::{json_column, uint},
};

#[derive(Default)]
pub(crate) struct SidebarCache {
    revision: Option<u64>,
    entries: BTreeMap<HistoryPosition, CachedRun>,
    positions: HashMap<String, String>,
    dirty: BTreeSet<String>,
    complete: bool,
    projected: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct HistoryPosition {
    updated_at: Reverse<String>,
    run_id: String,
}

impl HistoryPosition {
    fn new(updated_at: &str, run_id: &str) -> Self {
        Self {
            updated_at: Reverse(updated_at.to_owned()),
            run_id: run_id.to_owned(),
        }
    }
}

struct CachedRun {
    run: SidebarRun,
    links: links::RunLinkCandidates,
}

impl CachedRun {
    fn position(&self) -> HistoryPosition {
        HistoryPosition::new(&self.run.updated_at, &self.run.run_id)
    }
}

impl SidebarCache {
    pub(crate) fn commit(&mut self, revision: u64, change: super::store::SidebarChange) {
        use super::store::SidebarChange;

        self.projected = false;
        let continuous = self
            .revision
            .is_some_and(|current| current.checked_add(1) == Some(revision));
        match change {
            SidebarChange::Unchanged if continuous && self.complete => {}
            SidebarChange::Run(run_id) if continuous && self.complete => {
                self.dirty.insert(run_id);
            }
            _ => {
                self.complete = false;
                self.dirty.clear();
                self.entries.clear();
                self.positions.clear();
            }
        }
        self.revision = Some(revision);
    }

    pub(crate) fn update_summary(&mut self, summary: &RunSummary) {
        self.projected = false;
        if !self.complete || self.dirty.contains(&summary.id) {
            return;
        }
        let Some(mut entry) = self.remove_run(&summary.id) else {
            self.complete = false;
            return;
        };
        let unresolved = entry.run.has_unresolved_attempts;
        entry.run = sidebar_run(summary.clone());
        entry.run.has_unresolved_attempts = unresolved;
        self.insert_run(entry);
    }

    fn remove_run(&mut self, run_id: &str) -> Option<CachedRun> {
        self.projected = false;
        let updated_at = self.positions.remove(run_id)?;
        self.entries
            .remove(&HistoryPosition::new(&updated_at, run_id))
    }

    fn insert_run(&mut self, entry: CachedRun) {
        self.projected = false;
        let position = entry.position();
        self.positions
            .insert(position.run_id.clone(), position.updated_at.0.clone());
        self.entries.insert(position, entry);
    }
}

const SUMMARIES_SQL: &str =
    "SELECT summary_json,links_json,unresolved,id,updated_at FROM workflow_runs
    ORDER BY updated_at DESC,id ASC";
const TARGETED_SUMMARY_SQL: &str =
    "SELECT summary_json,links_json,unresolved,id,updated_at FROM workflow_runs WHERE id=?";

pub(crate) fn summaries(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
) -> FaultResult<SidebarSnapshot> {
    let outcome = summaries_inner(db, signal, cache);
    if outcome.is_err() {
        cache.projected = false;
    }
    outcome
}

fn summaries_inner(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
) -> FaultResult<SidebarSnapshot> {
    check_cancelled(signal)?;
    let revision = meta_revision(db)?;
    check_cancelled(signal)?;
    if cache.complete && cache.revision == Some(revision) {
        if cache.dirty.is_empty() {
            return project_entries(signal, revision, cache);
        }
        return refresh_dirty(db, signal, cache, revision);
    }
    rebuild(db, signal, cache, revision)
}

fn rebuild(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
    revision: u64,
) -> FaultResult<SidebarSnapshot> {
    let mut rebuilt = SidebarCache {
        revision: Some(revision),
        complete: true,
        ..SidebarCache::default()
    };
    let mut statement = db.prepare_cached(SUMMARIES_SQL)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        check_cancelled(signal)?;
        rebuilt.insert_run(read_cached_run(row)?);
    }
    check_cancelled(signal)?;
    let snapshot = project_entries(signal, revision, &mut rebuilt)?;
    *cache = rebuilt;
    Ok(snapshot)
}

fn refresh_dirty(
    db: &Connection,
    signal: &CancellationToken,
    cache: &mut SidebarCache,
    revision: u64,
) -> FaultResult<SidebarSnapshot> {
    let dirty: Vec<String> = cache.dirty.iter().cloned().collect();
    let mut pending = Vec::new();
    let mut statement = db.prepare_cached(TARGETED_SUMMARY_SQL)?;
    for run_id in &dirty {
        check_cancelled(signal)?;
        if let Some(entry) = statement.query_row([run_id], read_cached_run).optional()? {
            pending.push(entry);
        }
        check_cancelled(signal)?;
    }
    check_cancelled(signal)?;
    for run_id in &dirty {
        drop(cache.remove_run(run_id));
    }
    for entry in pending {
        cache.insert_run(entry);
    }
    cache.dirty.clear();
    project_entries(signal, revision, cache)
}

fn project_entries(
    signal: &CancellationToken,
    revision: u64,
    cache: &mut SidebarCache,
) -> FaultResult<SidebarSnapshot> {
    if cache.projected {
        return clone_projection(signal, revision, cache);
    }
    check_cancelled(signal)?;
    let mut runs = Vec::new();
    let mut candidates = Vec::new();
    for entry in cache.entries.values() {
        runs.push(entry.run.clone());
        candidates.push(&entry.links);
    }
    let mut remaining_bytes = links::link_byte_budget();
    let admitted = links::admit_links(&runs, &candidates, &mut remaining_bytes);
    check_cancelled(signal)?;
    for (index, run) in runs.iter_mut().enumerate() {
        links::apply_admitted(run, candidates[index], admitted[index]);
        check_cancelled(signal)?;
    }
    drop(candidates);
    for (entry, run) in cache.entries.values_mut().zip(&runs) {
        entry.run.links.clone_from(&run.links);
        entry.run.links_truncated = run.links_truncated;
        check_cancelled(signal)?;
    }
    cache.projected = true;
    Ok(SidebarSnapshot {
        revision,
        runs,
        has_more_terminal: false,
    })
}

fn clone_projection(
    signal: &CancellationToken,
    revision: u64,
    cache: &SidebarCache,
) -> FaultResult<SidebarSnapshot> {
    check_cancelled(signal)?;
    let mut runs = Vec::with_capacity(cache.entries.len());
    for entry in cache.entries.values() {
        runs.push(entry.run.clone());
        check_cancelled(signal)?;
    }
    Ok(SidebarSnapshot {
        revision,
        runs,
        has_more_terminal: false,
    })
}

fn read_cached_run(row: &Row<'_>) -> rusqlite::Result<CachedRun> {
    let mut run = sidebar_run(json_column(row, 0)?);
    let mut links: links::RunLinkCandidates = json_column(row, 1)?;
    links.has_unresolved_attempts = row.get(2)?;
    run.has_unresolved_attempts = links.has_unresolved_attempts;
    Ok(CachedRun { run, links })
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

fn sidebar_run(summary: RunSummary) -> SidebarRun {
    SidebarRun {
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
    }
}
