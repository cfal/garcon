use garcon_contract::workflows::WorkflowRunOrigin;
use rusqlite::{Connection, params};
use tokio_util::sync::CancellationToken;

use super::super::{
    errors::{FaultResult, limit_reached},
    records::{RunAttention, RunStatus, SidebarLink, SidebarRun},
};
use super::check_cancelled;

const MAX_LINKS_PER_RUN: i64 = 32;
const MAX_TOTAL_LINKS: usize = 1024;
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

const RUN_LINKS_SQL: &str = "WITH launches AS NOT MATERIALIZED (
    SELECT id FROM workflow_operations WHERE run_id=?1
      AND kind IN ('agent','start-agent','shell','fork','resume_agent')
), recent AS (
    SELECT chat_id FROM confirmed_links INDEXED BY confirmed_recent WHERE run_id=?1
    ORDER BY newest DESC LIMIT (?2 + 1)
), active AS MATERIALIZED (
    SELECT a.chat_id FROM workflow_attempts a INDEXED BY workflow_attempts_claimed
    CROSS JOIN launches o ON o.id=a.operation_id
    WHERE a.run_id=?1 AND a.status='claimed' AND a.chat_confirmed=1 AND a.chat_id IS NOT NULL
    UNION
    SELECT a.chat_id FROM turn_evidence t INDEXED BY unresolved_turns
    CROSS JOIN workflow_attempts a INDEXED BY turn_subscribers
    CROSS JOIN launches o ON o.id=a.operation_id
    WHERE t.outcome IS NULL AND t.detached=0 AND t.chat_id=a.chat_id AND t.turn_id=a.accepted_turn
      AND a.run_id=?1 AND a.chat_confirmed=1 AND a.receipt_json IS NOT NULL
), candidates AS (
    SELECT chat_id FROM recent UNION SELECT chat_id FROM active
), ranked AS (
    SELECT l.chat_id, l.newest, l.attempt_count,
           l.chat_id IN (SELECT chat_id FROM active) AS running,
           count(*) OVER () > ?2 AS truncated
    FROM candidates c CROSS JOIN confirmed_links l
    WHERE l.run_id=?1 AND l.chat_id=c.chat_id
    ORDER BY running DESC, l.newest DESC LIMIT ?2
)
SELECT a.sequence, a.operation_id, a.number, r.chat_id, r.running, r.attempt_count, r.truncated
FROM ranked r CROSS JOIN workflow_attempts a ON a.sequence=r.newest
ORDER BY r.newest DESC";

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
    check_cancelled(signal)?;
    let mut statement = db.prepare_cached(RUN_LINKS_SQL)?;
    let mut rows = statement.query(params![run_id, MAX_LINKS_PER_RUN])?;
    let mut links = Vec::new();
    let mut has_more = false;
    while let Some(row) = rows.next()? {
        check_cancelled(signal)?;
        links.push(SidebarLink {
            operation_id: row.get(1)?,
            attempt: row.get(2)?,
            chat_id: row.get(3)?,
            active: row.get(4)?,
            attempt_count: row.get(5)?,
        });
        has_more = row.get(6)?;
    }
    check_cancelled(signal)?;
    Ok(RunLinkCandidates {
        links,
        has_more,
        has_unresolved_attempts: unresolved_attempts(db, run_id)?,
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
