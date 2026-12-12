use std::collections::BTreeMap;

use garcon_contract::{
    pull_request_browser::PullRequestConnection,
    pull_request_reviews::PullRequestReviewScanStatus,
    pull_request_trigger::{PullRequestTriggerConfig, PullRequestTriggerMatch},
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
pub enum PullRequestClaimOutcome {
    Started(String),
    Refused,
    Unknown,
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
        if snapshot.connection.scan.status != PullRequestReviewScanStatus::Ok {
            return Err(review_conflict("A successful pull request scan is required.").into());
        }
        let (matching, _) = trigger_matches(&config.filters, &snapshot.pulls)?;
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
            || approved_pull_request_trigger_digest(
                &connection,
                &grant.config,
                &grant.plan_digest,
                &grant.actor,
            ) != grant.consent_digest
        {
            return Err(
                review_conflict("The approved pull request trigger preview changed.").into(),
            );
        }
        let id = self.write(|db| {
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

    pub fn observe_pull_request_trigger(
        &self,
        connection_id: &str,
        scanned_at: &str,
    ) -> StoreResult<Option<PullRequestTriggerClaim>> {
        let Some(id) =
            self.read(|db| {
                Ok(db.query_row(
            "SELECT id FROM pr_workflow_triggers WHERE connection_id = ? AND enabled = 1",
            [connection_id], |row| row.get::<_, String>(0),
        ).optional()?)
            })?
        else {
            return Ok(None);
        };
        let trigger = self.require_pull_request_trigger(&id)?;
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
        ) != grant.consent_digest
        {
            self.pause_pull_request_trigger(&id, trigger.generation)?;
            return Ok(None);
        }
        let now = parse_iso_timestamp(scanned_at)
            .ok_or_else(|| review_invalid("The scan timestamp is invalid."))?;
        let (_, eligible) = trigger_matches(&grant.config.filters, &snapshot.pulls)?;
        self.write(|db| {
            let (baseline, previous): (Option<Baseline>, Observations) = db.query_row(
                "SELECT baseline_json, observations_json FROM pr_workflow_triggers WHERE id = ? AND generation = ? AND enabled = 1",
                params![id, trigger.generation], |row| {
                    let baseline = if row.get::<_, Option<String>>(0)?.is_some() { Some(json_column(row, 0)?) } else { None };
                    Ok((baseline, json_column(row, 1)?))
                },
            )?;
            let current: Observations = eligible.values().map(|event| {
                let since = previous.get(&event.number)
                    .filter(|seen| seen.head == event.head)
                    .map_or(now, |seen| seen.since);
                (event.number, Observation { head: event.head.clone(), since })
            }).collect();
            if let Some(baseline) = baseline {
                if current != previous {
                    db.execute("UPDATE pr_workflow_triggers SET observations_json = ? WHERE id = ?", params![serde_json::to_string(&current)?, id])?;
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
                let baseline: Baseline = eligible.into_iter().map(|(number, event)| (number, event.head)).collect();
                db.execute("UPDATE pr_workflow_triggers SET baseline_json = ?, observations_json = ? WHERE id = ?", params![serde_json::to_string(&baseline)?, serde_json::to_string(&current)?, id])?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        gh::{PullRequestListResult, PullRequestRepository, PullRequestSummary},
        pull_request_trigger::PullRequestEventField,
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
        let plan_digest = "synthetic-approved-plan".into();
        let actor = "local-browser".into();
        let consent_digest =
            approved_pull_request_trigger_digest(connection, &config, &plan_digest, &actor);
        PullRequestTriggerGrant {
            config,
            plan_digest,
            consent_digest,
            actor,
        }
    }

    fn observe(
        store: &PullRequestReviewStore,
        now: i64,
        scan: PullRequestListResult,
    ) -> Option<PullRequestTriggerClaim> {
        let connection = store.require_pull_request_connection("repo").unwrap();
        store.apply_browser_scan(connection, scan, now).unwrap();
        store
            .observe_pull_request_trigger("repo", &garcon_js::clock::to_iso_string(now).unwrap())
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
}
