use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

use garcon_contract::script_permissions::{
    ScriptPermissionKey, ScriptPermissionProfile, ScriptPermissionProfileChange,
    ScriptPermissionValue, ScriptProfileRules, WorkspaceScriptPolicySnapshot,
};
use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal, WorkspaceWriteFence},
    listener::RequestBody,
    route_table::RouteTable,
};

const PROFILE_PATH: &str = "/api/v1/script-permissions/workspace/profile";
const CUSTOM_ID: &str = "11111111-1111-4111-8111-111111111111";
const SECOND_ID: &str = "22222222-2222-4222-8222-222222222222";

#[derive(Clone, Copy, Default)]
enum WorkspaceReply {
    #[default]
    Shutdown,
    Editor,
}

#[derive(Clone, Copy, Default)]
enum ProfileReply {
    #[default]
    Editor,
    PolicyChanged,
    InvalidProfile,
    Shutdown,
}

#[derive(Default)]
struct Service {
    calls: Cell<u32>,
    workspace_reply: Cell<WorkspaceReply>,
    profile_reply: Cell<ProfileReply>,
    profile_requests: RefCell<Vec<SetScriptPermissionProfileRequest>>,
    profiles: RefCell<Vec<ScriptPermissionProfile>>,
}

impl Service {
    fn workspace_editor(&self, policy_revision: &str) -> WorkspaceScriptPolicyEditor {
        WorkspaceScriptPolicyEditor::new(
            WorkspaceScriptPolicySnapshot {
                master_enabled: true,
                script_policy_configured: true,
                scripts_enabled: true,
                script_defaults: Default::default(),
                local_script_limits: Default::default(),
                cli_defaults: Default::default(),
                policy_revision: policy_revision.into(),
            },
            self.profiles.borrow().clone(),
        )
    }
}

#[async_trait(?Send)]
impl ScriptPermissionRoutes for Service {
    fn workspace(&self) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        self.calls.set(self.calls.get() + 1);
        match self.workspace_reply.get() {
            WorkspaceReply::Shutdown => Err(DomainError::new(
                ErrorCode::SERVER_SHUTTING_DOWN,
                "Synthetic service shutdown",
                503,
                true,
            )
            .into()),
            WorkspaceReply::Editor => Ok(self.workspace_editor("revision-a")),
        }
    }

    async fn set_workspace(
        &self,
        input: SetWorkspaceScriptPermissionsRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        self.calls.set(self.calls.get() + 1);
        Ok(WorkspaceScriptPolicyEditor::new(
            WorkspaceScriptPolicySnapshot {
                master_enabled: true,
                script_policy_configured: input.configure_script_policy || input.scripts_enabled,
                scripts_enabled: input.scripts_enabled,
                script_defaults: input.script_defaults,
                local_script_limits: input.local_script_limits,
                cli_defaults: input.cli_defaults,
                policy_revision: "revision-b".into(),
            },
            self.profiles.borrow().clone(),
        ))
    }

    async fn set_profile(
        &self,
        input: SetScriptPermissionProfileRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        self.calls.set(self.calls.get() + 1);
        let reply = self.profile_reply.get();
        if matches!(reply, ProfileReply::Editor) {
            let mut profiles = self.profiles.borrow_mut();
            match &input.change {
                ScriptPermissionProfileChange::Create(profile) => profiles.push(profile.clone()),
                ScriptPermissionProfileChange::Update(profile) => {
                    if let Some(existing) = profiles
                        .iter_mut()
                        .find(|existing| existing.id == profile.id)
                    {
                        *existing = profile.clone();
                    }
                }
                ScriptPermissionProfileChange::Delete(id) => {
                    profiles.retain(|profile| profile.id.as_str() != id.as_str())
                }
            }
        }
        self.profile_requests.borrow_mut().push(input);
        match reply {
            ProfileReply::Editor => Ok(self.workspace_editor("revision-b")),
            ProfileReply::PolicyChanged => Err(DomainError::new(
                ErrorCode::SCRIPT_POLICY_CHANGED,
                "Workspace script policy changed",
                409,
                false,
            )
            .into()),
            ProfileReply::InvalidProfile => {
                Err(DomainError::new_validation("Invalid script permission profile").into())
            }
            ProfileReply::Shutdown => Err(DomainError::new(
                ErrorCode::SERVER_SHUTTING_DOWN,
                "Synthetic service shutdown",
                503,
                true,
            )
            .into()),
        }
    }

    fn executor(&self, _: &str) -> ExecutorResult<ExecutorScriptPolicySnapshot> {
        unreachable!()
    }

    async fn set_executor(
        &self,
        _: String,
        _: SetExecutorScriptPermissionsRequest,
    ) -> ExecutorResult<ExecutorScriptPolicySnapshot> {
        unreachable!()
    }

    async fn chat(
        &self,
        _: &ChatId,
        _: &CancellationToken,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        unreachable!()
    }

    async fn set_chat(
        &self,
        input: SetChatScriptPermissionsRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        self.calls.set(self.calls.get() + 1);
        Ok(ChatScriptPolicySnapshot {
            chat_id: input.chat_id,
            transcript_view_id: input.transcript_view_id,
            agent_ownership_epoch: input.agent_ownership_epoch,
            policy_revision: "revision-b".into(),
            script_permissions: input.script_permissions,
            effective: Default::default(),
            approval: None,
            session_grants: Vec::new(),
            activities: Vec::new(),
        })
    }

    async fn decide(
        &self,
        _: DecideScriptApprovalRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        unreachable!()
    }

    async fn revoke(
        &self,
        _: RevokeScriptGrantRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        unreachable!()
    }
}

fn rules() -> ScriptProfileRules {
    ScriptProfileRules::try_from(
        ScriptPermissionKey::ALL
            .into_iter()
            .map(|key| (key, ScriptPermissionValue::Allow))
            .collect::<BTreeMap<_, _>>(),
    )
    .unwrap()
}

fn profile(id: &str, name: &str) -> ScriptPermissionProfile {
    ScriptPermissionProfile {
        id: id.into(),
        name: name.into(),
        rules: rules(),
    }
}

fn profile_json(id: &str, name: &str) -> Value {
    let rules = serde_json::to_value(rules()).unwrap();
    json!({"id": id, "name": name, "rules": rules})
}

fn profile_request(change: Value) -> Value {
    json!({"policyRevision": "revision-a", "change": change})
}

fn create_change(profile: Value) -> Value {
    json!({"kind": "create", "profile": profile})
}

async fn dispatch(
    routes: &RouteTable<Route>,
    path: &str,
    method: Method,
    body: String,
    context: HttpRouteContext,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .uri(path)
        .method(&method)
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.into()),
            Default::default(),
        ))
        .unwrap();
    let (_, route) = routes.lookup(&method, url.path()).unwrap();
    let response = invoke_raw_route(route, request, url, context)
        .await
        .unwrap();
    let status = response.status();
    let RouteBody::Buffered(Some(body)) = response.into_body() else {
        panic!("Expected a buffered policy envelope");
    };
    (status, garcon_js::json::from_slice(&body).unwrap())
}

fn browser() -> HttpRouteContext {
    HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 7).into())
}

fn browser_with_writes(writes: WorkspaceWriteFence) -> HttpRouteContext {
    HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 7).into())
        .with_workspace_writes(Some(writes))
}

#[tokio::test]
async fn every_policy_action_requires_browser_ingress_before_validation() {
    let service = Rc::new(Service::default());
    let registrations = create_script_permission_routes(service.clone());
    let routes = RouteTable::new(registrations.clone());
    let peer = ([127, 0, 0, 1], 7).into();
    let remote_id = "00000000-0000-4000-8000-000000000001";
    for (pattern, methods) in registrations {
        let path = pattern.replace(":executorId", "local");
        for method in methods.keys() {
            for context in [
                HttpRouteContext::private_cli(None),
                HttpRouteContext::delegated(remote_id.into(), || Ok(())),
                HttpRouteContext::new(None, peer),
            ] {
                let (status, body) =
                    dispatch(&routes, &path, method.clone(), "{".into(), context).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
                assert_eq!(
                    body["errorCode"], "SCRIPT_BROWSER_REQUIRED",
                    "{method} {path}"
                );
            }
        }
    }
    assert_eq!(service.calls.get(), 0);
}

#[tokio::test]
async fn profile_mutation_is_browser_only() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let body = json!({
        "policyRevision": "revision-a",
        "change": {"kind": "delete", "id": CUSTOM_ID},
    })
    .to_string();
    let remote_id = "00000000-0000-4000-8000-000000000001";
    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated(remote_id.into(), || Ok(())),
        HttpRouteContext::new(None, ([127, 0, 0, 1], 7).into()),
    ] {
        let (status, response) =
            dispatch(&routes, PROFILE_PATH, Method::PUT, body.clone(), context).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{response}");
        assert_eq!(response["errorCode"], "SCRIPT_BROWSER_REQUIRED");
        assert_eq!(response["retryable"], false);
    }
    assert_eq!(service.calls.get(), 0);
}

#[tokio::test]
async fn executor_policy_rejects_local_and_malformed_ids_before_dispatch() {
    let routes = RouteTable::new(create_script_permission_routes(Rc::new(Service::default())));
    for id in ["local", "not-an-executor"] {
        let path = format!("/api/v1/script-permissions/executors/{id}");
        for method in [Method::GET, Method::PUT] {
            let (status, body) =
                dispatch(&routes, &path, method.clone(), "{".into(), browser()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path}");
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["error"], "Invalid remote executor ID");
        }
    }
}

#[tokio::test]
async fn script_policy_shutdown_is_mapped_by_the_http_boundary() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let (status, body) = dispatch(
        &routes,
        "/api/v1/script-permissions/workspace",
        Method::GET,
        String::new(),
        browser(),
    )
    .await;
    assert_eq!(service.calls.get(), 1);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({
            "success": false,
            "errorCode": "SERVER_SHUTTING_DOWN",
            "error": "The server is shutting down",
            "retryable": true,
        })
    );
}

#[tokio::test]
async fn workspace_snapshot_includes_profiles_and_resolved_defaults() {
    let service = Rc::new(Service::default());
    service.workspace_reply.set(WorkspaceReply::Editor);
    service
        .profiles
        .borrow_mut()
        .push(profile(SECOND_ID, "Support"));
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let (status, response) = dispatch(
        &routes,
        "/api/v1/script-permissions/workspace",
        Method::GET,
        String::new(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(service.calls.get(), 1);
    assert_eq!(response["policyRevision"], "revision-a");
    assert_eq!(response["masterEnabled"], true);
    assert_eq!(response["scriptsEnabled"], true);
    assert!(response.get("policy").is_none());
    let built_ins = response["builtInProfiles"].as_array().unwrap();
    assert_eq!(
        built_ins
            .iter()
            .map(|profile| profile["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["read-only", "user", "delegator", "admin"]
    );
    assert_eq!(
        built_ins
            .iter()
            .map(|profile| profile["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Read-only", "User", "Delegator", "Admin"]
    );
    for built_in in built_ins {
        assert_eq!(
            built_in["rules"].as_object().unwrap().len(),
            ScriptPermissionKey::ALL.len()
        );
    }
    let profiles = response["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["id"], SECOND_ID);
    assert_eq!(profiles[0]["name"], "Support");
    assert_eq!(
        profiles[0]["rules"].as_object().unwrap().len(),
        ScriptPermissionKey::ALL.len()
    );
    let resolved = response["resolvedScriptDefaults"].as_object().unwrap();
    assert_eq!(resolved.len(), ScriptPermissionKey::ALL.len());
    for key in ScriptPermissionKey::ALL {
        let key = serde_json::to_value(key).unwrap();
        assert!(resolved.contains_key(key.as_str().unwrap()));
    }
}

#[tokio::test]
async fn policy_body_is_strict_bounded_and_typed() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let path = "/api/v1/script-permissions/workspace";
    let mut request = json!({
        "policyRevision":"revision-a", "scriptsEnabled":false,
        "scriptDefaults":{"start_chat":"ask"},
        "localScriptLimits":{"allowWorkspaceReads":false},
        "cliDefaults":{"scope":"this-executor","rules":{"transcripts":"deny"}}
    });
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["scriptDefaults"]["start_chat"], "ask");
    assert_eq!(response["scriptPolicyConfigured"], false);
    assert!(response.get("policy").is_none());
    assert_eq!(response["profiles"], json!([]));
    assert_eq!(response["builtInProfiles"].as_array().unwrap().len(), 4);
    assert_eq!(
        response["resolvedScriptDefaults"]
            .as_object()
            .unwrap()
            .len(),
        ScriptPermissionKey::ALL.len()
    );
    assert_eq!(response["resolvedScriptDefaults"]["start_chat"], "ask");
    assert_eq!(response["resolvedScriptDefaults"]["persist"], "allow");
    request["configureScriptPolicy"] = json!(true);
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["scriptPolicyConfigured"], true);
    request["scriptPolicyConfigured"] = json!(false);
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    request
        .as_object_mut()
        .unwrap()
        .remove("scriptPolicyConfigured");
    request["scriptDefaults"]["persist"] = json!("ask");
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["errorCode"], "VALIDATION_FAILED");
    let (status, _) = dispatch(
        &routes,
        path,
        Method::PUT,
        " ".repeat(POLICY_BODY_MAX_BYTES + 1),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(service.calls.get(), 2);
}

#[tokio::test]
async fn profile_mutation_returns_refreshed_workspace_snapshot() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let create = profile_request(create_change(profile_json(SECOND_ID, "Support")));
    let (status, response) = dispatch(
        &routes,
        PROFILE_PATH,
        Method::PUT,
        create.to_string(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(service.calls.get(), 1);
    assert_eq!(response["policyRevision"], "revision-b");
    assert_eq!(response["masterEnabled"], true);
    assert_eq!(response["scriptsEnabled"], true);
    assert!(response.get("policy").is_none());
    assert_eq!(response["builtInProfiles"].as_array().unwrap().len(), 4);
    assert_eq!(
        response["resolvedScriptDefaults"]
            .as_object()
            .unwrap()
            .len(),
        ScriptPermissionKey::ALL.len()
    );
    let profiles = response["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["id"], SECOND_ID);
    assert_eq!(profiles[0]["name"], "Support");
    {
        let requests = service.profile_requests.borrow();
        let [request] = requests.as_slice() else {
            panic!("expected one profile request");
        };
        assert_eq!(request.policy_revision, "revision-a");
        let ScriptPermissionProfileChange::Create(created) = &request.change else {
            panic!("expected a create change");
        };
        assert_eq!(created.id, SECOND_ID);
        assert_eq!(created.name, "Support");
        assert_eq!(created.rules, rules());
    }
    let update = json!({
        "policyRevision": "revision-b",
        "change": {"kind": "update", "profile": profile_json(SECOND_ID, "  Support Team  ")},
    });
    let (status, response) = dispatch(
        &routes,
        PROFILE_PATH,
        Method::PUT,
        update.to_string(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(service.calls.get(), 2);
    let profiles = response["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["id"], SECOND_ID);
    assert_eq!(profiles[0]["name"], "Support Team");
    {
        let requests = service.profile_requests.borrow();
        let request = requests.last().unwrap();
        assert_eq!(request.policy_revision, "revision-b");
        let ScriptPermissionProfileChange::Update(updated) = &request.change else {
            panic!("expected an update change");
        };
        assert_eq!(updated.id, SECOND_ID);
        assert_eq!(updated.name, "Support Team");
    }
    let delete = json!({
        "policyRevision": "revision-b",
        "change": {"kind": "delete", "id": SECOND_ID},
    });
    let (status, response) = dispatch(
        &routes,
        PROFILE_PATH,
        Method::PUT,
        delete.to_string(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(service.calls.get(), 3);
    assert_eq!(response["profiles"], json!([]));
    {
        let requests = service.profile_requests.borrow();
        let request = requests.last().unwrap();
        let ScriptPermissionProfileChange::Delete(id) = &request.change else {
            panic!("expected a delete change");
        };
        assert_eq!(id.as_str(), SECOND_ID);
    }
}

#[tokio::test]
async fn profile_request_is_strict_and_refuses_reserved_or_malformed_input() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let valid = profile_json(CUSTOM_ID, "Support");
    let mut missing_rule = profile_json(CUSTOM_ID, "Support");
    assert!(
        missing_rule["rules"]
            .as_object_mut()
            .unwrap()
            .remove("fork_chat")
            .is_some()
    );
    let mut unknown_rule = profile_json(CUSTOM_ID, "Support");
    unknown_rule["rules"]["SECRET_rule"] = json!("allow");
    let mut unsupported_ask = profile_json(CUSTOM_ID, "Support");
    unsupported_ask["rules"]["persist"] = json!("ask");
    let mut inherited_rule = profile_json(CUSTOM_ID, "Support");
    inherited_rule["rules"]["send_message"] = json!("global");
    let mut invalid_rule = profile_json(CUSTOM_ID, "Support");
    invalid_rule["rules"]["send_message"] = json!("SECRET_VALUE");
    let mut extra_field = profile_request(json!({"kind": "delete", "id": CUSTOM_ID}));
    extra_field["SECRETfield"] = json!(true);
    let bodies = [
        String::from("{"),
        profile_request(json!({"kind": "create"})).to_string(),
        profile_request(json!({"kind": "create", "id": CUSTOM_ID})).to_string(),
        profile_request(json!({"kind": "create", "id": CUSTOM_ID, "profile": valid.clone()}))
            .to_string(),
        profile_request(json!({"kind": "delete"})).to_string(),
        profile_request(json!({"kind": "delete", "profile": valid.clone()})).to_string(),
        profile_request(json!({"kind": "SECRET-kind", "profile": valid.clone()})).to_string(),
        json!({"change": {"kind": "delete", "id": CUSTOM_ID}}).to_string(),
        json!({"policyRevision": 7, "change": {"kind": "delete", "id": CUSTOM_ID}}).to_string(),
        extra_field.to_string(),
        profile_request(create_change(profile_json("read-only", "Support"))).to_string(),
        profile_request(create_change(profile_json("user", "Support"))).to_string(),
        profile_request(json!({"kind": "update", "profile": profile_json("admin", "Support")}))
            .to_string(),
        profile_request(json!({"kind": "delete", "id": "delegator"})).to_string(),
        profile_request(json!({"kind": "delete", "id": "SECRET-id"})).to_string(),
        profile_request(create_change(profile_json("SECRET-id", "Support"))).to_string(),
        profile_request(create_change(profile_json(CUSTOM_ID, "   "))).to_string(),
        profile_request(create_change(profile_json(CUSTOM_ID, &"n".repeat(65)))).to_string(),
        profile_request(create_change(profile_json(
            CUSTOM_ID,
            "BadSECRET\u{0007}Name",
        )))
        .to_string(),
        profile_request(create_change(profile_json(CUSTOM_ID, "  User  "))).to_string(),
        profile_request(create_change(missing_rule)).to_string(),
        profile_request(create_change(unknown_rule)).to_string(),
        profile_request(create_change(unsupported_ask)).to_string(),
        profile_request(create_change(inherited_rule)).to_string(),
        profile_request(create_change(invalid_rule)).to_string(),
    ];
    for body in bodies {
        let (status, response) =
            dispatch(&routes, PROFILE_PATH, Method::PUT, body.clone(), browser()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {response}");
        assert_eq!(
            response["errorCode"], "VALIDATION_FAILED",
            "{body}: {response}"
        );
        assert_eq!(response["retryable"], false, "{body}: {response}");
        let error = response["error"].as_str().unwrap_or_default();
        assert!(!error.contains("SECRET"), "{body}: {error}");
    }
    assert_eq!(service.calls.get(), 0);
}

#[tokio::test]
async fn profile_body_limit_accepts_a_single_full_profile_and_refuses_oversized_requests() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let long_name = "n".repeat(64);
    let body = profile_request(create_change(profile_json(SECOND_ID, &long_name))).to_string();
    assert!(body.len() < POLICY_BODY_MAX_BYTES);
    let (status, response) =
        dispatch(&routes, PROFILE_PATH, Method::PUT, body.clone(), browser()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(service.calls.get(), 1);
    let at_limit = format!("{body}{}", " ".repeat(POLICY_BODY_MAX_BYTES - body.len()));
    assert_eq!(at_limit.len(), POLICY_BODY_MAX_BYTES);
    let (status, response) = dispatch(
        &routes,
        PROFILE_PATH,
        Method::PUT,
        at_limit.clone(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(service.calls.get(), 2);
    let oversized = format!("{at_limit} ");
    assert_eq!(oversized.len(), POLICY_BODY_MAX_BYTES + 1);
    let (status, response) =
        dispatch(&routes, PROFILE_PATH, Method::PUT, oversized, browser()).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(response["errorCode"], "VALIDATION_FAILED");
    assert_eq!(
        response["error"],
        "Script permission request exceeds 8192 bytes"
    );
    assert_eq!(response["retryable"], false);
    assert_eq!(service.calls.get(), 2);
}

#[tokio::test]
async fn profile_service_refusals_map_to_http_responses() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let body = json!({
        "policyRevision": "revision-a",
        "change": {"kind": "delete", "id": CUSTOM_ID},
    })
    .to_string();
    service.profile_reply.set(ProfileReply::PolicyChanged);
    let (status, response) =
        dispatch(&routes, PROFILE_PATH, Method::PUT, body.clone(), browser()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["success"], false);
    assert_eq!(response["errorCode"], "SCRIPT_POLICY_CHANGED");
    assert_eq!(response["error"], "Workspace script policy changed");
    assert_eq!(response["retryable"], false);
    assert!(response.get("profiles").is_none());
    service.profile_reply.set(ProfileReply::InvalidProfile);
    let (status, response) =
        dispatch(&routes, PROFILE_PATH, Method::PUT, body.clone(), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["success"], false);
    assert_eq!(response["errorCode"], "VALIDATION_FAILED");
    assert_eq!(response["error"], "Invalid script permission profile");
    assert_eq!(response["retryable"], false);
    assert!(response.get("profiles").is_none());
    service.profile_reply.set(ProfileReply::Shutdown);
    let (status, response) = dispatch(&routes, PROFILE_PATH, Method::PUT, body, browser()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response,
        json!({
            "success": false,
            "errorCode": "SERVER_SHUTTING_DOWN",
            "error": "The server is shutting down",
            "retryable": true,
        })
    );
    assert_eq!(service.calls.get(), 3);
}

#[tokio::test]
async fn profile_mutation_refuses_closed_workspace_writes_before_validation() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let valid = json!({
        "policyRevision": "revision-a",
        "change": {"kind": "delete", "id": CUSTOM_ID},
    })
    .to_string();
    for body in [String::from("{"), valid] {
        let writes = WorkspaceWriteFence::default();
        writes.close();
        let (status, response) = dispatch(
            &routes,
            PROFILE_PATH,
            Method::PUT,
            body,
            browser_with_writes(writes),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response["errorCode"], "SERVER_SHUTTING_DOWN");
        assert_eq!(response["retryable"], true);
    }
    assert_eq!(service.calls.get(), 0);
}

#[tokio::test]
async fn profile_mutation_runs_under_workspace_write_admission() {
    LocalSet::new()
        .run_until(async {
            let service = Rc::new(Service::default());
            let routes = RouteTable::new(create_script_permission_routes(service.clone()));
            let writes = WorkspaceWriteFence::default();
            let body = json!({
                "policyRevision": "revision-a",
                "change": {"kind": "delete", "id": CUSTOM_ID},
            })
            .to_string();
            let (status, response) = dispatch(
                &routes,
                PROFILE_PATH,
                Method::PUT,
                body,
                browser_with_writes(writes.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{response}");
            assert_eq!(service.calls.get(), 1);
            writes.close();
            tokio::time::timeout(std::time::Duration::from_secs(3), writes.wait())
                .await
                .expect("the profile write admission settles");
        })
        .await;
}

#[tokio::test]
async fn null_view_is_explicit_and_an_omitted_view_is_not_authority() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let path = "/api/v1/chats/script-permissions";
    let mut request = json!({
        "chatId":"1700000000000001", "agentOwnershipEpoch":"epoch-a",
        "policyRevision":"revision-a", "scriptPermissions":{"mode":"off"}
    });
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(service.calls.get(), 0);
    request["transcriptViewId"] = Value::Null;
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response.get("transcriptViewId"), Some(&Value::Null));
    assert_eq!(service.calls.get(), 1);
}
