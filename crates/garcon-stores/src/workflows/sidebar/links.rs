use std::collections::{HashMap, HashSet};

use garcon_contract::workflows::WorkflowRunOrigin;
use rusqlite::{Connection, params};
use tokio_util::sync::CancellationToken;

use super::super::{
    errors::{FaultResult, limit_reached},
    records::{RunAttention, RunStatus, SidebarLink, SidebarRun},
};
use super::check_cancelled;

const MAX_LINKS_PER_RUN: usize = 32;
const MAX_TOTAL_LINKS: usize = 1024;
const LINK_BATCH_ROWS: usize = 256;
const MAX_SIDEBAR_BYTES: usize = 2 * 1024 * 1024;
const SNAPSHOT_ENVELOPE_BYTES: usize = 512;
const RUN_FIXED_BYTES: usize = 169;
const STATUS_BYTES: usize = 32;
const ATTENTION_FIXED_BYTES: usize = 70;
const LINK_FIXED_BYTES: usize = 53;
const ACTIVE_LINK_BYTES: usize = r#","active":true"#.len();
const ORIGIN_MANUAL_BYTES: usize = 17;
const ORIGIN_SCHEDULE_FIXED_BYTES: usize = 44;
const BOOLEAN_BYTES: usize = 5;
const EMPTY_LINKS_BYTES: usize = 2;

macro_rules! link_batch {
    ($page:literal) => {
        concat!(
            "SELECT a.sequence, a.operation_id, a.number,
               CASE WHEN a.chat_confirmed=1 AND a.chat_id IS NOT NULL AND a.executor_id IS NOT NULL
                 AND o.kind IN ('agent','start-agent','shell','fork','resume_agent')
                 THEN a.chat_id END,
               a.status='claimed' OR (a.receipt_json IS NOT NULL AND EXISTS(
                 SELECT 1 FROM turn_evidence t WHERE t.chat_id=a.chat_id
                   AND t.turn_id=a.accepted_turn AND t.outcome IS NULL AND t.detached=0))
             FROM workflow_attempts a
             LEFT JOIN workflow_operations o ON o.run_id=a.run_id AND o.id=a.operation_id
             WHERE a.run_id=?1 ",
            $page
        )
    };
}

const FIRST_LINK_BATCH_SQL: &str = link_batch!("ORDER BY a.sequence DESC LIMIT ?2");
const OLDER_LINK_BATCH_SQL: &str =
    link_batch!("AND a.sequence < ?2 ORDER BY a.sequence DESC LIMIT ?3");

pub(crate) fn unresolved_attempts(db: &Connection, run_id: &str) -> FaultResult<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM workflow_attempts INDEXED BY workflow_attempts_claimed
         WHERE run_id=?1 AND status='claimed'
         UNION ALL SELECT 1 FROM workflow_attempts INDEXED BY workflow_attempts_unknown
         WHERE run_id=?1 AND status='unknown' AND late_outcome_json IS NULL
         UNION ALL SELECT 1 FROM turn_evidence t INDEXED BY unresolved_turns
         CROSS JOIN workflow_attempts a INDEXED BY turn_subscribers
         WHERE t.uncertain=1 AND a.chat_id=t.chat_id AND a.accepted_turn=t.turn_id AND a.run_id=?1",
        )?
        .exists([run_id])?)
}

struct LinkRow {
    sequence: i64,
    operation_id: String,
    attempt: u32,
    chat_id: Option<String>,
    active: bool,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct RunLinkCandidates {
    pub(crate) links: Vec<SidebarLink>,
    #[serde(skip)]
    pub(crate) has_unresolved_attempts: bool,
    pub(crate) has_more: bool,
}

pub(crate) fn reserve_link_bytes(runs: &[SidebarRun]) -> FaultResult<usize> {
    let mut reserved_bytes = SNAPSHOT_ENVELOPE_BYTES;
    for run in runs.iter() {
        reserved_bytes = reserved_bytes.saturating_add(summary_bound(run));
    }
    if reserved_bytes > MAX_SIDEBAR_BYTES {
        return Err(limit_reached(
            "The workflow sidebar snapshot exceeds its encoded size budget.",
        ));
    }
    Ok(MAX_SIDEBAR_BYTES - reserved_bytes)
}

pub(crate) fn collect_run_links(
    db: &Connection,
    signal: &CancellationToken,
    run_id: &str,
) -> FaultResult<RunLinkCandidates> {
    let LinkWindow {
        mut links,
        has_more,
        older_active,
    } = collect_window(db, signal, run_id, |_| true)?;
    if !older_active.is_empty() && links.iter().any(|link| !link.active) {
        let older = collect_window(db, signal, run_id, |id| older_active.contains(id))?;
        links.extend(older.links);
        links.retain(keep_active_and_newest(&links, MAX_LINKS_PER_RUN));
        links.truncate(MAX_LINKS_PER_RUN);
    }
    Ok(RunLinkCandidates {
        links,
        has_more,
        has_unresolved_attempts: unresolved_attempts(db, run_id)?,
    })
}

struct LinkWindow {
    links: Vec<SidebarLink>,
    has_more: bool,
    older_active: HashSet<String>,
}

fn collect_window(
    db: &Connection,
    signal: &CancellationToken,
    run_id: &str,
    include: impl Fn(&str) -> bool,
) -> FaultResult<LinkWindow> {
    let mut has_more = false;
    let mut older_active = HashSet::new();
    let mut links: Vec<SidebarLink> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut before = None;
    loop {
        check_cancelled(signal)?;
        let batch = fetch_batch(db, run_id, before)?;
        let full = batch.len() == LINK_BATCH_ROWS;
        for row in batch.iter() {
            let Some(chat_id) = row.chat_id.as_deref() else {
                continue;
            };
            if !include(chat_id) {
                continue;
            }
            match index.get(chat_id).copied() {
                Some(position) => {
                    let link = &mut links[position];
                    link.active |= row.active;
                    link.attempt_count = link.attempt_count.saturating_add(1);
                }
                None if links.len() < MAX_LINKS_PER_RUN => {
                    let position = links.len();
                    let chat_id = chat_id.to_owned();
                    links.push(SidebarLink {
                        operation_id: row.operation_id.clone(),
                        attempt: row.attempt,
                        chat_id: chat_id.clone(),
                        attempt_count: 1,
                        active: row.active,
                    });
                    index.insert(chat_id, position);
                }
                None => {
                    has_more = true;
                    if row.active && older_active.len() < MAX_LINKS_PER_RUN {
                        older_active.insert(chat_id.to_owned());
                    }
                }
            }
        }
        if let Some(last) = batch.last() {
            before = Some(last.sequence);
        }
        check_cancelled(signal)?;
        if !full {
            break;
        }
    }
    Ok(LinkWindow {
        links,
        has_more,
        older_active,
    })
}

fn keep_active_and_newest(
    links: &[SidebarLink],
    limit: usize,
) -> impl FnMut(&SidebarLink) -> bool + use<> {
    let mut settled = limit.saturating_sub(links.iter().filter(|link| link.active).count());
    move |link| {
        if link.active {
            return true;
        }
        if settled == 0 {
            return false;
        }
        settled -= 1;
        true
    }
}

fn fetch_batch(db: &Connection, run_id: &str, before: Option<i64>) -> FaultResult<Vec<LinkRow>> {
    let rows = match before {
        None => {
            let mut statement = db.prepare_cached(FIRST_LINK_BATCH_SQL)?;
            let rows = statement.query_map(params![run_id, LINK_BATCH_ROWS as i64], link_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        Some(before) => {
            let mut statement = db.prepare_cached(OLDER_LINK_BATCH_SQL)?;
            let rows =
                statement.query_map(params![run_id, before, LINK_BATCH_ROWS as i64], link_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    Ok(rows)
}

fn link_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LinkRow> {
    Ok(LinkRow {
        sequence: row.get(0)?,
        operation_id: row.get(1)?,
        attempt: row.get(2)?,
        chat_id: row.get(3)?,
        active: row.get(4)?,
    })
}

pub(crate) fn admit_links(
    runs: &[SidebarRun],
    candidates: &[&RunLinkCandidates],
    remaining_bytes: &mut usize,
) -> Vec<usize> {
    let mut admitted = vec![0usize; runs.len()];
    let mut priority: Vec<_> = candidates
        .iter()
        .map(|candidate| {
            candidate
                .links
                .iter()
                .filter(|link| link.active)
                .chain(candidate.links.iter().filter(|link| !link.active))
        })
        .collect();
    let mut total = 0usize;
    loop {
        let mut progressed = false;
        for live in [true, false] {
            for (index, run) in runs.iter().enumerate() {
                if total >= MAX_TOTAL_LINKS {
                    return admitted;
                }
                if is_live(run.status) != live {
                    continue;
                }
                let Some(link) = priority[index].next() else {
                    continue;
                };
                let count = admitted[index];
                let extra = link_bytes(link).saturating_add(usize::from(count > 0));
                if extra > *remaining_bytes {
                    return admitted;
                }
                *remaining_bytes -= extra;
                admitted[index] = count + 1;
                total += 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    admitted
}

pub(crate) fn apply_admitted(
    run: &mut SidebarRun,
    candidates: &RunLinkCandidates,
    admitted: usize,
) {
    let truncated = candidates.has_more || admitted < candidates.links.len();
    let mut keep = keep_active_and_newest(&candidates.links, admitted);
    run.links = candidates
        .links
        .iter()
        .filter(|link| keep(link))
        .take(admitted)
        .cloned()
        .collect();
    run.links_truncated = truncated;
}

fn is_live(status: RunStatus) -> bool {
    matches!(status, RunStatus::Active | RunStatus::Blocked)
}

fn summary_bound(run: &SidebarRun) -> usize {
    let mut bytes = RUN_FIXED_BYTES;
    bytes = bytes.saturating_add(quoted_bytes(&run.run_id));
    bytes = bytes.saturating_add(quoted_bytes(&run.name));
    bytes = bytes.saturating_add(STATUS_BYTES);
    bytes = bytes.saturating_add(origin_bound(&run.origin));
    if let Some(definition_id) = &run.definition_id {
        bytes = bytes.saturating_add(quoted_bytes(definition_id));
    }
    bytes = bytes.saturating_add(quoted_bytes(&run.updated_at));
    bytes = bytes.saturating_add(decimal_digits(run.journal_version));
    bytes = bytes.saturating_add(attention_bound(&run.attention));
    bytes = bytes.saturating_add(BOOLEAN_BYTES);
    bytes = bytes.saturating_add(EMPTY_LINKS_BYTES);
    bytes.saturating_add(BOOLEAN_BYTES)
}

fn origin_bound(origin: &WorkflowRunOrigin) -> usize {
    match origin {
        WorkflowRunOrigin::Manual => ORIGIN_MANUAL_BYTES,
        WorkflowRunOrigin::Schedule {
            schedule_id,
            slot_utc,
        } => ORIGIN_SCHEDULE_FIXED_BYTES
            .saturating_add(quoted_bytes(schedule_id))
            .saturating_add(quoted_bytes(slot_utc)),
    }
}

fn attention_bound(attention: &RunAttention) -> usize {
    [
        attention.running,
        attention.awaiting_decision,
        attention.failed,
        attention.unknown,
        attention.budget_limited,
    ]
    .into_iter()
    .fold(ATTENTION_FIXED_BYTES, |total, count| {
        total.saturating_add(decimal_digits(u64::from(count)))
    })
}

fn link_bytes(link: &SidebarLink) -> usize {
    LINK_FIXED_BYTES
        .saturating_add(if link.active { ACTIVE_LINK_BYTES } else { 0 })
        .saturating_add(quoted_bytes(&link.operation_id))
        .saturating_add(decimal_digits(u64::from(link.attempt)))
        .saturating_add(quoted_bytes(&link.chat_id))
        .saturating_add(decimal_digits(u64::from(link.attempt_count)))
}

fn quoted_bytes(value: &str) -> usize {
    escaped_bytes(value).saturating_add(2)
}

fn escaped_bytes(value: &str) -> usize {
    value.chars().fold(0usize, |total, character| {
        let bytes = match character {
            '"' | '\\' => 2,
            character if (character as u32) < 0x20 => 6,
            character => character.len_utf8(),
        };
        total.saturating_add(bytes)
    })
}

fn decimal_digits(value: u64) -> usize {
    value
        .checked_ilog10()
        .map_or(1, |digits| digits as usize + 1)
}

#[cfg(test)]
mod tests;
