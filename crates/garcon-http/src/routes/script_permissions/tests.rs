use std::cell::Cell;

use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
};

#[derive(Default)]
struct Service {
    calls: Cell<u32>,
}

#[async_trait(?Send)]
impl ScriptPermissionRoutes for Service {
    fn workspace(&self) -> ExecutorResult<WorkspaceScriptPolicySnapshot> {
        unreachable!()
    }

    async fn set_workspace(
        &self,
        input: SetWorkspaceScriptPermissionsRequest,
    ) -> ExecutorResult<WorkspaceScriptPolicySnapshot> {
        self.calls.set(self.calls.get() + 1);
        Ok(WorkspaceScriptPolicySnapshot {
            master_enabled: true,
            script_policy_configured: input.configure_script_policy || input.scripts_enabled,
            scripts_enabled: input.scripts_enabled,
            script_defaults: input.script_defaults,
            local_script_limits: input.local_script_limits,
            cli_defaults: input.cli_defaults,
            policy_revision: "revision-b".into(),
        })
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
    routes: &RouteMap<Route>,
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
        .body(RequestBody::buffered(body.into(), Default::default()))
        .unwrap();
    let response = invoke_raw_route(&routes[path][&method], request, url, context)
        .await
        .unwrap();
    let status = response.status();
    let RouteBody::Buffered(Some(body)) = response.into_body() else {
        panic!("Expected a buffered policy envelope");
    };
    (status, garcon_js::json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn requires_browser_ingress_before_parsing_approval_decisions() {
    let routes = create_script_permission_routes(Rc::new(Service::default()));
    let peer = ([127, 0, 0, 1], 7).into();
    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("00000000-0000-4000-8000-000000000001".into(), peer, || {
            Ok(())
        }),
        HttpRouteContext::new(None, peer),
    ] {
        let (status, body) = dispatch(
            &routes,
            "/api/v1/chats/script-permissions/decision",
            Method::POST,
            "{".into(),
            context,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["errorCode"], "SCRIPT_BROWSER_REQUIRED");
    }
}

#[tokio::test]
async fn policy_body_is_strict_bounded_and_typed() {
    let service = Rc::new(Service::default());
    let routes = create_script_permission_routes(service.clone());
    let auth = || HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 8).into());
    let path = "/api/v1/script-permissions/workspace";
    let mut request = json!({
        "policyRevision":"revision-a", "scriptsEnabled":false,
        "scriptDefaults":{"start_agent":"ask"},
        "localScriptLimits":{"allowWorkspaceReads":false},
        "cliDefaults":{"scope":"this-executor","rules":{"transcripts":"deny"}}
    });
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), auth()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["scriptDefaults"]["start_agent"], "ask");
    assert_eq!(response["scriptPolicyConfigured"], false);
    request["configureScriptPolicy"] = json!(true);
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), auth()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["scriptPolicyConfigured"], true);
    request["scriptPolicyConfigured"] = json!(false);
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), auth()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    request
        .as_object_mut()
        .unwrap()
        .remove("scriptPolicyConfigured");
    request["scriptDefaults"]["persist"] = json!("ask");
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), auth()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["errorCode"], "VALIDATION_FAILED");
    let (status, _) = dispatch(
        &routes,
        path,
        Method::PUT,
        " ".repeat(POLICY_BODY_MAX_BYTES + 1),
        auth(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(service.calls.get(), 2);
}

#[tokio::test]
async fn null_view_is_explicit_and_an_omitted_view_is_not_authority() {
    let service = Rc::new(Service::default());
    let routes = create_script_permission_routes(service.clone());
    let auth = || HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 9).into());
    let path = "/api/v1/chats/script-permissions";
    let mut request = json!({
        "chatId":"1700000000000001", "agentOwnershipEpoch":"epoch-a",
        "policyRevision":"revision-a", "scriptPermissions":{"mode":"off"}
    });
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), auth()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(service.calls.get(), 0);
    request["transcriptViewId"] = Value::Null;
    let (status, response) =
        dispatch(&routes, path, Method::PUT, request.to_string(), auth()).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response.get("transcriptViewId"), Some(&Value::Null));
    assert_eq!(service.calls.get(), 1);
}
