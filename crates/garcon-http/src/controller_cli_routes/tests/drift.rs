use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    preambles::ChatPreambleSelection,
    script_permissions::{CliPermissionKey, CliPermissionValue, EffectiveCliPermissions},
};
use garcon_interface::domain_error::as_domain_error;
use garcon_js::OptionalNullable;
use garcon_link::{
    rpc::{ExecutorRpc, ExecutorRpcContinuity, GuardRpcReply, RpcReplyGuard},
    rpc_lane::RpcLane,
    session_transport::{SessionTransport, SessionTransportOptions},
};
use garcon_remote_client::remote_client::cli_dispatcher::{
    CliDispatchAccess, CliDispatchReply, ControllerCliDispatcher,
};
use tokio::task::LocalSet;

use super::*;

const CHAT: &str = "1787000000000101";
const FOREIGN_CHAT: &str = "1787000000000102";
const OWN_PARENT: &str = "1787000000000103";

fn add_chat(registry: &Rc<ChatRegistry>, id: &str, owner: &str) {
    let mut chat = NewChatRegistryEntry::new(
        ChatId::parse_str(id).unwrap(),
        "shell".into(),
        "synthetic".into(),
        "/synthetic".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    chat.entry.executor_id = OptionalNullable::some(owner.into());
    assert!(registry.add_chat(chat).unwrap());
}

async fn move_chat(registry: &Rc<ChatRegistry>, owner: &str) {
    registry
        .install_agent_ownership(
            CHAT,
            Some(owner.into()),
            "/synthetic".into(),
            Default::default(),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(registry.chat_ownership(CHAT, owner).is_some());
}

fn access(lane: RpcLane, scope: CliTargetScope, keys: &[CliPermissionKey]) -> CliDispatchAccess {
    let rpc = ExecutorRpc::new(
        SessionTransport::new(
            "synthetic-session".into(),
            "synthetic-worker".into(),
            Rc::new(|_| {}),
            SessionTransportOptions {
                executor_id: ORIGIN.into(),
                lane,
                primary_session_id: Some("synthetic-primary".into()),
                ..Default::default()
            },
        )
        .unwrap(),
        ExecutorRpcContinuity::default(),
    );
    let permissions = EffectiveCliPermissions {
        rules: keys
            .iter()
            .map(|key| (*key, CliPermissionValue::Allow))
            .collect(),
        scope,
        allows_management: false,
    };
    CliDispatchAccess::from_rpc(
        &rpc,
        CancellationToken::new(),
        Rc::new(move || Ok(permissions.clone())),
    )
}

fn payload(operation: &str, query: Value, body: Value) -> Value {
    json!({
        "expectedServerInstanceId":"fixture",
        "http":{"operation":operation, "query":query, "body":body},
    })
}

struct DriftCase {
    operation: &'static str,
    query: Value,
    body: Value,
    lane: RpcLane,
    scope: CliTargetScope,
    grants: &'static [CliPermissionKey],
}

fn targeted_cases() -> [DriftCase; 3] {
    use CliPermissionKey::{Control, Transcripts};
    [
        DriftCase {
            operation: "POST /api/v1/chats/stop",
            query: json!([]),
            body: json!({"chatId":CHAT}),
            lane: RpcLane::Primary,
            scope: CliTargetScope::ThisExecutor,
            grants: &[Control],
        },
        DriftCase {
            operation: "GET /api/v1/chats/turn-receipt",
            query: json!([["chatId", CHAT]]),
            body: Value::Null,
            lane: RpcLane::Primary,
            scope: CliTargetScope::ThisExecutor,
            grants: &[Control],
        },
        DriftCase {
            operation: "POST /api/v1/chats/read-window",
            query: json!([]),
            body: json!({"chatId":CHAT}),
            lane: RpcLane::Bulk,
            scope: CliTargetScope::ThisExecutor,
            grants: &[Transcripts],
        },
    ]
}

fn scoped_pages(scope: CliTargetScope, workspace_read: bool) -> [DriftCase; 2] {
    use CliPermissionKey::{ChatMetadata, Transcripts, WorkspaceRead};
    [
        DriftCase {
            operation: "POST /api/v1/chats/catalog",
            query: json!([]),
            body: json!({"limit":10,"offset":0}),
            lane: RpcLane::Bulk,
            scope,
            grants: if workspace_read {
                &[ChatMetadata, WorkspaceRead]
            } else {
                &[ChatMetadata]
            },
        },
        DriftCase {
            operation: "POST /api/v1/chats/search-page",
            query: json!([]),
            body: json!({"query":"synthetic","limit":10,"offset":0,"sort":"relevance","snippetLimit":1}),
            lane: RpcLane::Bulk,
            scope,
            grants: if workspace_read {
                &[ChatMetadata, Transcripts, WorkspaceRead]
            } else {
                &[ChatMetadata, Transcripts]
            },
        },
    ]
}

async fn dispatch(
    case: DriftCase,
    registry: &Rc<ChatRegistry>,
    move_during_handler: bool,
) -> (CliDispatchReply, RpcReplyGuard) {
    let (method, path) = case.operation.split_once(' ').unwrap();
    let handler = if matches!(path, "/api/v1/chats/catalog" | "/api/v1/chats/search-page") {
        let routes = crate::routes::chat_search_routes::tests::page_routes(registry).await;
        Some(
            routes[path][&Method::POST]
                .shared_handler()
                .unwrap()
                .clone(),
        )
    } else {
        None
    };
    let route = Route::shared(RouteMetadata::default(), {
        let registry = registry.clone();
        move |request, context| {
            let registry = registry.clone();
            let handler = handler.clone();
            async move {
                context.assert_current()?;
                let reply = if let Some(handler) = handler {
                    handler(request, context).await?
                } else {
                    http::Response::new(Some(Bytes::from_static(
                        br#"{"handlerResult":"synthetic"}"#,
                    )))
                };
                if move_during_handler {
                    move_chat(&registry, TARGET).await;
                }
                Ok(reply)
            }
        }
    });
    let routes = RouteMap::from([(
        path.into(),
        [(Method::from_bytes(method.as_bytes()).unwrap(), route)].into(),
    )]);
    let dispatcher = ControllerCliDispatcher::new(
        Rc::new(HttpControllerCliRoutes::new(&routes).with_chat_registry(registry.clone())),
        "fixture".into(),
        None,
        Rc::new(|| false),
        Rc::new(ActivityTracker::default()),
    );
    let recorded = Rc::new(RefCell::new(None));
    let guard: GuardRpcReply = Rc::new({
        let recorded = recorded.clone();
        move |guard| {
            recorded.replace(Some(guard));
        }
    });
    let reply = dispatcher
        .request(
            &payload(case.operation, case.query, case.body),
            &access(case.lane, case.scope, case.grants),
            &guard,
        )
        .await
        .unwrap();
    (reply, recorded.take().unwrap())
}

#[tokio::test]
async fn delegated_target_drift_during_dispatch_distinguishes_mutation_from_read() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add_chat(&registry, CHAT, ORIGIN);
            let [stop, receipt, read] = targeted_cases();
            for (case, status, code) in [
                (stop, 409, ErrorCode::CLI_OUTCOME_UNKNOWN),
                (receipt, 403, ErrorCode::CLI_ACCESS_DENIED),
                (read, 403, ErrorCode::CLI_ACCESS_DENIED),
            ] {
                let operation = case.operation;
                let (reply, guard) = dispatch(case, &registry, true).await;
                assert!(
                    registry.chat_ownership(CHAT, TARGET).is_some(),
                    "{operation}"
                );
                assert_eq!(reply.status, status, "{operation}");
                assert_eq!(
                    reply.body.as_value()["errorCode"],
                    code.as_str(),
                    "{operation}"
                );
                assert!(
                    reply.body.as_value().get("handlerResult").is_none(),
                    "{operation}"
                );
                guard(1024).unwrap();
                move_chat(&registry, ORIGIN).await;
            }
        })
        .await;
}

const FAILED: &str = "1787000000000104";

fn check_reply(operation: &str, reply: &CliDispatchReply) {
    let body = reply.body.as_value();
    match operation {
        "POST /api/v1/chats/catalog" => assert!(
            body["chats"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["chatId"] == CHAT)
        ),
        "POST /api/v1/chats/search-page" => {
            assert_eq!(body["search"]["results"][0]["chatId"], CHAT);
            assert_eq!(body["search"]["index"]["failedChats"][0]["chatId"], FAILED);
        }
        _ => assert_eq!(body, &json!({"handlerResult":"synthetic"})),
    }
}

#[tokio::test]
async fn delegated_scoped_pages_refuse_ownership_drift_before_result_publication() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add_chat(&registry, CHAT, ORIGIN);
            add_chat(&registry, FAILED, ORIGIN);
            for (scope, workspace_read, expected) in [
                (CliTargetScope::ThisExecutor, true, 403),
                (CliTargetScope::AllExecutors, false, 403),
                (CliTargetScope::AllExecutors, true, 200),
            ] {
                for case in scoped_pages(scope, workspace_read) {
                    let operation = case.operation;
                    let (reply, guard) = dispatch(case, &registry, true).await;
                    assert!(
                        registry.chat_ownership(CHAT, TARGET).is_some(),
                        "{operation}"
                    );
                    assert_eq!(
                        reply.status, expected,
                        "{operation}, {scope:?}, workspace read: {workspace_read}"
                    );
                    if expected == 403 {
                        assert_eq!(
                            reply.body.as_value()["errorCode"],
                            ErrorCode::CLI_ACCESS_DENIED.as_str(),
                            "{operation}"
                        );
                        assert!(
                            reply.body.as_value().get("handlerResult").is_none(),
                            "{operation}"
                        );
                    } else {
                        check_reply(operation, &reply);
                    }
                    guard(1024).unwrap();
                    move_chat(&registry, ORIGIN).await;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn delegated_reply_guard_rechecks_ownership_after_encoding_even_after_aba() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add_chat(&registry, CHAT, ORIGIN);
            add_chat(&registry, FAILED, ORIGIN);
            let [_, failed_search] = scoped_pages(CliTargetScope::ThisExecutor, false);
            let operation = failed_search.operation;
            let (reply, guard) = dispatch(failed_search, &registry, false).await;
            assert_eq!(reply.status, 200);
            check_reply(operation, &reply);
            guard(1024).unwrap();
            for owner in [TARGET, ORIGIN] {
                registry
                    .install_agent_ownership(
                        FAILED,
                        Some(owner.into()),
                        "/synthetic".into(),
                        Default::default(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
            }
            let error = guard(1024).unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::CLI_ACCESS_DENIED
            );
            let [stop, receipt, read] = targeted_cases();
            let [catalog, search] = scoped_pages(CliTargetScope::AllExecutors, false);
            for (case, status, code) in [
                (stop, 503, ErrorCode::CLI_OUTCOME_UNKNOWN),
                (receipt, 403, ErrorCode::CLI_ACCESS_DENIED),
                (read, 403, ErrorCode::CLI_ACCESS_DENIED),
                (catalog, 403, ErrorCode::CLI_ACCESS_DENIED),
                (search, 403, ErrorCode::CLI_ACCESS_DENIED),
            ] {
                let operation = case.operation;
                let (reply, guard) = dispatch(case, &registry, false).await;
                assert_eq!(reply.status, 200, "{operation}");
                check_reply(operation, &reply);
                guard(1024).unwrap();
                add_chat(&registry, FOREIGN_CHAT, TARGET);
                guard(1024).unwrap();
                assert!(
                    registry
                        .remove_chat(
                            FOREIGN_CHAT,
                            garcon_chats::store::ChatRemovalReason::UserDeletion
                        )
                        .unwrap()
                );
                guard(1024).unwrap();
                move_chat(&registry, TARGET).await;
                move_chat(&registry, ORIGIN).await;
                let error = guard(1024).unwrap_err();
                let error = as_domain_error(error.as_ref()).unwrap();
                assert_eq!((error.status, error.code), (status, code), "{operation}");
            }
        })
        .await;
}

#[tokio::test]
async fn this_executor_scope_requires_exact_explicit_and_related_targets() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add_chat(&registry, CHAT, ORIGIN);
            add_chat(&registry, FOREIGN_CHAT, TARGET);
            add_chat(&registry, OWN_PARENT, ORIGIN);
            let routes =
                HttpControllerCliRoutes::new(&RouteMap::new()).with_chat_registry(registry.clone());
            let scope = CliTargetScope::ThisExecutor;
            let check = |operation, query, body, allowed: bool| {
                let request = request(operation, query, body, None);
                match routes.target_assertion(&request, ORIGIN, scope) {
                    Ok(check) => {
                        assert!(allowed, "permitted {request:?}");
                        check().unwrap();
                    }
                    Err(error) => {
                        assert!(!allowed, "refused {request:?}: {error}");
                        assert_eq!(
                            (error.status, error.code),
                            (403, ErrorCode::CLI_ACCESS_DENIED)
                        );
                    }
                }
            };
            for (target, allowed) in [(None, false), (Some(ORIGIN), true), (Some(TARGET), false)] {
                let mut body = json!({"chatId":CHAT, "handoff":{"target":{}}});
                if let Some(target) = target {
                    body["handoff"]["target"]["executorId"] = json!(target);
                }
                check("POST /api/v1/chats/run", json!([]), body, allowed);
            }
            check(
                "POST /api/v1/chats/run",
                json!([]),
                json!({"chatId":CHAT}),
                true,
            );
            for (executor, allowed) in [(ORIGIN, true), (TARGET, false)] {
                check(
                    "GET /api/v1/models",
                    json!([["executorId", executor]]),
                    Value::Null,
                    allowed,
                );
                for operation in [
                    "POST /api/v1/tickets/project-default",
                    "POST /api/v1/chats/lookup-native-session",
                ] {
                    check(
                        operation,
                        json!([]),
                        json!({"executorId":executor}),
                        allowed,
                    );
                }
            }
            for (parent, allowed) in [
                (None, true),
                (Some(OWN_PARENT), true),
                (Some(FOREIGN_CHAT), false),
            ] {
                check(
                    "PUT /api/v1/chats/parent",
                    json!([]),
                    json!({"chatId":CHAT,"parentChatId":parent}),
                    allowed,
                );
            }
            registry
                .set_delegation_parent_phased(CHAT, Some(ChatId::parse_str(FOREIGN_CHAT).unwrap()))
                .await
                .unwrap()
                .unwrap();
            for parent in [None, Some(OWN_PARENT)] {
                check(
                    "PUT /api/v1/chats/parent",
                    json!([]),
                    json!({"chatId":CHAT,"parentChatId":parent}),
                    false,
                );
            }
            for (query, allowed) in [
                (json!([["chatId", CHAT]]), true),
                (json!([]), false),
                (json!([["chatId", CHAT], ["chatId", CHAT]]), false),
                (json!([["chatId", CHAT], ["chatId", FOREIGN_CHAT]]), false),
            ] {
                check(
                    "GET /api/v1/chats/turn-receipt",
                    query,
                    Value::Null,
                    allowed,
                );
            }
            for (operation, query, body) in [
                ("GET /api/v1/models", json!([]), Value::Null),
                (
                    "GET /api/v1/models",
                    json!([["executorId", ORIGIN], ["executorId", TARGET]]),
                    Value::Null,
                ),
                ("POST /api/v1/tickets/project-default", json!([]), json!({})),
                (
                    "POST /api/v1/chats/lookup-native-session",
                    json!([]),
                    json!({}),
                ),
            ] {
                let error = parse_controller_cli_request(&payload(operation, query, body))
                    .err()
                    .unwrap();
                assert_eq!(
                    (error.status, error.code),
                    (400, ErrorCode::VALIDATION_FAILED),
                    "{operation}"
                );
            }
        })
        .await;
}
