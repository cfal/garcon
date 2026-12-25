use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
    route_table::RouteTable,
};

#[derive(Default)]
struct Service {
    calls: Cell<u32>,
    chat_request: RefCell<Option<SetChatScriptPermissionsRequest>>,
}
#[async_trait(?Send)]
impl ScriptPermissionRoutes for Service {
    fn workspace(&self) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        self.calls.set(self.calls.get() + 1);
        Err(DomainError::new(
            ErrorCode::SERVER_SHUTTING_DOWN,
            "Synthetic service shutdown",
            503,
            true,
        )
        .into())
    }
    async fn set_workspace(
        &self,
        request: SetWorkspaceScriptPermissionsRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicyEditor> {
        self.calls.set(self.calls.get() + 1);
        Ok(WorkspaceScriptPolicyEditor { policy: request })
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
        request: SetChatScriptPermissionsRequest,
    ) -> ExecutorResult<ChatScriptPolicySnapshot> {
        self.calls.set(self.calls.get() + 1);
        self.chat_request.replace(Some(request.clone()));
        let policy = garcon_contract::script_permissions::resolve_script_policy(
            &Default::default(),
            &request.chat_script_permissions,
            Default::default(),
        );
        Ok(ChatScriptPolicySnapshot {
            chat_id: request.chat_id,
            transcript_view_id: request.transcript_view_id,
            agent_ownership_epoch: request.agent_ownership_epoch,
            policy_revision: request.policy_revision,
            chat_script_permissions: request.chat_script_permissions,
            ceiling: policy.clone(),
            effective: policy,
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

#[test]
fn chat_permissions_support_read_and_guarded_write_without_profiles() {
    let routes = create_script_permission_routes(Rc::new(Service::default()));
    let methods = &routes["/api/v1/chats/script-permissions"];
    assert_eq!(methods.len(), 2);
    assert!(methods.contains_key(&Method::GET));
    assert!(methods.contains_key(&Method::PUT));
    assert!(!routes.contains_key("/api/v1/script-permissions/workspace/profile"));
}

#[tokio::test]
async fn chat_write_uses_the_typed_browser_request() {
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let path = "/api/v1/chats/script-permissions";
    let request = json!({
        "chatId": "1700000000000001",
        "transcriptViewId": "00000000-0000-4000-8000-000000000001",
        "agentOwnershipEpoch": "synthetic-epoch",
        "policyRevision": "synthetic-revision",
        "chatScriptPermissions": {
            "rules": {"schedules": "deny"}
        }
    });
    let (status, body) = dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["chatId"], "1700000000000001");
    assert_eq!(body["chatScriptPermissions"]["rules"]["schedules"], "deny");
    assert_eq!(body["ceiling"]["enabled"], true);
    assert_eq!(body["effective"]["rules"]["schedules"]["value"], "deny");
    let saved = service.chat_request.borrow().clone().unwrap();
    assert_eq!(saved.chat_id.as_str(), "1700000000000001");
    assert_eq!(
        saved.transcript_view_id.as_deref(),
        Some("00000000-0000-4000-8000-000000000001")
    );
    assert_eq!(saved.agent_ownership_epoch, "synthetic-epoch");
    assert_eq!(saved.policy_revision, "synthetic-revision");
    assert!(matches!(
        saved.chat_script_permissions,
        garcon_contract::script_permissions::ScriptPermissions::Custom(_)
    ));

    let mut missing_view = request.clone();
    missing_view
        .as_object_mut()
        .unwrap()
        .remove("transcriptViewId");
    let (status, _) = dispatch(
        &routes,
        path,
        Method::PUT,
        missing_view.to_string(),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut unknown = request;
    unknown["unexpected"] = json!(true);
    let (status, _) = dispatch(&routes, path, Method::PUT, unknown.to_string(), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(service.calls.get(), 1);
}

#[tokio::test]
async fn workspace_write_requires_complete_bounded_executor_rules() {
    use garcon_contract::script_permissions::WorkspaceScriptPermissions;
    let service = Rc::new(Service::default());
    let routes = RouteTable::new(create_script_permission_routes(service.clone()));
    let path = "/api/v1/script-permissions/workspace";
    let mut request = json!(WorkspaceScriptPermissions::default());
    request["policyRevision"] = json!("revision");
    let (status, body) = dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, request);
    request["localScript"]["rules"] = json!({});
    let (status, _) = dispatch(&routes, path, Method::PUT, request.to_string(), browser()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = dispatch(
        &routes,
        path,
        Method::PUT,
        " ".repeat(POLICY_BODY_MAX_BYTES + 1),
        browser(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(service.calls.get(), 1);
}
