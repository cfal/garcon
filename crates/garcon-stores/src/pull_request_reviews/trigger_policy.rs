use std::collections::BTreeMap;

use garcon_contract::{
    gh::{GhActorIdentity, PullRequestAuthorAssociation, PullRequestState, PullRequestSummary},
    pull_request_browser::PullRequestConnection,
    pull_request_trigger::{
        PullRequestEventField, PullRequestTriggerConfig, PullRequestTriggerExclusion as Exclusion,
        PullRequestTriggerFilters, PullRequestTriggerMatch,
    },
    workflows::{WorkflowData, workflow_data_json, workflow_json_digest},
};
use serde_json::json;

use super::errors::review_invalid;

pub const MAX_TRIGGER_SCAN_PULLS: usize = 1_000;
const MAX_FIXED_INPUT_BYTES: usize = 64 * 1024;
const MAX_TRIGGER_FIRINGS: u32 = 1_000;
const MAX_DAILY_FIRINGS: u32 = 100;
const MAX_DEBOUNCE_MINUTES: u32 = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EligiblePull {
    pub number: u32,
    pub head: String,
}

impl EligiblePull {
    pub fn from_summary(pull: &PullRequestSummary) -> Option<Self> {
        let number = pull.number.0;
        if number.fract() != 0.0
            || !(1.0..=f64::from(u32::MAX)).contains(&number)
            || !matches!(pull.head_ref_oid.len(), 40 | 64)
            || !pull
                .head_ref_oid
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self {
            number: number as u32,
            head: pull.head_ref_oid.to_ascii_lowercase(),
        })
    }
}

pub fn pull_request_trigger_plan(
    connection: &PullRequestConnection,
    config: &PullRequestTriggerConfig,
) -> crate::error::StoreResult<()> {
    let bounded_name =
        |value: &str| !value.is_empty() && value.len() <= 128 && !value.contains('\0');
    if config.connection_id != connection.id
        || config.target.executor_id != connection.executor_id
        || config.target.project_path != connection.project_path
        || !connection.viewer_login.as_deref().is_some_and(bounded_name)
        || !bounded_name(&config.definition_id)
        || config.revision == 0
        || config.budget.max_launches == 0
        || !(1..=MAX_DAILY_FIRINGS).contains(&config.daily_limit)
        || !(1..=MAX_TRIGGER_FIRINGS).contains(&config.max_firings)
        || config.daily_limit > config.max_firings
        || config.debounce_minutes > MAX_DEBOUNCE_MINUTES
        || config.event_inputs.len() > 3
        || config
            .event_inputs
            .iter()
            .any(|(key, _)| !bounded_name(key) || config.fixed_inputs.contains_key(key))
        || workflow_data_json(&config.fixed_inputs).len() > MAX_FIXED_INPUT_BYTES
    {
        return Err(review_invalid("The trigger must pin a connected checkout, authenticated GitHub viewer, published revision, bounded inputs, budget and firing limits.").into());
    }
    Ok(())
}

pub fn approved_pull_request_trigger_digest(
    connection: &PullRequestConnection,
    config: &PullRequestTriggerConfig,
    plan_digest: &str,
    actor: &str,
    credential_revision: Option<u64>,
    posting_actor: Option<&GhActorIdentity>,
) -> String {
    let identity = json!([
        "garcon.pull-request-trigger.v1",
        connection.repository,
        connection.viewer_login,
        connection.updated_at,
        config,
        plan_digest,
        actor,
    ]);
    let identity = match credential_revision {
        Some(revision) => json!([identity, "approving-credentials.v1", revision]),
        None => identity,
    };
    match posting_actor {
        Some(actor) => workflow_json_digest(json!([identity, "github-posting.v1", actor])),
        None => workflow_json_digest(identity),
    }
}

pub fn pull_request_trigger_inputs(
    config: &PullRequestTriggerConfig,
    connection: &PullRequestConnection,
    event: &EligiblePull,
) -> WorkflowData {
    let mut inputs = config.fixed_inputs.clone();
    for (name, field) in &config.event_inputs {
        let value = match field {
            PullRequestEventField::Repository => json!(connection.repository.name_with_owner),
            PullRequestEventField::Number => json!(event.number),
            PullRequestEventField::ObservedHead => json!(event.head),
        };
        inputs.insert(name.clone(), value);
    }
    inputs
}

pub(super) fn trigger_matches(
    filters: &PullRequestTriggerFilters,
    pulls: &[PullRequestSummary],
) -> crate::error::StoreResult<(Vec<PullRequestTriggerMatch>, BTreeMap<u32, EligiblePull>)> {
    if pulls.len() > MAX_TRIGGER_SCAN_PULLS {
        return Err(
            review_invalid("The scan exceeds the pull request trigger observation limit.").into(),
        );
    }
    let mut seen = BTreeMap::new();
    let mut preview = Vec::with_capacity(pulls.len());
    let mut eligible = BTreeMap::new();
    for summary in pulls {
        let event = EligiblePull::from_summary(summary).ok_or_else(|| {
            review_invalid("The scan contains an invalid pull request number or head.")
        })?;
        if seen.insert(event.number, ()).is_some() {
            return Err(review_invalid("The scan contains a repeated pull request number.").into());
        }
        let exclusion = exclude(filters, summary);
        preview.push(PullRequestTriggerMatch {
            number: event.number,
            observed_head: event.head.clone(),
            exclusion,
        });
        if exclusion.is_none() {
            eligible.insert(event.number, event);
        }
    }
    Ok((preview, eligible))
}

fn exclude(filters: &PullRequestTriggerFilters, pull: &PullRequestSummary) -> Option<Exclusion> {
    if pull.state != PullRequestState::Open {
        Some(Exclusion::InvalidEvent)
    } else if filters.skip_drafts && pull.is_draft {
        Some(Exclusion::Draft)
    } else if pull.is_cross_repository {
        Some(Exclusion::Fork)
    } else if filters.trusted_authors_only
        && (!pull.authored_by_viewer
            && !matches!(
                pull.author_association,
                PullRequestAuthorAssociation::Owner
                    | PullRequestAuthorAssociation::Member
                    | PullRequestAuthorAssociation::Collaborator
            )
            || pull.author_is_bot)
    {
        Some(Exclusion::UntrustedAuthor)
    } else if filters.only_when_review_requested && pull.review_request.is_none() {
        Some(Exclusion::ReviewNotRequested)
    } else {
        None
    }
}
