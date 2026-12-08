use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{domain_error::as_domain_error, errors::error_metadata};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::AgentCatalogEntry,
    chat_modes::PermissionMode,
};
use garcon_execution::{
    generation_config_source::{
        AgentAuthMap, AgentReadinessEntry, AgentReadinessMap, GenerationContext,
        GenerationDiscoveryAgents, GenerationInventory, SettingsGenerationDiscovery,
        has_explicit_generation_selection, resolve_generation_context,
        resolve_generation_context_for_selection, resolve_generation_contexts_for_selections,
    },
    generation_effective::{
        resolve_effective_generation_config, resolve_effective_generation_ui_config,
        resolve_generation_ui_snapshot,
    },
    generation_limits::{
        GENERATION_PROVIDER_TIMEOUT_MS, create_generation_request_signal,
        is_generation_timeout_error,
    },
    title_model::{
        TITLE_MODEL_UNAVAILABLE_MESSAGE, resolve_automatic_title_model_query,
        resolve_on_demand_title_model_query,
    },
    types::ExecutionOperationResult,
};
use garcon_js::json;
use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::{runtime::Builder, sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

fn cases(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cases")
        .join(name)
}

fn from_field<T: Default + DeserializeOwned>(value: &Value) -> Result<T, CaseError> {
    if value.is_null() {
        return Ok(T::default());
    }
    json::from_str(&value.to_string()).map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn context_flags(input: &Value, key: &str) -> IndexMap<String, bool> {
    input
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, status)| (id.clone(), status[key] == Value::Bool(true)))
        .collect()
}

fn encode_generation_error(error: &(dyn std::error::Error + 'static)) -> Result<Value, CaseError> {
    let Some(error) = as_domain_error(error) else {
        return Err(CaseError::undeliverable(error.to_string()));
    };
    Ok(json!({
        "$":"error", "name": error.kind.name(), "message": error.message,
        "properties":{"code":error.code.as_str(),"status":error.status,"retryable":error.retryable}
    }))
}

#[test]
fn effective_generation_matches_original() {
    replay(cases("generation-effective"), |function, args| {
        let input = unknown(function, args.first())?;
        let context = GenerationContext {
            auth_by_agent: context_flags(&input["authByAgent"], "authenticated"),
            readiness_by_agent: context_flags(&input["readinessByAgent"], "ready"),
            models_by_agent: from_field(&input["modelsByAgent"])?,
            generation_by_agent: from_field(&input["generationByAgent"])?,
        };
        let persisted = &input["persisted"];
        let result = match function {
            "resolveEffectiveGenerationConfig" => {
                resolve_effective_generation_config(persisted, &context)
                    .map(|config| json!(config))
                    .map_err(Into::into)
            }
            "resolveEffectiveGenerationUiConfig" => {
                resolve_effective_generation_ui_config(persisted, &context)
            }
            "resolveGenerationUiSnapshot" => resolve_generation_ui_snapshot(persisted, &context)
                .map(|value| value.unwrap_or_else(|| json!({"$":"undefined"}))),
            _ => return Err(CaseError::unhandled(function)),
        };
        match result {
            Ok(value) => Ok(value),
            Err(error) => encode_generation_error(error.as_ref()),
        }
    });
}

#[test]
fn explicit_generation_predicate_matches_original() {
    replay(cases("generation-config-source"), |function, args| {
        if function != "hasExplicitGenerationSelection" {
            return Err(CaseError::unhandled(function));
        }
        let persisted = unknown(function, args.first())?;
        Ok(json!(has_explicit_generation_selection(&persisted)))
    });
}

#[derive(Default)]
struct Discovery {
    ready: bool,
    authenticated: bool,
    failed: bool,
    catalog_failed: bool,
    auth_gate: RefCell<Option<oneshot::Receiver<()>>>,
    catalog_gate: RefCell<Option<oneshot::Receiver<()>>>,
    auth_start: RefCell<Option<oneshot::Sender<()>>>,
    readiness_start: RefCell<Option<oneshot::Sender<()>>>,
    calls: Cell<[usize; 3]>,
}

impl Discovery {
    fn call(&self, index: usize) {
        let mut calls = self.calls.get();
        calls[index] += 1;
        self.calls.set(calls);
    }
}

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for Discovery {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        self.call(0);
        if let Some(started) = self.auth_start.borrow_mut().take() {
            let _ = started.send(());
        }
        let gate = self.auth_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.await?;
        }
        if self.failed {
            return Err("synthetic auth failure".into());
        }
        Ok(self
            .authenticated
            .then(|| {
                (
                    "synthetic".into(),
                    AgentAuthStatus {
                        authenticated: true,
                        can_reauth: true,
                        label: "Synthetic".into(),
                        source: AgentAuthSource::Cli,
                        detail: None,
                    },
                )
            })
            .into_iter()
            .collect())
    }

    async fn get_agent_readiness_map(
        &self,
        auth: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        self.call(1);
        assert_eq!(
            auth.get("synthetic").map(|entry| entry.authenticated),
            self.authenticated.then_some(true)
        );
        if let Some(started) = self.readiness_start.borrow_mut().take() {
            let _ = started.send(());
        }
        if self.failed {
            return Err("synthetic readiness failure".into());
        }
        Ok(IndexMap::from([(
            "synthetic".into(),
            AgentReadinessEntry {
                ready: self.ready,
                native_ready: false,
                endpoint_ready: self.ready,
                reason: "Synthetic".into(),
            },
        )]))
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.call(2);
        let gate = self.catalog_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.await?;
        }
        if self.failed || self.catalog_failed {
            return Err("synthetic catalog failure".into());
        }
        if self.ready {
            return Ok(json::from_str(include_str!(
                "../fixtures/generation-discovery-catalog.json"
            ))?);
        }
        Ok(Vec::new())
    }
}

#[async_trait(?Send)]
impl SettingsGenerationDiscovery for Discovery {
    fn local_generation_inventory(&self) -> ExecutionOperationResult<GenerationInventory> {
        if !self.ready {
            return Ok(GenerationInventory::new());
        }
        let entries: Vec<AgentCatalogEntry> = json::from_str(include_str!(
            "../fixtures/generation-discovery-catalog.json"
        ))?;
        Ok(entries
            .into_iter()
            .map(|entry| (entry.id, entry.generation))
            .collect())
    }

    async fn auth_for(&self, ids: &HashSet<String>) -> ExecutionOperationResult<AgentAuthMap> {
        assert_eq!(ids, &HashSet::from(["synthetic".to_owned()]));
        self.get_agent_auth_status_map().await
    }

    async fn readiness_for(
        &self,
        auth: &AgentAuthMap,
        ids: &HashSet<String>,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        assert_eq!(ids, &HashSet::from(["synthetic".to_owned()]));
        self.get_agent_readiness_map(auth).await
    }

    async fn catalog_for(&self, id: &str) -> ExecutionOperationResult<Option<AgentCatalogEntry>> {
        Ok(self
            .get_agent_catalog_entries()
            .await?
            .into_iter()
            .find(|entry| entry.id == id))
    }
}

#[test]
fn title_selection_and_budget_match_original() {
    let runtime = Builder::new_current_thread().enable_time().build().unwrap();
    let tasks = LocalSet::new();
    replay(cases("title-model"), |function, args| {
        if function != "titleModelQueryTrace" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let source = Rc::new(Discovery {
            ready: input["ready"] == Value::Bool(true),
            ..Discovery::default()
        });
        match tasks.block_on(&runtime, async {
            if input["use"] == "automatic" {
                resolve_automatic_title_model_query(source, &input["persisted"], None).await
            } else {
                resolve_on_demand_title_model_query(source, &input["persisted"], None).await
            }
        }) {
            Ok(None) => Ok(Value::Null),
            Ok(Some(query)) => {
                let selection = query.selection;
                Ok(json!({
                    "executorId": selection.executor_id, "agentId": selection.agent_id,
                    "model": selection.model, "apiProviderId": selection.api_provider_id,
                    "modelEndpointId": selection.model_endpoint_id, "modelProtocol": selection.model_protocol,
                    "thinkingMode": selection.thinking_mode, "permissionMode": PermissionMode::Default,
                    "timeoutMs": GENERATION_PROVIDER_TIMEOUT_MS, "aborted": query.signal.token().is_cancelled(),
                }))
            }
            Err(error) => encode_generation_error(error.as_ref()),
        }
    });
}

#[tokio::test]
async fn shares_one_discovery_for_automatic_selections_and_skips_the_explicit_one() {
    let discovery = Rc::new(Discovery {
        ready: true,
        authenticated: true,
        ..Discovery::default()
    });
    let explicit = json!({"agentId":"explicit","model":"configured"});
    let contexts = resolve_generation_contexts_for_selections(
        discovery.clone(),
        &[&explicit, &Value::Null, &Value::Null],
        None,
    )
    .await
    .unwrap();
    assert_eq!(contexts[0], GenerationContext::default());
    assert_eq!(contexts[1], contexts[2]);
    assert!(contexts[1].auth_by_agent["synthetic"]);
    assert!(contexts[1].readiness_by_agent["synthetic"]);
    assert_eq!(
        contexts[1].models_by_agent["synthetic"][0].value,
        "synthetic-model"
    );
    assert_eq!(
        contexts[1].generation_by_agent["synthetic"].model,
        "synthetic-model"
    );
    assert_eq!(discovery.calls.get(), [1, 1, 1]);
}

#[tokio::test]
async fn preaborts_before_discovery_and_skips_probes_for_a_saved_target() {
    let discovery = Rc::new(Discovery::default());
    let saved = json!({"agentId":"synthetic","model":"saved"});
    assert_eq!(
        resolve_generation_context_for_selection(discovery.clone(), &saved, None)
            .await
            .unwrap(),
        GenerationContext::default(),
    );
    let external = CancellationToken::new();
    external.cancel();
    let signal = create_generation_request_signal(Some(&external), GENERATION_PROVIDER_TIMEOUT_MS);
    for selection in [&saved, &Value::Null] {
        let error =
            resolve_generation_context_for_selection(discovery.clone(), selection, Some(&signal))
                .await
                .unwrap_err();
        assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
    }
    assert_eq!(discovery.calls.get(), [0, 0, 0]);
}

#[tokio::test]
async fn isolates_an_immediate_catalog_failure_without_skipping_auth_or_readiness() {
    let discovery = Discovery {
        ready: true,
        authenticated: true,
        catalog_failed: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_generation_context(&discovery).await,
        GenerationContext {
            auth_by_agent: [("synthetic".into(), true)].into(),
            readiness_by_agent: [("synthetic".into(), true)].into(),
            ..Default::default()
        }
    );
    assert_eq!(discovery.calls.get(), [1, 1, 1]);
}

#[tokio::test]
async fn reuses_the_auth_result_when_resolving_readiness() {
    let discovery = Discovery {
        ready: true,
        authenticated: true,
        ..Default::default()
    };
    let catalog: Vec<AgentCatalogEntry> = json::from_str(include_str!(
        "../fixtures/generation-discovery-catalog.json"
    ))
    .unwrap();
    let entry = catalog.into_iter().next().unwrap();
    assert_eq!(
        resolve_generation_context(&discovery).await,
        GenerationContext {
            auth_by_agent: [(entry.id.clone(), true)].into(),
            readiness_by_agent: [(entry.id.clone(), true)].into(),
            models_by_agent: [(entry.id.clone(), entry.models)].into(),
            generation_by_agent: [(entry.id, entry.generation.unwrap())].into(),
        }
    );
    assert_eq!(discovery.calls.get(), [1, 1, 1]);
}

#[tokio::test]
async fn stops_waiting_for_automatic_discovery_when_the_request_is_aborted() {
    LocalSet::new()
        .run_until(async {
            let (_release_auth, auth_gate) = oneshot::channel();
            let (_release_catalog, catalog_gate) = oneshot::channel();
            let (auth_start, auth_started) = oneshot::channel();
            let discovery = Rc::new(Discovery {
                auth_gate: RefCell::new(Some(auth_gate)),
                catalog_gate: RefCell::new(Some(catalog_gate)),
                auth_start: RefCell::new(Some(auth_start)),
                ..Default::default()
            });
            let external = CancellationToken::new();
            let signal =
                create_generation_request_signal(Some(&external), GENERATION_PROVIDER_TIMEOUT_MS);
            let result = resolve_generation_context_for_selection(
                discovery.clone(),
                &Value::Null,
                Some(&signal),
            );
            tokio::pin!(result);
            assert!(futures::poll!(result.as_mut()).is_pending());
            tokio::time::timeout(Duration::from_secs(3), auth_started)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(discovery.calls.get(), [1, 0, 1]);
            external.cancel();
            let error = tokio::time::timeout(Duration::from_secs(3), result)
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
            assert_eq!(discovery.calls.get(), [1, 0, 1]);
        })
        .await;
}

#[tokio::test]
async fn failed_probes_do_not_skip_readiness_or_escape_discovery() {
    let discovery = Discovery {
        failed: true,
        ..Discovery::default()
    };
    let context = resolve_generation_context(&discovery).await;
    assert_eq!(context, GenerationContext::default());
    assert_eq!(discovery.calls.get(), [1, 1, 1]);
}

#[tokio::test]
async fn cancellation_stops_waiting_but_does_not_cancel_an_admitted_discovery() {
    LocalSet::new()
        .run_until(async {
            for resolves in [true, false] {
                let (release, auth_gate) = oneshot::channel();
                let (auth_start, auth_started) = oneshot::channel();
                let (readiness_start, readiness_started) = oneshot::channel();
                let discovery = Rc::new(Discovery {
                    auth_gate: RefCell::new(Some(auth_gate)),
                    auth_start: RefCell::new(Some(auth_start)),
                    readiness_start: RefCell::new(Some(readiness_start)),
                    ..Discovery::default()
                });
                let external = CancellationToken::new();
                let signal = create_generation_request_signal(
                    Some(&external),
                    GENERATION_PROVIDER_TIMEOUT_MS,
                );
                let result = resolve_generation_context_for_selection(
                    discovery.clone(),
                    &Value::Null,
                    Some(&signal),
                );
                tokio::pin!(result);
                assert!(futures::poll!(result.as_mut()).is_pending());
                auth_started.await.unwrap();
                external.cancel();
                let error = result.await.unwrap_err();
                assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
                assert_eq!(discovery.calls.get(), [1, 0, 1]);
                if resolves {
                    release.send(()).unwrap();
                } else {
                    drop(release);
                }
                readiness_started.await.unwrap();
                assert_eq!(discovery.calls.get(), [1, 1, 1]);
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn external_cancellation_reaches_generation_before_a_timer_runs() {
    LocalSet::new()
        .run_until(async {
            let external = CancellationToken::new();
            let signal =
                create_generation_request_signal(Some(&external), GENERATION_PROVIDER_TIMEOUT_MS);
            external.cancel();
            assert_eq!(
                error_metadata(signal.check().unwrap_err().as_ref()).name,
                "AbortError"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn one_request_signal_uses_the_whole_generation_budget() {
    LocalSet::new()
        .run_until(async {
            let started = tokio::time::Instant::now();
            let signal = create_generation_request_signal(None, GENERATION_PROVIDER_TIMEOUT_MS);
            signal.check().unwrap();
            signal.token().cancelled().await;
            assert_eq!(
                started.elapsed(),
                Duration::from_millis(GENERATION_PROVIDER_TIMEOUT_MS)
            );
            let error = signal.check().unwrap_err();
            assert_eq!(error_metadata(error.as_ref()).name, "TimeoutError");
            assert!(is_generation_timeout_error(error.as_ref()));
        })
        .await;
}

// The warning goes to the process console, so the parent below starts this
// test once per configuration and reads what the child printed.
#[test]
fn title_model_warning_child() {
    let Ok(input) = std::env::var("GARCON_TITLE_MODEL_WARNING_INPUT") else {
        return;
    };
    let input: Value = json::from_str(&input).unwrap();
    let runtime = Builder::new_current_thread().enable_time().build().unwrap();
    LocalSet::new().block_on(&runtime, async {
        let source = Rc::new(Discovery::default());
        let query = if input["use"] == "automatic" {
            resolve_automatic_title_model_query(source, &input["persisted"], None).await
        } else {
            resolve_on_demand_title_model_query(source, &input["persisted"], None).await
        };
        assert!(query.unwrap().is_none());
    });
}

#[test]
fn warns_about_a_missing_automatic_title_model_only_when_generation_is_enabled() {
    for (persisted, usage) in [
        (json!({}), "automatic"),
        (json!({"enabled": false}), "automatic"),
        (json!({"enabled": true}), "on-demand"),
        (json!({"enabled": true}), "automatic"),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "generation_config::title_model_warning_child",
                "--nocapture",
            ])
            .env(
                "GARCON_TITLE_MODEL_WARNING_INPUT",
                json!({"persisted": persisted, "use": usage}).to_string(),
            )
            .env("GARCON_LOG_LEVEL", "info")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let warns = usage == "automatic" && persisted["enabled"] == Value::Bool(true);
        garcon_cases::child_test::assert_one_passing_test(&output);
        assert_eq!(
            text.matches(TITLE_MODEL_UNAVAILABLE_MESSAGE).count(),
            usize::from(warns),
            "{persisted} {usage}: {text}"
        );
    }
}
