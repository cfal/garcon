use garcon_base::errors::abort_error;
use garcon_chats::store::{ChatRegistryPatch, NewChatRegistryEntry};
use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
use http::Request;
use tokio::task::LocalSet;
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

const PATH: &str = "/api/v1/commands";
const PROJECT: &str = "/workspace/project";
const CHAT: &str = "1787471053739199";
const REMOTE: &str = "11111111-1111-4111-8111-111111111111";

async fn registry(workspace: &std::path::Path, executor: Option<&str>) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open(workspace).await.unwrap();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(CHAT).unwrap(),
        "claude".into(),
        "sonnet".into(),
        PROJECT.into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    );
    entry.entry.executor_id = executor.map(str::to_owned).into();
    assert!(registry.add_chat(entry).unwrap());
    registry
}

async fn request(
    routes: &RouteMap<Route>,
    query: &str,
    signal: CancellationToken,
) -> Response<RouteBody> {
    let url = Url::parse(&format!("http://localhost{PATH}?{query}&agent=codex")).unwrap();
    let request = Request::get(url.as_str())
        .body(RequestBody::buffered(Default::default(), signal))
        .unwrap();
    invoke_raw_route(
        &routes[PATH][&Method::GET],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn cancels_command_project_inspection_for_s() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), None).await;
            let routes = commands_routes(
                registry.clone(),
                async |path, executor, signal| {
                    assert_eq!(path, PROJECT);
                    assert_eq!(executor, "local");
                    assert!(!signal.is_cancelled());
                    signal.cancel();
                    Err(abort_error())
                },
                async |_, _, _| panic!("command discovery must not run after cancelled inspection"),
            );
            for query in [
                "projectPath=%2Fworkspace%2Fproject",
                "chatId=1787471053739199",
            ] {
                let signal = CancellationToken::new();
                let response = request(&routes, query, signal.clone()).await;
                assert_eq!(response.status().as_u16(), 499);
                assert!(matches!(response.body(), RouteBody::Buffered(None)));
                assert!(signal.is_cancelled());
            }
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn rejects_inspection_crossing_a_same_path_executor_handoff() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), None).await;
            let inspecting = registry.clone();
            let routes = commands_routes(
                registry.clone(),
                async move |path, executor, _| {
                    assert_eq!(path, PROJECT);
                    assert_eq!(executor, "local");
                    inspecting
                        .install_agent_ownership(
                            CHAT,
                            Some(REMOTE.into()),
                            path,
                            ChatRegistryPatch::default(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    Ok(ProjectResolution::Available {
                        effective_project_key: "/canonical/project".into(),
                    })
                },
                async |_, _, _| Ok(Vec::new()),
            );
            let response =
                request(&routes, &format!("chatId={CHAT}"), CancellationToken::new()).await;
            assert_eq!(response.status(), StatusCode::CONFLICT);
            let RouteBody::Buffered(Some(body)) = response.body() else {
                panic!("expected JSON");
            };
            let body: serde_json::Value = garcon_js::json::from_slice(body).unwrap();
            assert_eq!(body["errorCode"], "PROJECT_PATH_CHANGED");
            assert_eq!(body["retryable"], true);
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn discovers_commands_for_the_selected_agent_on_the_fenced_chat_executor() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let registry = registry(workspace.path(), Some(REMOTE)).await;
            let discoveries = Rc::new(std::cell::Cell::new(0));
            let invoked = discoveries.clone();
            let routes = commands_routes(
                registry.clone(),
                async |path, executor, _| {
                    assert_eq!(path, PROJECT);
                    assert_eq!(executor, REMOTE);
                    Ok(ProjectResolution::Available {
                        effective_project_key: PROJECT.into(),
                    })
                },
                async move |agent, path, executor| {
                    assert_eq!((agent, path, executor), ("codex", PROJECT, REMOTE));
                    invoked.set(invoked.get() + 1);
                    Ok(Vec::new())
                },
            );
            let response =
                request(&routes, &format!("chatId={CHAT}"), CancellationToken::new()).await;
            assert_eq!(discoveries.get(), 1);
            assert_eq!(response.status(), StatusCode::OK);
            let RouteBody::Buffered(Some(body)) = response.body() else {
                panic!("expected JSON");
            };
            assert_eq!(
                garcon_js::json::from_slice::<serde_json::Value>(body).unwrap(),
                serde_json::json!({"commands": []})
            );
            registry.drain().await;
        })
        .await;
}
