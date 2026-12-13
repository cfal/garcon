use std::{collections::HashSet, ops::Deref};

use garcon_contract::{
    executors::{ExecutorSnapshot, ExecutorSnapshots, is_executor_id_text},
    safe_id::SafeId,
    strict_json,
};
use garcon_js::{json::Opaque, trim};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use serde_json::Value;

use crate::errors::{CliError, CliErrorPhase, CliExitCode};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorProvider {
    pub id: String,
    pub label: String,
    pub executor_ids: Vec<String>,
}

pub(crate) fn executor_response_error() -> CliError {
    CliError::new(
        CliErrorPhase::Executors,
        "server returned an invalid executor management response",
        CliExitCode::ConnectionFailure,
    )
}

#[derive(Debug)]
pub struct ExecutorListingEntry {
    snapshot: ExecutorSnapshot,
    original: Opaque,
}

impl Deref for ExecutorListingEntry {
    type Target = ExecutorSnapshot;

    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}

impl Serialize for ExecutorListingEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.original.serialize(serializer)
    }
}

#[derive(Deserialize)]
struct ExecutorListing {
    executors: ExecutorSnapshots,
}

pub(crate) fn executor_listing(value: &Value) -> Result<Vec<ExecutorListingEntry>, CliError> {
    let listing: ExecutorListing =
        strict_json::decode(value).map_err(|error| executor_response_error().with_cause(error))?;
    let originals = value["executors"].as_array().into_iter().flatten();
    Ok(listing
        .executors
        .into_vec()
        .into_iter()
        .zip(originals)
        .map(|(snapshot, original)| ExecutorListingEntry {
            snapshot,
            original: Opaque::from(original.clone()),
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(try_from = "ProviderAssignmentsBody")]
pub(crate) struct ExecutorProviders(Vec<ExecutorProvider>);

impl ExecutorProviders {
    pub(crate) fn into_vec(self) -> Vec<ExecutorProvider> {
        self.0
    }
}

#[derive(Deserialize)]
struct ProviderAssignmentsBody {
    providers: Vec<AssignableProvider>,
    assignments: AssignmentTable,
}

#[derive(Deserialize)]
struct AssignableProvider {
    id: SafeId,
    #[serde(deserialize_with = "non_blank_text")]
    label: String,
}

#[derive(Deserialize)]
struct AssignmentTable {
    #[expect(dead_code, reason = "the revision is validated but not printed")]
    revision: u64,
    assignments: IndexMap<String, Vec<SafeId>>,
}

fn non_blank_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if trim(&text).is_empty() {
        return Err(D::Error::custom("expected non-blank text"));
    }
    Ok(text)
}

const UNKNOWN_ASSIGNED_EXECUTOR: &str = "an assignment is keyed by text that is not an executor ID";
const REPEATED_ASSIGNMENT: &str = "an executor lists the same provider more than once";
const REPEATED_PROVIDER: &str = "a provider is listed more than once";

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct InvalidProviderAssignments(&'static str);

impl TryFrom<ProviderAssignmentsBody> for ExecutorProviders {
    type Error = InvalidProviderAssignments;

    fn try_from(body: ProviderAssignmentsBody) -> Result<Self, InvalidProviderAssignments> {
        let mut assignments = Vec::with_capacity(body.assignments.assignments.len());
        for (executor_id, providers) in body.assignments.assignments {
            if !is_executor_id_text(&executor_id) {
                return Err(InvalidProviderAssignments(UNKNOWN_ASSIGNED_EXECUTOR));
            }
            let mut assigned = HashSet::with_capacity(providers.len());
            if !providers
                .into_iter()
                .all(|provider| assigned.insert(provider.into_string()))
            {
                return Err(InvalidProviderAssignments(REPEATED_ASSIGNMENT));
            }
            assignments.push((executor_id, assigned));
        }
        let mut listed = HashSet::with_capacity(body.providers.len());
        body.providers
            .into_iter()
            .map(|provider| {
                let id = provider.id.into_string();
                if !listed.insert(id.clone()) {
                    return Err(InvalidProviderAssignments(REPEATED_PROVIDER));
                }
                let executor_ids = assignments
                    .iter()
                    .filter(|(_, assigned)| assigned.contains(id.as_str()))
                    .map(|(executor_id, _)| executor_id.clone())
                    .collect();
                Ok(ExecutorProvider {
                    id,
                    label: provider.label,
                    executor_ids,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
}
