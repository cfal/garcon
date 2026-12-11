use std::{collections::HashSet, ops::Deref};

use garcon_contract::{
    api_providers::is_api_provider_id,
    executors::{ExecutorSnapshot, is_executor_id, parse_executors},
};
use garcon_js::{
    is_safe_integer,
    json::{Opaque, as_number},
    trim,
};
use serde::{Serialize, Serializer};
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

pub(crate) fn executor_snapshots(value: &Value) -> Result<Vec<ExecutorListingEntry>, CliError> {
    let raw = &value["executors"];
    let values = raw.as_array().ok_or_else(executor_response_error)?;
    let snapshots = parse_executors(raw).ok_or_else(executor_response_error)?;
    Ok(snapshots
        .into_iter()
        .zip(values)
        .map(|(snapshot, value)| ExecutorListingEntry {
            snapshot,
            original: Opaque::from(value.clone()),
        })
        .collect())
}

pub(crate) fn executor_providers(value: &Value) -> Result<Vec<ExecutorProvider>, CliError> {
    let providers = value
        .get("providers")
        .and_then(Value::as_array)
        .ok_or_else(executor_response_error)?;
    let assignments = &value["assignments"];
    if !as_number(&assignments["revision"])
        .is_some_and(|value| is_safe_integer(value) && value >= 0.0)
    {
        return Err(executor_response_error());
    }
    let assignments = assignments["assignments"]
        .as_object()
        .ok_or_else(executor_response_error)?;
    let mut parsed_assignments = Vec::new();
    for (id, providers) in assignments {
        if !is_executor_id(&Value::String(id.clone())) {
            return Err(executor_response_error());
        }
        let providers = providers.as_array().ok_or_else(executor_response_error)?;
        let mut seen = HashSet::new();
        for provider in providers {
            let id = provider
                .as_str()
                .filter(|_| is_api_provider_id(provider))
                .ok_or_else(executor_response_error)?;
            if !seen.insert(id) {
                return Err(executor_response_error());
            }
        }
        parsed_assignments.push((id, seen));
    }
    let mut seen = HashSet::new();
    providers
        .iter()
        .map(|provider| {
            let id = provider["id"]
                .as_str()
                .filter(|_| is_api_provider_id(&provider["id"]))
                .ok_or_else(executor_response_error)?;
            let label = provider["label"]
                .as_str()
                .filter(|label| !trim(label).is_empty())
                .ok_or_else(executor_response_error)?;
            if !seen.insert(id) {
                return Err(executor_response_error());
            }
            let executor_ids = parsed_assignments
                .iter()
                .filter(|(_, providers)| providers.contains(id))
                .map(|(id, _)| (*id).clone())
                .collect();
            Ok(ExecutorProvider {
                id: id.into(),
                label: label.into(),
                executor_ids,
            })
        })
        .collect()
}
