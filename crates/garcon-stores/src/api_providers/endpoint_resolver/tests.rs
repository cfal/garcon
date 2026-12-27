use garcon_base::reference_retention::{ReferenceLease, RetainReferences};

use garcon_cases::{CaseError, markers, replay};
use garcon_interface::{diagnostics::error_metadata, domain_error::as_domain_error};
use garcon_js::SystemClock;
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet};

use super::*;
use crate::api_providers::assignments::ApiProviderAssignmentStore;
use crate::api_providers::store::{
    ApiProviderStore, UpdateApiProviderEndpointInput, UpdateApiProviderInput,
};

const REMOTE: &str = "11111111-1111-4111-8111-111111111111";

struct Fixture {
    resolver: ApiProviderEndpointResolver,
    access: Rc<ApiProviderAccess>,
    _root: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().to_str().unwrap();
    fs::write(
        root.path().join("api-providers.json"),
        include_bytes!("../../../tests/fixtures/api-provider-endpoint-resolver.json"),
    )
    .await
    .unwrap();
    fs::write(
        root.path().join("api-provider-assignments.json"),
        json!({"version":1,"revision":0,"assignments":{
            "local":["acme"], (REMOTE):["acme","remote_only"]
        }})
        .to_string(),
    )
    .await
    .unwrap();
    let store = ApiProviderStore::open(directory, Rc::new(SystemClock))
        .await
        .unwrap();
    let assignments = ApiProviderAssignmentStore::open(directory).await.unwrap();
    let access = ApiProviderAccess::new(
        store,
        assignments,
        Rc::new(|id| matches!(id, "local" | REMOTE)),
    );
    let resolver = ApiProviderEndpointResolver::new(
        access.clone(),
        Rc::new(|agent, executor| {
            if executor == REMOTE || matches!(agent, "claude" | "direct-anthropic-compatible") {
                Ok(vec![ApiProtocol::AnthropicMessages])
            } else if matches!(
                agent,
                "codex" | "direct-openai-compatible" | "direct-openai-responses-compatible"
            ) {
                Ok(vec![ApiProtocol::OpenAiCompatible])
            } else {
                Ok(Vec::new())
            }
        }),
    );
    Fixture {
        resolver,
        access,
        _root: root,
    }
}

fn selection_input<'a>(
    agent: &'a str,
    executor: Option<&'a str>,
    model: &'a str,
    provider: &'a str,
    endpoint: &'a str,
) -> ModelSelectionInput<'a> {
    ModelSelectionInput {
        executor_id: executor,
        agent_id: Some(agent),
        model,
        api_provider_id: Some(provider),
        model_endpoint_id: Some(endpoint),
    }
}

fn domain_code(error: Result<impl Sized>) -> ErrorCode {
    let error: Box<dyn std::error::Error> = error.err().unwrap().into();
    as_domain_error(error.as_ref()).unwrap().code
}

#[tokio::test]
async fn uses_endpoint_scoped_options_and_resolves_raw_models_for_both_protocols() {
    let Fixture { resolver, .. } = fixture().await;
    for (agent, endpoint_name, raw, protocol, supports_images) in [
        (
            "direct-openai-compatible",
            "acme_openai",
            "acme-code",
            ApiProtocol::OpenAiCompatible,
            false,
        ),
        (
            "direct-anthropic-compatible",
            "acme_anthropic",
            "acme-claude",
            ApiProtocol::AnthropicMessages,
            true,
        ),
    ] {
        let options = resolver.get_model_options(agent, None).unwrap();
        assert_eq!(options.len(), 2);
        let first = &options[0];
        assert_eq!(first.value, format!("{endpoint_name}:{raw}"));
        assert_eq!(first.api_provider_id.as_deref(), Some("acme"));
        assert_eq!(first.endpoint_id.as_deref(), Some(endpoint_name));
        assert_eq!(first.raw_model.as_deref(), Some(raw));
        assert_eq!(first.protocol, Some(protocol));
        assert_eq!(first.supports_images, Some(supports_images));
        let selection = resolver
            .resolve_selection(selection_input(
                agent,
                None,
                &first.value,
                "acme",
                endpoint_name,
            ))
            .unwrap();
        assert_eq!(selection.model, raw);
        assert!(!selection.is_local);
        assert_eq!(
            resolver
                .resolve_endpoint_reference(&selection)
                .unwrap()
                .unwrap()
                .endpoint
                .id,
            endpoint_name
        );
    }
    assert_eq!(
        resolver
            .get_model_options("direct-openai-responses-compatible", None)
            .unwrap()
            .len(),
        2
    );
    let remote = resolver.get_model_options("codex", Some(REMOTE)).unwrap();
    assert_eq!(remote.len(), 3);
    assert_eq!(remote[2].value, "remote_anthropic:llama:latest");
    assert_eq!(remote[2].supports_images, Some(true));
    assert_eq!(remote[2].label, "Remote: Raw alias");
    assert_eq!(
        domain_code(resolver.get_model_options("codex", Some("not-configured"))),
        ErrorCode::EXECUTOR_NOT_FOUND
    );
}

#[tokio::test]
async fn literal_routed_models_win_over_qualified_aliases_in_either_order() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                resolver,
                access,
                _root,
            } = fixture().await;
            let plain = "gpt-6.3-astra";
            let literal = "acme_openai:gpt-6.3-astra";
            let qualified_literal = "acme_openai:acme_openai:gpt-6.3-astra";
            let alias = "acme_openai:astra-alias";
            let qualified = "acme_openai:competing-raw";
            let model = |id: &str, is_local| -> AgentModelOption {
                serde_json::from_value(json!({"value":id,"label":id,"isLocal":is_local})).unwrap()
            };
            let models = [
                model(plain, false),
                model(literal, true),
                AgentModelOption {
                    raw_model: Some(plain.into()),
                    ..model(alias, false)
                },
                model("competing-raw", false),
                AgentModelOption {
                    raw_model: Some("value-winner".into()),
                    ..model(qualified, true)
                },
            ];
            for models in [models.to_vec(), models.into_iter().rev().collect()] {
                access
                    .store
                    .update_api_provider(
                        "acme".into(),
                        UpdateApiProviderInput {
                            endpoint: Some(UpdateApiProviderEndpointInput {
                                id: Some("acme_openai".into()),
                                models: Some(models),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                for (requested, raw, local) in [
                    (plain, plain, false),
                    (literal, literal, true),
                    (qualified_literal, literal, true),
                    (alias, plain, false),
                    (qualified, "value-winner", true),
                ] {
                    let input = selection_input("codex", None, requested, "acme", "acme_openai");
                    let selected = resolver.resolve_selection(input).unwrap();
                    assert_eq!(selected.model, raw);
                    assert_eq!(selected.is_local, local);
                    let previous = resolver
                        .describe_previous(PreviousModelSelectionInput {
                            model: requested,
                            api_provider_id: input.api_provider_id,
                            model_endpoint_id: input.model_endpoint_id,
                        })
                        .unwrap();
                    assert_eq!(previous.model, requested);
                    assert_eq!(previous.endpoint.unwrap().model, raw);
                    assert_eq!(previous.is_local, local);
                }
            }
        })
        .await;
}

#[tokio::test]
async fn blank_keys_stay_reference_only_and_protocol_errors_keep_their_class() {
    let Fixture { resolver, .. } = fixture().await;
    for (agent, endpoint_name) in [
        ("codex", "acme_openai_blank"),
        ("claude", "acme_anthropic_blank"),
    ] {
        let selected = format!("{endpoint_name}:llama3");
        let selection = resolver
            .resolve_selection(selection_input(
                agent,
                None,
                &selected,
                "acme",
                endpoint_name,
            ))
            .unwrap();
        assert!(selection.is_local);
        assert_eq!(selection.model, "llama3");
        let endpoint = serde_json::to_value(&selection.endpoint).unwrap();
        assert_eq!(endpoint["credential"]["revision"], 3);
        assert!(endpoint.get("apiKey").is_none());
        assert!(endpoint.get("env").is_none());
        assert_eq!(endpoint["headers"], json!({}));
    }
    for agent in ["claude", "direct-anthropic-compatible"] {
        let error: Box<dyn std::error::Error> = resolver
            .resolve_selection(selection_input(
                agent,
                None,
                "acme-code",
                "acme",
                "acme_openai",
            ))
            .err()
            .unwrap()
            .into();
        let typed = error.downcast_ref::<ModelSelectionError>().unwrap();
        assert_eq!(typed.code, ModelSelectionErrorCode::EndpointNotExposed);
        assert_eq!(typed.diagnostic_metadata().name, "ModelSelectionError");
    }
}

#[tokio::test]
async fn an_unknown_executor_catalog_answers_its_own_error_and_a_known_one_still_refuses() {
    let Fixture { access, .. } = fixture().await;
    let resolver = ApiProviderEndpointResolver::new(
        access,
        Rc::new(|_, executor| {
            if executor == REMOTE {
                Err(DomainError::new(
                    ErrorCode::EXECUTOR_UNAVAILABLE,
                    "Executor is unavailable",
                    503,
                    true,
                ))
            } else {
                Ok(Vec::new())
            }
        }),
    );
    let remote = || selection_input("codex", Some(REMOTE), "acme-code", "acme", "acme_openai");
    for result in [
        resolver.resolve_selection(remote()).map(drop),
        resolver.model_supports_images(remote()).map(drop),
        resolver.get_model_options("codex", Some(REMOTE)).map(drop),
    ] {
        let error: Box<dyn std::error::Error> = result.unwrap_err().into();
        assert!(!error.is::<ModelSelectionError>());
        let unavailable = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(
            (
                unavailable.code,
                unavailable.message.as_str(),
                unavailable.status,
                unavailable.retryable
            ),
            (
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Executor is unavailable",
                503,
                true
            )
        );
    }
    let error: Box<dyn std::error::Error> = resolver
        .resolve_selection(selection_input(
            "codex",
            None,
            "acme-code",
            "acme",
            "acme_openai",
        ))
        .unwrap_err()
        .into();
    let refused = error.downcast_ref::<ModelSelectionError>().unwrap();
    assert_eq!(refused.code, ModelSelectionErrorCode::EndpointNotExposed);
    assert_eq!(
        refused.message,
        "openai-compatible endpoint cannot be used with codex."
    );
    assert!(
        resolver
            .get_model_options("codex", None)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn reference_resolution_rechecks_assignment_revision_and_historical_classification() {
    LocalSet::new()
        .run_until(async {
            let Fixture {
                resolver,
                access,
                _root,
            } = fixture().await;
            let input = selection_input(
                "codex",
                Some(REMOTE),
                "option",
                "remote_only",
                "remote_anthropic",
            );
            let captured = resolver.resolve_selection(input).unwrap();
            assert_eq!(captured.model, "llama:latest");
            assert_eq!(
                resolver
                    .resolve_endpoint_reference(&captured)
                    .unwrap()
                    .unwrap()
                    .api_provider
                    .revision,
                1
            );
            let mut missing_credential = captured.clone();
            missing_credential.endpoint.as_mut().unwrap().credential = None;
            assert_eq!(
                domain_code(resolver.resolve_endpoint_reference(&missing_credential)),
                ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
            );
            let mut metadata_only = captured.clone();
            metadata_only.endpoint = None;
            assert!(
                resolver
                    .resolve_endpoint_reference(&metadata_only)
                    .unwrap()
                    .is_some()
            );
            access
                .store
                .update_api_provider(
                    "remote_only".into(),
                    UpdateApiProviderInput {
                        revision: Some(1),
                        endpoint: Some(UpdateApiProviderEndpointInput {
                            api_key: Some(crate::credentials::CredentialEdit::Replace(
                                garcon_base::sensitive::SensitiveString::new(
                                    "NewSyntheticKey".into(),
                                ),
                            )),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                domain_code(resolver.resolve_endpoint_reference(&captured)),
                ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
            );
            assert_eq!(
                resolver
                    .resolve_endpoint_reference(&metadata_only)
                    .unwrap()
                    .unwrap()
                    .api_provider
                    .revision,
                2
            );
            let fresh = resolver.resolve_selection(input).unwrap();
            let retain: RetainReferences = Rc::new(|next, current| {
                assert_eq!(next, [REMOTE]);
                assert!(current.is_empty());
                Ok(ReferenceLease::new(|| {}))
            });
            access.assignments.bind_executor_retention(retain).unwrap();
            access
                .unassign(REMOTE.into(), "remote_only".into(), None)
                .await
                .unwrap();
            assert_eq!(
                domain_code(resolver.resolve_endpoint_reference(&fresh)),
                ErrorCode::API_PROVIDER_UNAVAILABLE
            );
            let historic = resolver
                .describe_previous(PreviousModelSelectionInput {
                    model: "remote_anthropic:llama:latest",
                    api_provider_id: Some("remote_only"),
                    model_endpoint_id: Some("remote_anthropic"),
                })
                .unwrap();
            assert!(historic.is_local);
            assert!(historic.executor_id.is_none());
            assert_eq!(historic.model, "remote_anthropic:llama:latest");
            assert!(
                assert_same_api_provider_boundary(
                    &historic,
                    &ResolvedModelSelection::native("native")
                )
                .is_err()
            );
        })
        .await;
}

fn case_error(error: impl Into<Box<dyn std::error::Error>>) -> CaseError {
    let error: Box<dyn std::error::Error> = error.into();
    if let Some(error) = error.downcast_ref::<ModelSelectionError>() {
        let metadata = error.diagnostic_metadata();
        return CaseError::new(metadata.name, &error.message)
            .with_property("code", error.code.as_str());
    }
    let mut outcome = CaseError::new(error_metadata(error.as_ref()).name, error.to_string());
    if let Some(domain) = as_domain_error(error.as_ref()) {
        outcome = outcome
            .with_property("code", domain.code.as_str())
            .with_property("status", domain.status)
            .with_property("retryable", domain.retryable);
    }
    outcome
}

#[tokio::test]
async fn resolves_the_recorded_original_cases() {
    let owner = fixture().await;
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/api-provider-endpoint-resolver"
        ),
        |function, args| {
            if function == "assertSameApiProviderBoundary" {
                let selection = |index| {
                    let local = args
                        .get(index)
                        .and_then(Value::as_bool)
                        .ok_or_else(|| CaseError::undeliverable("expected locality flag"))?;
                    let mut selection = ResolvedModelSelection::native("fixture");
                    selection.is_local = local;
                    Ok(selection)
                };
                return assert_same_api_provider_boundary(&selection(0)?, &selection(1)?)
                    .map(|()| markers::undefined())
                    .map_err(case_error);
            }
            let body = args
                .first()
                .ok_or_else(|| CaseError::undeliverable("expected selection input"))?;
            let model = body["model"]
                .as_str()
                .ok_or_else(|| CaseError::undeliverable("expected model string"))?;
            let input = ModelSelectionInput {
                executor_id: body["executorId"].as_str(),
                agent_id: body["agentId"].as_str(),
                model,
                api_provider_id: body["apiProviderId"].as_str(),
                model_endpoint_id: body["modelEndpointId"].as_str(),
            };
            let resolver = &owner.resolver;
            let result = match function {
                "resolveSelection" => resolver
                    .resolve_selection(input)
                    .map(|selection| json!(selection)),
                "describePrevious" => resolver
                    .describe_previous(PreviousModelSelectionInput {
                        model: input.model,
                        api_provider_id: input.api_provider_id,
                        model_endpoint_id: input.model_endpoint_id,
                    })
                    .map(|selection| json!(selection)),
                "modelSupportsImages" => resolver
                    .model_supports_images(input)
                    .map(|supported| json!(supported)),
                _ => return Err(CaseError::unhandled(function)),
            };
            result.map_err(case_error)
        },
    );
}
