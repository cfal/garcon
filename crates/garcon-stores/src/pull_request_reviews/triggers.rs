use std::collections::BTreeMap;

use garcon_contract::{
    gh::GhActorIdentity,
    pull_request_browser::PullRequestConnection,
    pull_request_reviews::PullRequestReviewScanStatus,
    pull_request_trigger::{
        PullRequestTriggerConfig, PullRequestTriggerMatch, PullRequestTriggerView,
    },
};
use garcon_js::clock::parse_iso_timestamp;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::StoreResult;

use super::{
    errors::{review_conflict, review_invalid, review_not_found},
    store::{PullRequestReviewStore, json_column},
    trigger_policy::{
        EligiblePull, approved_pull_request_trigger_digest, pull_request_trigger_plan,
        trigger_matches,
    },
};

const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequestTriggerGrant {
    pub config: PullRequestTriggerConfig,
    pub plan_digest: String,
    pub consent_digest: String,
    pub actor: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub credential_revision: Option<u64>,
    #[serde(default)]
    pub posting_actor: Option<GhActorIdentity>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestTrigger {
    pub id: String,
    pub generation: u32,
    pub enabled: bool,
    pub baseline_established: bool,
    pub grant: PullRequestTriggerGrant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestTriggerClaim {
    pub id: String,
    pub trigger_id: String,
    pub generation: u32,
    pub event: EligiblePull,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestTriggerGeneration {
    pub id: String,
    pub generation: u32,
}

impl From<&PullRequestTrigger> for PullRequestTriggerGeneration {
    fn from(trigger: &PullRequestTrigger) -> Self {
        Self {
            id: trigger.id.clone(),
            generation: trigger.generation,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestClaimOutcome {
    Started(String),
    Refused,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullRequestClaimCapacity {
    ObserveOnly,
    Available,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Observation {
    head: String,
    since: i64,
}

type Observations = BTreeMap<u32, Observation>;
type Baseline = BTreeMap<u32, String>;

impl PullRequestReviewStore {
    pub fn pull_request_trigger_preview(
        &self,
        config: &PullRequestTriggerConfig,
    ) -> StoreResult<(PullRequestConnection, Vec<PullRequestTriggerMatch>)> {
        let Some(_) = self.browser_connection(&config.connection_id)? else {
            return Err(review_not_found("Independent repository connection").into());
        };
        let snapshot = self.browser_pulls(&config.connection_id)?;
        pull_request_trigger_plan(&snapshot.connection, config)?;
        self.read(|db| assert_no_legacy_repository(db, &snapshot.connection))?;
        if snapshot.connection.scan.status != PullRequestReviewScanStatus::Ok {
            return Err(review_conflict("A successful pull request scan is required.").into());
        }
        let matching = trigger_matches(&config.filters, &snapshot.pulls)?;
        Ok((snapshot.connection, matching))
    }

    pub fn enable_pull_request_trigger(
        &self,
        grant: PullRequestTriggerGrant,
        expected_generation: Option<u32>,
    ) -> StoreResult<PullRequestTrigger> {
        let (connection, _) = self.pull_request_trigger_preview(&grant.config)?;
        if grant.plan_digest.is_empty()
            || grant.plan_digest.len() > 128
            || grant.actor.is_empty()
            || grant.actor.len() > 256
            || grant.config.post_to_github != grant.posting_actor.is_some()
            || grant.posting_actor.as_ref().is_some_and(|actor| {
                connection.viewer_login.as_deref() != Some(actor.login.as_str())
            })
            || approved_pull_request_trigger_digest(
                &connection,
                &grant.config,
                &grant.plan_digest,
                &grant.actor,
                grant.credential_revision,
                grant.posting_actor.as_ref(),
            ) != grant.consent_digest
        {
            return Err(
                review_conflict("The approved pull request trigger preview changed.").into(),
            );
        }
        let id = self.write(|db| {
            assert_no_legacy_repository(db, &connection)?;
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pr_workflow_triggers AS trigger
                  JOIN pr_connections AS connected ON connected.id = trigger.connection_id
                  WHERE connected.id != ?1 AND connected.repository_host = ?2 AND connected.repository_name = ?3)",
                params![connection.id, connection.repository.host, connection.repository.name_with_owner],
                |row| row.get::<_, bool>(0),
            )? {
                return Err(review_conflict("Another checkout already owns automation for this repository.").into());
            }
            let existing = db.query_row(
                "SELECT id, generation FROM pr_workflow_triggers WHERE connection_id = ?",
                [&connection.id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?)),
            ).optional()?;
            let encoded = serde_json::to_string(&grant)?;
            match (existing, expected_generation) {
                (None, None) => {
                    let id = uuid::Uuid::new_v4().to_string();
                    db.execute("INSERT INTO pr_workflow_triggers (id, connection_id, generation, enabled, grant_json, observations_json) VALUES (?, ?, 1, 1, ?, '{}')", params![id, connection.id, encoded])?;
                    Ok(id)
                }
                (Some((id, actual)), Some(expected)) if actual == expected => {
                    if db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM pr_workflow_claims WHERE trigger_id = ? AND state IN ('claimed', 'unknown'))",
                        [&id], |row| row.get::<_, bool>(0),
                    )? {
                        return Err(review_conflict("Reconcile outstanding pull request claims before re-enabling.").into());
                    }
                    if db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM pr_workflow_posts AS post
                         JOIN pr_workflow_claims AS claim ON claim.id = post.claim_id
                         WHERE trigger_id = ? AND json_extract(post.payload_json, '$.status') = 'unknown')",
                        [&id], |row| row.get::<_, bool>(0),
                    )? {
                        return Err(review_conflict("Reconcile unconfirmed GitHub comments before re-enabling.").into());
                    }
                    if actual == u32::MAX {
                        return Err(review_conflict("Pull request trigger generation exhausted.").into());
                    }
                    db.execute("UPDATE pr_workflow_triggers SET generation = generation + 1, enabled = 1, grant_json = ?, baseline_json = NULL, observations_json = '{}' WHERE id = ?", params![encoded, id])?;
                    Ok(id)
                }
                _ => Err(review_conflict("The connection trigger changed. Refresh before enabling.").into()),
            }
        })?;
        self.require_pull_request_trigger(&id)
    }

    pub fn pause_pull_request_trigger(&self, id: &str, generation: u32) -> StoreResult<()> {
        self.write(|db| {
            if db.execute(
                "UPDATE pr_workflow_triggers SET enabled = 0 WHERE id = ? AND generation = ? AND enabled = 1",
                params![id, generation],
            )? == 0 {
                return Err(review_conflict("The trigger changed before it could be paused.").into());
            }
            Ok(())
        })
    }

    pub fn require_pull_request_trigger(&self, id: &str) -> StoreResult<PullRequestTrigger> {
        self.read(|db| {
            db.query_row(
                "SELECT generation, enabled, grant_json, baseline_json IS NOT NULL FROM pr_workflow_triggers WHERE id = ?",
                [id], |row| Ok(PullRequestTrigger {
                    id: id.to_owned(),
                    generation: row.get(0)?,
                    enabled: row.get(1)?,
                    grant: json_column(row, 2)?,
                    baseline_established: row.get(3)?,
                }),
            ).optional()?.ok_or_else(|| review_not_found("Pull request trigger").into())
        })
    }

    pub fn pull_request_trigger_for_connection(
        &self,
        connection_id: &str,
    ) -> StoreResult<Option<PullRequestTrigger>> {
        let id = self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT id FROM pr_workflow_triggers WHERE connection_id = ?",
                    [connection_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })?;
        id.map(|id| self.require_pull_request_trigger(&id))
            .transpose()
    }

    pub fn pending_pull_request_claim(
        &self,
        trigger: &PullRequestTriggerGeneration,
    ) -> StoreResult<Option<PullRequestTriggerClaim>> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT id, number, head_sha FROM pr_workflow_claims
                 WHERE trigger_id = ? AND generation = ? AND state IN ('claimed', 'unknown') ORDER BY claimed_at_ms, id LIMIT 1",
                params![trigger.id, trigger.generation], |row| Ok(PullRequestTriggerClaim {
                    id: row.get(0)?,
                    trigger_id: trigger.id.clone(),
                    generation: trigger.generation,
                    event: EligiblePull { number: row.get(1)?, head: row.get(2)? },
                }),
            ).optional()?)
        })
    }

    pub fn latest_pull_request_run(&self, id: &str) -> StoreResult<Option<String>> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT run_id FROM pr_workflow_claims WHERE trigger_id = ? AND state = 'started' ORDER BY rowid DESC LIMIT 1",
                [id], |row| row.get(0),
            ).optional()?)
        })
    }

    pub fn pull_request_trigger_view(
        &self,
        connection_id: &str,
    ) -> StoreResult<Option<PullRequestTriggerView>> {
        let Some(trigger) = self.pull_request_trigger_for_connection(connection_id)? else {
            return Ok(None);
        };
        self.trigger_view(trigger).map(Some)
    }

    pub fn require_pull_request_trigger_view(
        &self,
        id: &str,
    ) -> StoreResult<PullRequestTriggerView> {
        self.trigger_view(self.require_pull_request_trigger(id)?)
    }

    fn trigger_view(&self, trigger: PullRequestTrigger) -> StoreResult<PullRequestTriggerView> {
        let (claims, pending): (u32, u32) = self.read(|db| {
            Ok(db.query_row(
                "SELECT count(*), coalesce(sum(state IN ('claimed', 'unknown')), 0)
                 FROM pr_workflow_claims WHERE trigger_id = ? AND generation = ?",
                params![trigger.id, trigger.generation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })?;
        let remaining_firings = trigger.grant.config.max_firings.saturating_sub(claims);
        Ok(PullRequestTriggerView {
            id: trigger.id,
            generation: trigger.generation,
            enabled: trigger.enabled,
            baseline_established: trigger.baseline_established,
            pending_claim: pending != 0,
            config: trigger.grant.config,
            remaining_firings,
        })
    }

    pub fn pull_request_claim_context(
        &self,
        claim: &PullRequestTriggerClaim,
        scanned_at: &str,
    ) -> StoreResult<Option<(PullRequestTriggerGrant, PullRequestConnection)>> {
        let trigger = self.require_pull_request_trigger(&claim.trigger_id)?;
        if !trigger.enabled
            || trigger.generation != claim.generation
            || self
                .pending_pull_request_claim(&(&trigger).into())?
                .as_ref()
                != Some(claim)
        {
            return Ok(None);
        }
        let snapshot = self.browser_pulls(&trigger.grant.config.connection_id)?;
        if snapshot.connection.scan.status != PullRequestReviewScanStatus::Ok
            || snapshot.connection.scan.scanned_at.as_deref() != Some(scanned_at)
            || approved_pull_request_trigger_digest(
                &snapshot.connection,
                &trigger.grant.config,
                &trigger.grant.plan_digest,
                &trigger.grant.actor,
                trigger.grant.credential_revision,
                trigger.grant.posting_actor.as_ref(),
            ) != trigger.grant.consent_digest
        {
            return Ok(None);
        }
        let matches = trigger_matches(&trigger.grant.config.filters, &snapshot.pulls)?;
        if !matches.iter().any(|entry| {
            entry.exclusion.is_none()
                && entry.number == claim.event.number
                && entry.observed_head == claim.event.head
        }) {
            return Ok(None);
        }
        Ok(Some((trigger.grant, snapshot.connection)))
    }

    pub fn observe_pull_request_trigger(
        &self,
        connection_id: &str,
        scanned_at: &str,
        captured: &PullRequestTriggerGeneration,
        capacity: PullRequestClaimCapacity,
    ) -> StoreResult<Option<PullRequestTriggerClaim>> {
        let Some(trigger) = self.pull_request_trigger_for_connection(connection_id)? else {
            return Ok(None);
        };
        if !trigger.enabled || PullRequestTriggerGeneration::from(&trigger) != *captured {
            return Ok(None);
        }
        let id = &trigger.id;
        let snapshot = self.browser_pulls(connection_id)?;
        if snapshot.connection.scan.status != PullRequestReviewScanStatus::Ok
            || snapshot.connection.scan.scanned_at.as_deref() != Some(scanned_at)
        {
            return Ok(None);
        }
        let grant = &trigger.grant;
        if approved_pull_request_trigger_digest(
            &snapshot.connection,
            &grant.config,
            &grant.plan_digest,
            &grant.actor,
            grant.credential_revision,
            grant.posting_actor.as_ref(),
        ) != grant.consent_digest
        {
            self.pause_pull_request_trigger(id, trigger.generation)?;
            return Ok(None);
        }
        let now = parse_iso_timestamp(scanned_at)
            .ok_or_else(|| review_invalid("The scan timestamp is invalid."))?;
        let matches = trigger_matches(&grant.config.filters, &snapshot.pulls)?;
        self.write(|db| {
            let (baseline, previous): (Option<Baseline>, Observations) = db.query_row(
                "SELECT baseline_json, observations_json FROM pr_workflow_triggers WHERE id = ? AND generation = ? AND enabled = 1",
                params![id, trigger.generation], |row| {
                    let baseline = if row.get::<_, Option<String>>(0)?.is_some() { Some(json_column(row, 0)?) } else { None };
                    Ok((baseline, json_column(row, 1)?))
                },
            )?;
            let current: Observations = matches
                .into_iter()
                .filter(|entry| entry.exclusion.is_none())
                .map(|entry| {
                    let since = previous.get(&entry.number)
                        .filter(|seen| seen.head == entry.observed_head)
                        .map_or(now, |seen| seen.since);
                    (entry.number, Observation { head: entry.observed_head, since })
                })
                .collect();
            if let Some(baseline) = baseline {
                if current != previous {
                    db.execute("UPDATE pr_workflow_triggers SET observations_json = ? WHERE id = ?", params![serde_json::to_string(&current)?, id])?;
                }
                if capacity == PullRequestClaimCapacity::ObserveOnly {
                    return Ok(None);
                }
                let (claims, today, pending): (u32, u32, u32) = db.query_row(
                    "SELECT coalesce(sum(generation = ?3), 0), coalesce(sum(claimed_at_ms >= ?2), 0), coalesce(sum(state IN ('claimed', 'unknown')), 0)
                     FROM pr_workflow_claims WHERE trigger_id = ?1",
                    params![id, now.saturating_sub(DAY_MS), trigger.generation], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                if claims >= grant.config.max_firings || today >= grant.config.daily_limit || pending != 0 {
                    return Ok(None);
                }
                let debounce = i64::from(grant.config.debounce_minutes) * 60_000;
                for (number, observation) in current {
                    if baseline.get(&number) == Some(&observation.head)
                        || now.saturating_sub(observation.since) < debounce
                        || db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM review_runs
                             WHERE repository_id = ? AND number = ? AND head_sha = ?
                             AND json_extract(payload_json, '$.startedAt') IS NOT NULL)",
                            params![connection_id, number, observation.head], |row| row.get::<_, bool>(0),
                        )?
                    {
                        continue;
                    }
                    let claim = PullRequestTriggerClaim {
                        id: uuid::Uuid::new_v4().to_string(),
                        trigger_id: id.clone(),
                        generation: trigger.generation,
                        event: EligiblePull { number, head: observation.head },
                    };
                    if db.execute(
                        "INSERT INTO pr_workflow_claims (id, trigger_id, generation, number, head_sha, claimed_at_ms, state) VALUES (?, ?, ?, ?, ?, ?, 'claimed')
                         ON CONFLICT(trigger_id, number, head_sha) DO NOTHING",
                        params![claim.id, id, trigger.generation, claim.event.number, claim.event.head, now],
                    )? != 0 {
                        return Ok(Some(claim));
                    }
                }
            } else {
                let observations = serde_json::to_string(&current)?;
                let baseline: Baseline = current
                    .into_iter()
                    .map(|(number, observation)| (number, observation.head))
                    .collect();
                db.execute("UPDATE pr_workflow_triggers SET baseline_json = ?, observations_json = ? WHERE id = ?", params![serde_json::to_string(&baseline)?, observations, id])?;
            }
            Ok(None)
        })
    }

    pub fn settle_pull_request_claim(
        &self,
        claim: &PullRequestTriggerClaim,
        outcome: PullRequestClaimOutcome,
    ) -> StoreResult<()> {
        let (state, run) = match outcome {
            PullRequestClaimOutcome::Started(run) => ("started", Some(run)),
            PullRequestClaimOutcome::Refused => ("refused", None),
            PullRequestClaimOutcome::Unknown => ("unknown", None),
        };
        self.write(|db| {
            if db.execute(
                "UPDATE pr_workflow_claims SET state = ?1, run_id = ?2 WHERE id = ?3 AND trigger_id = ?4 AND generation = ?5 AND number = ?6 AND head_sha = ?7
                 AND (state IN ('claimed', 'unknown') OR (state = ?1 AND run_id IS ?2))",
                params![state, run, claim.id, claim.trigger_id, claim.generation, claim.event.number, claim.event.head],
            )? == 0 {
                return Err(review_conflict("The pull request claim was already settled differently.").into());
            }
            Ok(())
        })
    }
}

fn assert_no_legacy_repository(
    db: &rusqlite::Connection,
    connection: &PullRequestConnection,
) -> StoreResult<()> {
    let legacy = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM review_repositories
         WHERE repository_host = ? AND repository_name = ? AND (id != ? OR executor_id != ?))",
        params![
            connection.repository.host,
            connection.repository.name_with_owner,
            connection.id,
            connection.executor_id
        ],
        |row| row.get::<_, bool>(0),
    )?;
    if legacy {
        return Err(review_conflict("An existing review connection owns this repository. Legacy reviews must not be enrolled automatically.").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        error_codes::ErrorCode,
        gh::{
            PullRequestAuthorAssociation, PullRequestListResult, PullRequestRepository,
            PullRequestReviewRequest, PullRequestState, PullRequestSummary,
        },
        pull_request_trigger::{PullRequestEventField, PullRequestTriggerExclusion as Exclusion},
    };
    use serde_json::json;

    use crate::pull_request_reviews::test_fixtures::{NOW, pull};
    use crate::pull_request_reviews::trigger_policy::pull_request_trigger_inputs;

    fn config() -> PullRequestTriggerConfig {
        serde_json::from_value(json!({
            "connectionId": "repo", "definitionId": "workflow", "revision": 1,
            "target": {"executorId": "local", "projectPath": "/work/repo", "agentId": "claude"},
            "budget": {"maxLaunches": 1}, "fixedInputs": {"prompt": "synthetic"},
            "eventInputs": {"number": "number", "head": "observedHead"},
            "filters": {"skipDrafts": true, "trustedAuthorsOnly": true, "onlyWhenReviewRequested": false},
            "debounceMinutes": 0, "dailyLimit": 2, "maxFirings": 3
        })).unwrap()
    }

    fn list(pulls: Vec<PullRequestSummary>) -> PullRequestListResult {
        PullRequestListResult {
            pulls,
            repo: Some(PullRequestRepository {
                name_with_owner: "acme/repo".into(),
                url: "https://github.com/acme/repo".into(),
            }),
            viewer_login: Some("viewer".into()),
        }
    }

    fn connect(
        store: &PullRequestReviewStore,
        pulls: Vec<PullRequestSummary>,
    ) -> PullRequestConnection {
        store
            .connect_browser_repository(
                "repo".into(),
                "local".into(),
                "/work/repo".into(),
                list(pulls),
                NOW,
                &mut None,
            )
            .unwrap()
    }

    fn approve(
        connection: &PullRequestConnection,
        config: PullRequestTriggerConfig,
    ) -> PullRequestTriggerGrant {
        let plan_digest = "synthetic-approved-plan".to_owned();
        let actor = "browser:local".to_owned();
        let consent_digest = approved_pull_request_trigger_digest(
            connection,
            &config,
            &plan_digest,
            &actor,
            None,
            None,
        );
        PullRequestTriggerGrant {
            config,
            plan_digest,
            consent_digest,
            actor,
            username: None,
            credential_revision: None,
            posting_actor: None,
        }
    }

    fn observe(
        store: &PullRequestReviewStore,
        now: i64,
        scan: PullRequestListResult,
    ) -> Option<PullRequestTriggerClaim> {
        observe_with_capacity(store, now, scan, PullRequestClaimCapacity::Available)
    }

    fn observe_with_capacity(
        store: &PullRequestReviewStore,
        now: i64,
        scan: PullRequestListResult,
        capacity: PullRequestClaimCapacity,
    ) -> Option<PullRequestTriggerClaim> {
        let connection = store.require_pull_request_connection("repo").unwrap();
        let captured = store
            .pull_request_trigger_for_connection("repo")
            .unwrap()
            .unwrap();
        store.apply_browser_scan(connection, scan, now).unwrap();
        store
            .observe_pull_request_trigger(
                "repo",
                &garcon_js::clock::to_iso_string(now).unwrap(),
                &(&captured).into(),
                capacity,
            )
            .unwrap()
    }

    #[test]
    fn baseline_only_blocks_current_matches_and_newly_eligible_same_head_fires_once() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let head = "a".repeat(40);
        let existing = pull(1, &head);
        let mut draft = pull(2, &head);
        draft.is_draft = true;
        let connection = connect(&store, vec![existing.clone(), draft.clone()]);
        let grant = approve(&connection, config());
        let trigger = store
            .enable_pull_request_trigger(grant.clone(), None)
            .unwrap();
        assert!(!trigger.baseline_established);
        assert!(observe(&store, NOW + 1, list(vec![existing.clone(), draft.clone()])).is_none());
        assert!(
            store
                .require_pull_request_trigger(&trigger.id)
                .unwrap()
                .baseline_established
        );
        draft.is_draft = false;
        let claim = observe(&store, NOW + 2, list(vec![existing.clone(), draft.clone()])).unwrap();
        assert_eq!(claim.event.number, 2);
        let inputs = pull_request_trigger_inputs(&grant.config, &connection, &claim.event);
        assert_eq!(inputs["prompt"], "synthetic");
        assert_eq!(inputs["number"], 2);
        assert_eq!(inputs["head"], head);
        store
            .settle_pull_request_claim(&claim, PullRequestClaimOutcome::Started("run".into()))
            .unwrap();
        store.close();
        let reopened = PullRequestReviewStore::open(root.path()).unwrap();
        assert!(observe(&reopened, NOW + 3, list(vec![existing, draft])).is_none());
        assert!(
            reopened
                .settle_pull_request_claim(&claim, PullRequestClaimOutcome::Started("other".into()))
                .is_err()
        );
    }

    #[test]
    fn excluded_pulls_preserve_allowance_and_can_become_eligible_at_the_same_head() {
        let head = "a".repeat(40);
        let eligible = pull(7, &head);
        let scenarios = [
            (
                Exclusion::InvalidEvent,
                PullRequestSummary {
                    state: PullRequestState::Closed,
                    ..eligible.clone()
                },
            ),
            (
                Exclusion::Fork,
                PullRequestSummary {
                    is_cross_repository: true,
                    ..eligible.clone()
                },
            ),
            (
                Exclusion::UntrustedAuthor,
                PullRequestSummary {
                    author_association: PullRequestAuthorAssociation::Contributor,
                    ..eligible.clone()
                },
            ),
            (
                Exclusion::UntrustedAuthor,
                PullRequestSummary {
                    author_is_bot: true,
                    ..eligible.clone()
                },
            ),
            (Exclusion::ReviewNotRequested, eligible.clone()),
        ];
        for (reason, excluded) in scenarios {
            let root = tempfile::tempdir().unwrap();
            let store = PullRequestReviewStore::open(root.path()).unwrap();
            let connection = connect(&store, vec![excluded.clone()]);
            let mut config = config();
            config.filters.trusted_authors_only = reason != Exclusion::Fork;
            config.filters.only_when_review_requested = reason == Exclusion::ReviewNotRequested;
            assert_eq!(
                store.pull_request_trigger_preview(&config).unwrap().1,
                [PullRequestTriggerMatch {
                    number: 7,
                    observed_head: head.clone(),
                    exclusion: Some(reason),
                }]
            );
            let trigger = store
                .enable_pull_request_trigger(approve(&connection, config), None)
                .unwrap();
            let view = || {
                store
                    .require_pull_request_trigger_view(&trigger.id)
                    .unwrap()
            };
            assert!(observe(&store, NOW + 1, list(vec![excluded.clone()])).is_none());
            assert!(view().baseline_established);
            assert!(observe(&store, NOW + 2, list(vec![excluded])).is_none());
            assert!(!view().pending_claim);
            assert_eq!(view().remaining_firings, 3);

            let mut ready = eligible.clone();
            if reason == Exclusion::ReviewNotRequested {
                ready.review_request = Some(PullRequestReviewRequest::Me);
            }
            let claim = observe(&store, NOW + 3, list(vec![ready.clone()])).unwrap();
            assert_eq!(
                claim.event,
                EligiblePull {
                    number: 7,
                    head: head.clone()
                }
            );
            store
                .settle_pull_request_claim(
                    &claim,
                    PullRequestClaimOutcome::Started("synthetic-run".into()),
                )
                .unwrap();
            assert!(!view().pending_claim);
            assert_eq!(view().remaining_firings, 2);
            assert!(observe(&store, NOW + 4, list(vec![ready])).is_none());
            assert_eq!(view().remaining_firings, 2);
        }
    }

    #[test]
    fn refused_claim_charges_the_rolling_daily_limit_and_total_firings_across_reopen() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let mut config = config();
        config.daily_limit = 1;
        config.max_firings = 2;
        let trigger = store
            .enable_pull_request_trigger(approve(&connection, config), None)
            .unwrap();
        assert!(observe(&store, NOW + 1, list(vec![])).is_none());
        let claimed_at = NOW + 2;
        let first = observe(&store, claimed_at, list(vec![pull(7, &"a".repeat(40))])).unwrap();
        store
            .settle_pull_request_claim(&first, PullRequestClaimOutcome::Refused)
            .unwrap();
        store.close();

        let reopened = PullRequestReviewStore::open(root.path()).unwrap();
        let view = || {
            reopened
                .require_pull_request_trigger_view(&trigger.id)
                .unwrap()
        };
        assert!(!view().pending_claim);
        assert_eq!(view().remaining_firings, 1);
        assert_eq!(reopened.latest_pull_request_run(&trigger.id).unwrap(), None);
        let next_head = pull(7, &"b".repeat(40));
        assert!(
            observe(
                &reopened,
                claimed_at + DAY_MS - 1,
                list(vec![next_head.clone()])
            )
            .is_none()
        );
        assert!(!view().pending_claim);
        assert_eq!(view().remaining_firings, 1);
        let next_at = claimed_at + DAY_MS + 1;
        let second = observe(&reopened, next_at, list(vec![next_head])).unwrap();
        assert_eq!(
            second.event,
            EligiblePull {
                number: 7,
                head: "b".repeat(40)
            }
        );
        reopened
            .settle_pull_request_claim(
                &second,
                PullRequestClaimOutcome::Started("synthetic-run".into()),
            )
            .unwrap();
        assert!(!view().pending_claim);
        assert_eq!(view().remaining_firings, 0);
        assert!(
            observe(
                &reopened,
                next_at + DAY_MS + 1,
                list(vec![pull(7, &"c".repeat(40))])
            )
            .is_none()
        );
        assert!(!view().pending_claim);
        assert_eq!(
            reopened
                .latest_pull_request_run(&trigger.id)
                .unwrap()
                .as_deref(),
            Some("synthetic-run")
        );
    }

    #[test]
    fn claim_recheck_validates_the_scan_tail_after_the_matching_head() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        store
            .enable_pull_request_trigger(approve(&connection, config()), None)
            .unwrap();
        assert!(observe(&store, NOW + 1, list(vec![])).is_none());
        let higher = pull(42, &"A".repeat(40));
        let lower = pull(7, &"B".repeat(40));
        let claim = observe(&store, NOW + 2, list(vec![higher, lower.clone()])).unwrap();
        assert_eq!(claim.event.number, 7);
        assert_eq!(claim.event.head, "b".repeat(40));
        let (_, preview) = store.pull_request_trigger_preview(&config()).unwrap();
        assert_eq!(
            preview.iter().map(|entry| entry.number).collect::<Vec<_>>(),
            [42, 7]
        );
        let scanned_at = garcon_js::clock::to_iso_string(NOW + 2).unwrap();
        assert!(
            store
                .pull_request_claim_context(&claim, &scanned_at)
                .unwrap()
                .is_some()
        );

        for (offset, tail, message) in [
            (3, pull(8, "invalid"), "invalid pull request number or head"),
            (4, lower.clone(), "repeated pull request number"),
        ] {
            let scanned_at = store
                .apply_browser_scan(
                    connection.clone(),
                    list(vec![lower.clone(), tail]),
                    NOW + offset,
                )
                .unwrap()
                .unwrap();
            let error = store
                .pull_request_claim_context(&claim, &scanned_at)
                .unwrap_err();
            assert_eq!(
                error.domain_error().unwrap().code,
                ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED
            );
            assert!(error.to_string().contains(message));
        }
    }

    #[test]
    fn consent_binds_mapping_and_viewer_and_unknown_blocks_new_claims() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let mut changed = approve(&connection, config());
        changed
            .config
            .event_inputs
            .insert("head".into(), PullRequestEventField::Number);
        assert!(store.enable_pull_request_trigger(changed, None).is_err());

        let trigger = store
            .enable_pull_request_trigger(approve(&connection, config()), None)
            .unwrap();
        assert!(observe(&store, NOW + 1, list(vec![])).is_none());
        let a = pull(1, &"a".repeat(40));
        let b = pull(2, &"b".repeat(40));
        let claim = observe(&store, NOW + 2, list(vec![a, b.clone()])).unwrap();
        store
            .settle_pull_request_claim(&claim, PullRequestClaimOutcome::Unknown)
            .unwrap();
        assert_eq!(
            store
                .pending_pull_request_claim(&(&trigger).into())
                .unwrap(),
            Some(claim)
        );
        assert!(observe(&store, NOW + 3, list(vec![b.clone()])).is_none());
        let mut different_viewer = list(vec![b]);
        different_viewer.viewer_login = Some("changed".into());
        assert!(observe(&store, NOW + 4, different_viewer).is_none());
        assert!(
            !store
                .require_pull_request_trigger(&trigger.id)
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn a_scan_started_under_an_old_grant_cannot_establish_the_replacement_baseline() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let grant = approve(&connection, config());
        let first = store
            .enable_pull_request_trigger(grant.clone(), None)
            .unwrap();
        let second = store
            .enable_pull_request_trigger(grant, Some(first.generation))
            .unwrap();
        let scanned_at = garcon_js::clock::to_iso_string(NOW + 1).unwrap();
        store
            .apply_browser_scan(connection, list(vec![]), NOW + 1)
            .unwrap();
        assert!(
            store
                .observe_pull_request_trigger(
                    "repo",
                    &scanned_at,
                    &(&first).into(),
                    PullRequestClaimCapacity::Available
                )
                .unwrap()
                .is_none()
        );
        assert!(
            !store
                .require_pull_request_trigger(&second.id)
                .unwrap()
                .baseline_established
        );
        assert!(observe(&store, NOW + 2, list(vec![])).is_none());
        assert!(
            store
                .require_pull_request_trigger(&second.id)
                .unwrap()
                .baseline_established
        );
    }

    #[test]
    fn debounce_restarts_when_a_waiting_head_becomes_ineligible_during_an_active_run() {
        const MINUTE: i64 = 60_000;
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let mut config = config();
        config.debounce_minutes = 1;
        store
            .enable_pull_request_trigger(approve(&connection, config), None)
            .unwrap();
        assert!(observe(&store, NOW, list(vec![])).is_none());
        let a = pull(1, &"a".repeat(40));
        let b = pull(2, &"b".repeat(40));
        assert!(observe(&store, NOW + 1, list(vec![a.clone(), b.clone()])).is_none());
        let first = observe(&store, NOW + MINUTE + 1, list(vec![a.clone(), b.clone()])).unwrap();
        assert_eq!(first.event.number, 1);
        store
            .settle_pull_request_claim(&first, PullRequestClaimOutcome::Started("run-a".into()))
            .unwrap();

        let mut draft = b.clone();
        draft.is_draft = true;
        let blocked = PullRequestClaimCapacity::ObserveOnly;
        assert!(
            observe_with_capacity(
                &store,
                NOW + 2 * MINUTE,
                list(vec![a.clone(), draft]),
                blocked
            )
            .is_none()
        );
        let ready_again = NOW + 3 * MINUTE;
        assert!(
            observe_with_capacity(
                &store,
                ready_again,
                list(vec![a.clone(), b.clone()]),
                blocked
            )
            .is_none()
        );
        assert!(
            observe(
                &store,
                ready_again + MINUTE - 1,
                list(vec![a.clone(), b.clone()])
            )
            .is_none()
        );
        let second = observe(&store, ready_again + MINUTE, list(vec![a, b])).unwrap();
        assert_eq!(second.event.number, 2);
    }

    #[test]
    fn failed_baseline_and_paused_claim_cannot_admit_a_run() {
        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let trigger = store
            .enable_pull_request_trigger(approve(&connection, config()), None)
            .unwrap();
        let captured = (&trigger).into();
        store
            .fail_browser_scan(
                connection.clone(),
                PullRequestReviewScanStatus::Failed,
                "Synthetic network failure".into(),
            )
            .unwrap();
        assert!(
            store
                .observe_pull_request_trigger(
                    "repo",
                    connection.scan.scanned_at.as_deref().unwrap(),
                    &captured,
                    PullRequestClaimCapacity::Available,
                )
                .unwrap()
                .is_none()
        );
        assert!(
            !store
                .require_pull_request_trigger(&trigger.id)
                .unwrap()
                .baseline_established
        );

        assert!(observe(&store, NOW + 1, list(vec![])).is_none());
        let claim = observe(&store, NOW + 2, list(vec![pull(42, &"a".repeat(40))])).unwrap();
        let scanned_at = garcon_js::clock::to_iso_string(NOW + 2).unwrap();
        assert!(
            store
                .pull_request_claim_context(&claim, &scanned_at)
                .unwrap()
                .is_some()
        );
        store
            .pause_pull_request_trigger(&trigger.id, trigger.generation)
            .unwrap();
        assert!(
            store
                .pull_request_claim_context(&claim, &scanned_at)
                .unwrap()
                .is_none()
        );
        store
            .settle_pull_request_claim(&claim, PullRequestClaimOutcome::Refused)
            .unwrap();
        let view = store
            .require_pull_request_trigger_view(&trigger.id)
            .unwrap();
        assert_eq!(view.remaining_firings, 2);
        assert!(!view.pending_claim);
    }

    #[test]
    fn another_executor_cannot_enroll_the_same_repository_in_legacy_reviews() {
        use crate::pull_request_reviews::test_fixtures::{pending_scan, repository};
        use garcon_contract::pull_request_reviews::PullRequestReviewNewChatTarget;

        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let mut legacy = repository("legacy-repo");
        legacy.name_with_owner = connection.repository.name_with_owner.clone();
        legacy.url = connection.url.clone();
        let PullRequestReviewNewChatTarget::NewChat(target) = &mut legacy.input.target;
        target.executor_id = Some("synthetic-remote".to_owned()).into();
        let mut duplicate_id = legacy.clone();
        duplicate_id.id = connection.id.clone();
        assert!(
            store
                .insert_repository(&duplicate_id, &pending_scan(), &[])
                .is_err()
        );
        store
            .insert_repository(&legacy, &pending_scan(), &[])
            .unwrap();
        assert!(
            store
                .connect_browser_repository(
                    legacy.id.clone(),
                    "another-executor".into(),
                    "/work/other".into(),
                    list(vec![]),
                    NOW,
                    &mut None,
                )
                .is_err()
        );
        assert!(store.pull_request_trigger_preview(&config()).is_err());
        assert!(
            store
                .enable_pull_request_trigger(approve(&connection, config()), None)
                .is_err()
        );
        assert!(store.delete_repository(&legacy.id).unwrap());
        store
            .enable_pull_request_trigger(approve(&connection, config()), None)
            .unwrap();
        assert!(
            store
                .insert_repository(&legacy, &pending_scan(), &[])
                .is_err()
        );
    }

    #[test]
    fn a_handed_over_repository_never_reclaims_a_head_already_started_by_legacy_reviews() {
        use crate::pull_request_reviews::test_fixtures::{pending_scan, repository};

        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let head = "a".repeat(40);
        let ready = pull(7, &head);
        let mut legacy = repository("repo");
        legacy.viewer_login = Some("viewer".into());
        store
            .insert_repository(&legacy, &pending_scan(), std::slice::from_ref(&ready))
            .unwrap();
        let started = store
            .queue_review("repo", garcon_js::Number(7.0), NOW)
            .unwrap();
        store
            .update_run(
                &started.id,
                |mut run| {
                    run.state =
                        garcon_contract::pull_request_reviews::PullRequestReviewRunState::Completed;
                    run.payload.started_at = Some(garcon_js::clock::to_iso_string(NOW).unwrap());
                    Some(run)
                },
                None,
            )
            .unwrap();
        let captured = store.require_pull_request_connection("repo").unwrap();
        let mut draft = ready.clone();
        draft.is_draft = true;
        let connection = store
            .handover_legacy_repository(captured, list(vec![draft.clone()]), NOW, false, &mut None)
            .unwrap();
        let mut config = config();
        config.target.project_path = connection.project_path.clone();
        store
            .enable_pull_request_trigger(approve(&connection, config), None)
            .unwrap();
        assert!(observe(&store, NOW + 1, list(vec![draft])).is_none());
        assert!(observe(&store, NOW + 2, list(vec![ready])).is_none());
        let next_head = "b".repeat(40);
        let claim = observe(&store, NOW + 3, list(vec![pull(7, &next_head)])).unwrap();
        assert_eq!(claim.event.head, next_head);
    }

    #[test]
    fn an_unconfirmed_comment_is_never_admitted_twice_across_restart() {
        use garcon_contract::pull_request_reviews::{
            PullRequestReviewPost, PullRequestReviewPostStatus,
        };

        let root = tempfile::tempdir().unwrap();
        let store = PullRequestReviewStore::open(root.path()).unwrap();
        let connection = connect(&store, vec![]);
        let mut config = config();
        config.post_to_github = true;
        let mut grant = approve(&connection, config);
        let actor = GhActorIdentity {
            id: "synthetic-account".into(),
            login: "viewer".into(),
        };
        grant.posting_actor = Some(actor.clone());
        grant.consent_digest = approved_pull_request_trigger_digest(
            &connection,
            &grant.config,
            &grant.plan_digest,
            &grant.actor,
            grant.credential_revision,
            grant.posting_actor.as_ref(),
        );
        let trigger = store
            .enable_pull_request_trigger(grant.clone(), None)
            .unwrap();
        assert!(observe(&store, NOW + 1, list(vec![])).is_none());
        let claim = observe(&store, NOW + 2, list(vec![pull(7, &"a".repeat(40))])).unwrap();
        store
            .settle_pull_request_claim(&claim, PullRequestClaimOutcome::Started("run".into()))
            .unwrap();
        let mut post = PullRequestReviewPost {
            actor: Some(actor),
            status: PullRequestReviewPostStatus::Unknown,
            comment_url: None,
            posted_at: None,
            abandoned_at: None,
            message: None,
        };
        assert!(
            store
                .begin_pull_request_workflow_post(&claim, "run", &post)
                .unwrap()
        );
        store.close();

        let reopened = PullRequestReviewStore::open(root.path()).unwrap();
        assert_eq!(
            reopened.workflow_post_for_run("run").unwrap(),
            Some(post.clone())
        );
        assert!(
            !reopened
                .begin_pull_request_workflow_post(&claim, "run", &post)
                .unwrap()
        );
        reopened
            .pause_pull_request_trigger(&trigger.id, trigger.generation)
            .unwrap();
        assert!(
            reopened
                .enable_pull_request_trigger(grant.clone(), Some(trigger.generation))
                .is_err()
        );
        assert!(
            reopened
                .abandon_pull_request_workflow_post("not-the-run", NOW + 3)
                .is_err()
        );
        let abandoned = reopened
            .abandon_pull_request_workflow_post("run", NOW + 3)
            .unwrap();
        assert_eq!(abandoned.status, PullRequestReviewPostStatus::Abandoned);
        assert_eq!(abandoned.actor, post.actor);
        assert_eq!(
            abandoned.abandoned_at,
            Some(garcon_js::clock::to_iso_string(NOW + 3).unwrap())
        );
        assert!(
            reopened
                .abandon_pull_request_workflow_post("run", NOW + 4)
                .is_err()
        );
        post.status = PullRequestReviewPostStatus::Posted;
        reopened
            .finish_pull_request_workflow_post(&claim.id, &post)
            .unwrap();
        assert_eq!(
            reopened.workflow_post_for_run("run").unwrap(),
            Some(abandoned)
        );
        assert!(
            reopened
                .enable_pull_request_trigger(grant, Some(trigger.generation))
                .is_ok()
        );
    }
}
