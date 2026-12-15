use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_base::log::create_logger;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope, chat_command_contracts::PermissionDecisionPayload,
    chat_modes::ThinkingMode, usage::UsageReadRequest,
};
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_interface::{
    abort_signal::AbortSignal,
    cli_updates::AgentCliUpdateStatusRequest,
    errors::{AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode},
    integration::AgentIntegration,
    producer::AgentPermissionRespondRequest,
    resources::{
        AgentPermissionResponseKind, AgentResourceScope, ExecutorCallOptions, ExecutorResult,
        create_agent_resource_ref,
    },
    services::AgentSingleQueryRequest,
    usage_history::AgentUsageReadRequest,
};
use garcon_js::{
    Number,
    json::{Opaque, from_str},
};
use garcon_link::{
    rpc_lane::RpcLane,
    rpc_protocol::{IntegrationManifest, NULLABLE_AGENT_FACETS, RpcMethod},
};
use serde_json::{Value, json};
use tokio::{task::LocalSet, time};
use tokio_util::sync::CancellationToken;

use super::{
    remote_agent_integration::RemoteAgentIntegration,
    remote_client_worker_fixture::{Answer, EXECUTOR, Worker, reply},
};

const FACET_COUNT: usize = NULLABLE_AGENT_FACETS.len();

fn manifest(capabilities: &[&str]) -> IntegrationManifest {
    let capabilities: serde_json::Map<String, Value> = capabilities
        .iter()
        .map(|name| ((*name).to_owned(), json!(true)))
        .collect();
    from_str(
        &json!({
            "descriptor": {
                "id": "fixture", "label": "Fixture", "icon": null,
                "supportedPermissionModes": [], "supportedThinkingModes": [],
                "supportsImages": false, "supportsProjectPathUpdate": true,
                "requiresNativePathForProjectPathUpdate": false,
                "supportedEndpointProtocols": [], "configuration": [],
            },
            "scope": {"executorId": EXECUTOR, "instanceId": "worker", "integrationId": "fixture"},
            "settings": {"descriptors": [], "defaults": {"ownerId": "fixture", "schemaVersion": 1, "values": {}}},
            "attachments": null,
            "capabilities": capabilities,
            "literalExecution": null,
            "authMethods": {"launchLogin": true, "completeLogin": false, "loginStatus": true},
            "singleQueryRunsToolsWithoutPermission": true,
        })
        .to_string(),
    )
    .unwrap()
}

fn integration(worker: &Worker, capabilities: &[&str]) -> Rc<RemoteAgentIntegration> {
    RemoteAgentIntegration::new(
        manifest(capabilities),
        worker.sessions.clone(),
        Rc::new(create_logger("fixture")),
    )
    .unwrap()
}

fn facets(api: &AgentIntegration) -> [bool; FACET_COUNT] {
    [
        api.readiness.is_some(),
        api.auth.is_some(),
        api.commands.is_some(),
        api.compaction.is_some(),
        api.forking.is_some(),
        api.steering.is_some(),
        api.endpoints.is_some(),
        api.single_query.is_some(),
        api.native_history_import.is_some(),
        api.native_availability.is_some(),
        api.native_activity.is_some(),
        api.native_sessions.is_some(),
        api.configuration_validation.is_some(),
        api.session_configuration.is_some(),
        api.project_path_updates.is_some(),
        api.usage_history.is_some(),
        api.cli_updates.is_some(),
    ]
}

fn settings() -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: "fixture".into(),
        schema_version: 1,
        values: Opaque::from_value(json!({})),
    }
}

fn hold_and_time(cancelled_at: Rc<Cell<Option<time::Instant>>>) -> Answer {
    Rc::new(move |_, _, signal| {
        let cancelled_at = cancelled_at.clone();
        Box::pin(async move {
            signal.cancelled().await;
            cancelled_at.set(Some(time::Instant::now()));
            Ok(None)
        })
    })
}

fn integration_error<T>(result: ExecutorResult<T>) -> (AgentIntegrationErrorCode, String) {
    let error = result.err().expect("the call fails");
    let error = error
        .downcast_ref::<AgentIntegrationError>()
        .unwrap_or_else(|| panic!("not an integration error: {error}"));
    (error.code, error.message.clone())
}

#[tokio::test]
async fn optional_facets_follow_the_manifest_capabilities() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!(null)));
            assert_eq!(
                facets(&integration(&worker, &[]).api()),
                [false; FACET_COUNT]
            );
            let api = integration(&worker, NULLABLE_AGENT_FACETS).api();
            assert_eq!(facets(&api), [true; FACET_COUNT]);
            let logins = api.auth.as_ref().unwrap().login_capabilities();
            assert_eq!(
                (
                    logins.launch_login.is_some(),
                    logins.complete_login.is_some(),
                    logins.login_status.is_some()
                ),
                (true, false, true)
            );
            assert!(
                api.single_query
                    .as_ref()
                    .unwrap()
                    .runs_tools_without_permission()
            );
            assert!(worker.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn calls_name_the_integration_and_start_is_sent_only_while_stopped() {
    LocalSet::new()
        .run_until(async {
            let answer: Answer = Rc::new(|method, request, _| {
                let reply = if method == RpcMethod::SettingsMigrate.as_str() {
                    let mut migrated = request.clone();
                    migrated["schemaVersion"] = json!(2);
                    migrated
                } else {
                    Value::Null
                };
                Box::pin(async move { Ok(Some(Opaque::from_value(reply))) })
            });
            let worker = Worker::new(answer);
            let api = integration(&worker, &[]).api();
            api.lifecycle.start().await.unwrap();
            api.lifecycle.start().await.unwrap();
            api.lifecycle.stop().await.unwrap();
            api.lifecycle.start().await.unwrap();
            let migrated = api.settings.migrate(settings()).await.unwrap();
            assert_eq!(migrated.schema_version, 2);
            let calls = worker.calls.borrow();
            assert_eq!(
                calls.iter().map(|call| call.method).collect::<Vec<_>>(),
                [
                    RpcMethod::LifecycleStart,
                    RpcMethod::LifecycleStop,
                    RpcMethod::LifecycleStart,
                    RpcMethod::SettingsMigrate,
                ]
            );
            assert!(calls.iter().all(|call| call.integration_id == "fixture"));
            assert!(calls.iter().all(|call| call.lane == RpcLane::Primary));
            assert_eq!(calls[0].request, Value::Null);
            assert_eq!(
                calls[3].request,
                json!({"ownerId": "fixture", "schemaVersion": 1.0, "values": {}})
            );
        })
        .await;
}

#[tokio::test]
async fn a_replacement_session_restarts_only_a_started_integration() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!(null)));
            let remote = integration(&worker, &[]);
            let backing = worker
                .sessions
                .current(RpcLane::Primary)
                .borrow()
                .clone()
                .unwrap();
            remote
                .initialize_replacement(&backing, false)
                .await
                .unwrap();
            assert!(worker.calls.borrow().is_empty());
            remote.initialize_replacement(&backing, true).await.unwrap();
            remote
                .initialize_replacement(&backing, false)
                .await
                .unwrap();
            assert_eq!(worker.calls.borrow().len(), 2);
            remote.api().lifecycle.stop().await.unwrap();
            remote
                .initialize_replacement(&backing, false)
                .await
                .unwrap();
            assert_eq!(
                worker
                    .calls
                    .borrow()
                    .iter()
                    .map(|call| call.method)
                    .collect::<Vec<_>>(),
                [
                    RpcMethod::LifecycleStart,
                    RpcMethod::LifecycleStart,
                    RpcMethod::LifecycleStop,
                ]
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn permission_responses_take_only_a_positive_bounded_timeout() {
    LocalSet::new()
        .run_until(async {
            let request = || AgentPermissionRespondRequest {
                response: create_agent_resource_ref(
                    AgentResourceScope {
                        executor_id: EXECUTOR.into(),
                        instance_id: "worker".into(),
                        integration_id: "fixture".into(),
                    },
                    AgentPermissionResponseKind::PermissionResponse,
                    || "response".into(),
                ),
                decision: PermissionDecisionPayload {
                    allow: true,
                    always_allow: None,
                    response: None,
                },
            };
            let cancelled_at = Rc::new(Cell::new(None));
            let worker = Worker::new(hold_and_time(cancelled_at.clone()));
            let api = integration(&worker, &[]).api();
            for timeout in [0.0, -1.0, 1.5, f64::INFINITY, f64::NAN] {
                let error = api
                    .permissions
                    .respond(
                        request(),
                        Some(ExecutorCallOptions {
                            timeout_ms: Some(timeout),
                            ..Default::default()
                        }),
                    )
                    .await
                    .err()
                    .unwrap();
                assert!(
                    error
                        .to_string()
                        .contains("Permission timeout must be a positive safe integer"),
                    "{error}"
                );
            }
            assert!(worker.calls.borrow().is_empty());

            let started = time::Instant::now();
            let result = api
                .permissions
                .respond(
                    request(),
                    Some(ExecutorCallOptions {
                        timeout_ms: Some(1e9),
                        ..Default::default()
                    }),
                )
                .await;
            assert!(result.is_err());
            assert_eq!(
                worker.calls.borrow()[0].method,
                RpcMethod::PermissionsRespond
            );
            assert_eq!(worker.calls.borrow()[0].request["decision"]["allow"], true);
            time::sleep(Duration::from_millis(1)).await;
            let waited = cancelled_at.get().expect("the worker call is cancelled") - started;
            assert!(
                waited >= Duration::from_secs(20) && waited < Duration::from_secs(21),
                "{waited:?}"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn single_queries_refuse_invalid_timeouts_and_add_a_grace_to_valid_ones() {
    LocalSet::new()
        .run_until(async {
            let query = |timeout_ms| AgentSingleQueryRequest {
                prompt: "Summarise".into(),
                model: "fixture".into(),
                thinking_mode: ThinkingMode::None,
                timeout_ms,
                settings: settings(),
                endpoint: None,
                signal: AbortSignal::new(),
            };
            let cancelled_at = Rc::new(Cell::new(None));
            let worker = Worker::new(hold_and_time(cancelled_at.clone()));
            let api = integration(&worker, &["singleQuery"]).api();
            let single_query = api.single_query.as_ref().unwrap();
            for invalid in [
                Number(0.0),
                Number(-5.0),
                Number(f64::from(i32::MAX) - 29_999.0),
                Number(f64::from(i32::MAX)),
            ] {
                let error = single_query.run(query(Some(invalid))).await.err().unwrap();
                let error = as_agent_call_error(error.as_ref()).unwrap();
                assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
                assert_eq!(error.message, "Single-query timeout is invalid");
            }
            assert!(worker.calls.borrow().is_empty());

            for (timeout, seconds) in [(Some(Number(1_000.0)), 31), (None, 150)] {
                cancelled_at.set(None);
                let started = time::Instant::now();
                assert!(single_query.run(query(timeout)).await.is_err());
                {
                    let calls = worker.calls.borrow();
                    let call = calls.last().unwrap();
                    assert_eq!(call.method, RpcMethod::SingleQueryRun);
                    assert_eq!(call.request["prompt"], "Summarise");
                }
                time::sleep(Duration::from_millis(1)).await;
                let waited = cancelled_at.get().expect("the worker call is cancelled") - started;
                assert!(
                    waited >= Duration::from_secs(seconds)
                        && waited < Duration::from_secs(seconds + 1),
                    "{waited:?}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn invalid_usage_and_cli_update_replies_are_provider_failures() {
    LocalSet::new()
        .run_until(async {
            let worker = Worker::new(reply(json!({"unexpected": true})));
            let api = integration(&worker, &["usageHistory", "cliUpdates"]).api();
            let usage = api
                .usage_history
                .as_ref()
                .unwrap()
                .read(AgentUsageReadRequest {
                    request: UsageReadRequest {
                        since_day: "2026-07-20".into(),
                        until_day: "2026-07-21".into(),
                        time_zone: "UTC".into(),
                    },
                    signal: Some(AbortSignal::new()),
                })
                .await;
            assert_eq!(
                integration_error(usage),
                (
                    AgentIntegrationErrorCode::PROVIDER_FAILURE,
                    "Executor returned an invalid usage report".to_owned()
                )
            );
            let updates = api.cli_updates.as_ref().unwrap();
            let status = updates
                .status(AgentCliUpdateStatusRequest {
                    refresh: true,
                    signal: Some(CancellationToken::new()),
                })
                .await;
            let started = updates.start_update().await;
            for result in [status, started] {
                assert_eq!(
                    integration_error(result),
                    (
                        AgentIntegrationErrorCode::PROVIDER_FAILURE,
                        "Executor returned an invalid CLI update status".to_owned()
                    )
                );
            }
            let calls = worker.calls.borrow();
            assert_eq!(
                calls
                    .iter()
                    .map(|call| (call.lane, call.method))
                    .collect::<Vec<_>>(),
                [
                    (RpcLane::Bulk, RpcMethod::UsageHistoryRead),
                    (RpcLane::Primary, RpcMethod::CliUpdatesStatus),
                    (RpcLane::Primary, RpcMethod::CliUpdatesStartUpdate),
                ]
            );
            assert_eq!(calls[0].request["sinceDay"], "2026-07-20");
            assert_eq!(calls[1].request, json!({"refresh": true}));
        })
        .await;
}
