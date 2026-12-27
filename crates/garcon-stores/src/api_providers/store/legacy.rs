use std::collections::HashSet;

use garcon_base::sensitive::SensitiveString;
use garcon_js::Clock;
use indexmap::IndexMap;
use serde_json::Value;

use super::{
    EndpointParts, Result, SNAPSHOT_VERSION, Snapshot, StoredHeaderValue, StoredProviderParts,
    api_key_slot, assert_unique_ids, header_slot, is_valid_header_value, legacy_seed,
    normalize_endpoint_parts, normalize_header_name, normalize_stored_provider, template_headers,
    type_error,
};
use crate::credentials::{CommittedOwner, CredentialCandidate, CredentialStore};

pub(in crate::api_providers) struct LegacySnapshot {
    legacy_provider_ids: Vec<String>,
    providers: Vec<StoredProviderParts<LegacyEndpoint>>,
}

pub(in crate::api_providers) struct LegacyEndpoint {
    parts: EndpointParts,
    api_key: SensitiveString,
    headers: Vec<(String, SensitiveString)>,
}

pub(super) fn normalize(
    raw: &Value,
    providers: &[Value],
    first_version: bool,
    clock: &dyn Clock,
) -> Result<LegacySnapshot> {
    let normalized = providers
        .iter()
        .map(|raw| {
            let parts = normalize_stored_provider(raw, clock, normalize_endpoint)?;
            assert_headers(&parts)?;
            Ok(parts)
        })
        .collect::<Result<Vec<_>>>()?;
    assert_unique_ids(normalized.iter().map(|provider| {
        (
            provider.id.as_str(),
            provider
                .endpoints
                .iter()
                .map(|endpoint| endpoint.parts.id.as_str())
                .collect(),
        )
    }))?;
    let legacy_provider_ids = if first_version {
        normalized.iter().map(|entry| entry.id.clone()).collect()
    } else {
        legacy_seed(raw, providers)?
    };
    Ok(LegacySnapshot {
        legacy_provider_ids,
        providers: normalized,
    })
}

fn normalize_endpoint(raw: &Value) -> Result<LegacyEndpoint> {
    let malformed = || type_error("Invalid API provider credential");
    if ["apiKeyCredential", "headerCredentials"]
        .iter()
        .any(|field| raw.get(field).is_some())
    {
        return Err(type_error(
            "Credential references require API provider state version 3",
        ));
    }
    let headers = match raw.get("headers") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(headers)) => headers
            .iter()
            .map(|(name, value)| match value {
                Value::String(value) => Ok((name.clone(), SensitiveString::new(value.to_owned()))),
                _ => Err(malformed()),
            })
            .collect::<Result<_>>()?,
        Some(_) => return Err(malformed()),
    };
    let api_key = match raw.get("apiKey") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(key)) => key.to_owned(),
        Some(_) => return Err(malformed()),
    };
    Ok(LegacyEndpoint {
        parts: normalize_endpoint_parts(raw)?,
        api_key: SensitiveString::new(api_key),
        headers,
    })
}

fn private_headers<'a>(
    provider: &StoredProviderParts<LegacyEndpoint>,
    endpoint: &'a LegacyEndpoint,
) -> impl Iterator<Item = &'a (String, SensitiveString)> {
    let public = template_headers(endpoint.parts.protocol, provider.template_id);
    endpoint
        .headers
        .iter()
        .filter(move |(name, value)| public.get(name).map(String::as_str) != Some(value.expose()))
}

fn assert_headers(provider: &StoredProviderParts<LegacyEndpoint>) -> Result<()> {
    for endpoint in &provider.endpoints {
        let mut names = HashSet::new();
        for (name, value) in private_headers(provider, endpoint) {
            if !names.insert(normalize_header_name(name)?) || !is_valid_header_value(value.expose())
            {
                return Err(type_error("Invalid API provider header"));
            }
        }
    }
    Ok(())
}

impl LegacySnapshot {
    pub(in crate::api_providers) async fn extract(
        self,
        credentials: &CredentialStore,
        owner: &CommittedOwner<'_>,
    ) -> Result<(Snapshot, Vec<CredentialCandidate>)> {
        let mut candidates = Vec::new();
        match self.extract_into(credentials, &mut candidates).await {
            Ok(snapshot) => Ok((snapshot, candidates)),
            Err(error) => {
                let _ = credentials
                    .discard_if_current(owner, super::release(candidates))
                    .await;
                Err(error)
            }
        }
    }

    async fn extract_into(
        self,
        credentials: &CredentialStore,
        candidates: &mut Vec<CredentialCandidate>,
    ) -> Result<Snapshot> {
        let mut api_providers = Vec::with_capacity(self.providers.len());
        for provider in self.providers {
            let mut endpoints = Vec::with_capacity(provider.endpoints.len());
            for endpoint in &provider.endpoints {
                let api_key = if endpoint.api_key.is_empty() {
                    None
                } else {
                    let candidate = credentials
                        .create(
                            &api_key_slot(&provider.id, &endpoint.parts.id),
                            &endpoint.api_key,
                        )
                        .await?;
                    let reference = candidate.reference().clone();
                    candidates.push(candidate);
                    Some(reference)
                };
                let mut headers = IndexMap::new();
                for (name, value) in private_headers(&provider, endpoint) {
                    let name = normalize_header_name(name)?;
                    let value = if value.is_empty() {
                        StoredHeaderValue::Empty
                    } else {
                        let candidate = credentials
                            .create(&header_slot(&provider.id, &endpoint.parts.id, &name), value)
                            .await?;
                        let reference = candidate.reference().clone();
                        candidates.push(candidate);
                        StoredHeaderValue::Credential(reference)
                    };
                    headers.insert(name, value);
                }
                endpoints.push((api_key, headers));
            }
            let mut extracted = endpoints.into_iter();
            api_providers.push(provider.into_provider(|endpoint| {
                let (api_key, headers) = extracted.next().unwrap_or_default();
                endpoint.parts.into_endpoint(api_key, headers)
            }));
        }
        Ok(Snapshot {
            version: SNAPSHOT_VERSION,
            legacy_provider_ids: self.legacy_provider_ids,
            api_providers,
        })
    }
}
