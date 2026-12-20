use garcon_contract::preambles::ChatPreambleSelection;
use garcon_execution::session_types::PrepareProjectPathUpdateRequest;
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution::{
        AgentPrepareProjectPathUpdateRequest, AgentPreparedProjectPathUpdate,
        AgentProjectPathUpdates,
    },
    resources::AgentProjectPathPreparation,
};
use garcon_js::OptionalNullable;

use super::*;

fn native(path: &str) -> AgentNativeSessionRef {
    serde_json::from_value(json!({"ownerId":"test","schemaVersion":1,"value":{"path":path}}))
        .unwrap()
}

#[derive(Default)]
struct Updates {
    requests: RefCell<Vec<AgentPrepareProjectPathUpdateRequest>>,
    settlements: RefCell<Vec<(&'static str, AgentProjectPathPreparation)>>,
}

fn preparation() -> AgentProjectPathPreparation {
    serde_json::from_value(json!({
        "kind": "project-path-preparation", "executorId": REMOTE, "instanceId": "instance-a",
        "integrationId": "test", "id": "path-update-a"
    }))
    .unwrap()
}

#[async_trait(?Send)]
impl AgentProjectPathUpdates for Updates {
    async fn prepare(
        &self,
        request: AgentPrepareProjectPathUpdateRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentPreparedProjectPathUpdate>> {
        self.requests.borrow_mut().push(request);
        Ok(Some(AgentPreparedProjectPathUpdate {
            preparation: preparation(),
            native_session: OptionalNullable::some(native("/recovered/session.jsonl")),
        }))
    }

    async fn commit(
        &self,
        preparation: AgentProjectPathPreparation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.settlements.borrow_mut().push(("commit", preparation));
        Ok(())
    }

    async fn rollback(
        &self,
        preparation: AgentProjectPathPreparation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.settlements
            .borrow_mut()
            .push(("rollback", preparation));
        Ok(())
    }
}

async fn fixture(
    root: &std::path::Path,
    path: &str,
) -> (Rc<ChatRegistry>, AgentRegistry, Rc<Updates>) {
    let chats = ChatRegistry::open(root).await.unwrap();
    let mut chat = NewChatRegistryEntry::new(
        parse_chat_id(&json!(CHAT)).unwrap(),
        "test".into(),
        "fixture-model".into(),
        path.into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    );
    chat.entry.executor_id = OptionalNullable::some(REMOTE.into());
    chat.entry.agent_session_id = Some("session-1".into());
    chat.entry.native_session = Some(native("/old/session.jsonl"));
    chats.add_chat(chat).unwrap();
    let updates = Rc::new(Updates::default());
    let mut integration = Rc::into_inner(fixture_integration(None, None)).unwrap();
    integration.project_path_updates = Some(updates.clone());
    let directory = Rc::new(AgentDirectory::new(Rc::new(DirectoryFixture(Rc::new(
        integration,
    )))));
    let logger = Rc::new(create_logger("test"));
    let registry = AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: Rc::new(IdleFacets),
            directory: directory.clone(),
            ledger: Rc::new(IdleFacets),
            detached_failures: Rc::new(DetachedFailures::new(logger.clone())),
        },
        directory,
        get_carry_over_revision: Rc::new(|_| "carry-1".into()),
        ownership_transfer_pending: Rc::new(|_| false),
        logger,
    });
    (chats, registry, updates)
}

fn request() -> PrepareProjectPathUpdateRequest {
    PrepareProjectPathUpdateRequest {
        chat_id: parse_chat_id(&json!(CHAT)).unwrap(),
        agent_session_id: Some("session-1".into()),
        previous_project_path: "/old".into(),
        next_project_path: "/next".into(),
        native_session: Some(native("/recovered/session.jsonl")),
    }
}

#[tokio::test]
async fn forwards_the_resolved_native_session_and_preserves_the_preparation_result() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (chats, registry, updates) = fixture(root.path(), "/old").await;
            let result = registry
                .prepare_project_path_update(&chats, "test", &preparation().scope, request())
                .await
                .unwrap()
                .unwrap();
            let recovered = native("/recovered/session.jsonl");
            assert_eq!(
                result.native_session().as_option().copied(),
                Some(&recovered)
            );
            result.commit().await.unwrap();
            result.rollback().await.unwrap();
            assert_eq!(
                *updates.settlements.borrow(),
                [("commit", preparation()), ("rollback", preparation())]
            );
            let requests = updates.requests.borrow();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].chat.chat_id, CHAT);
            assert_eq!(
                requests[0].chat.agent_session_id.as_deref(),
                Some("session-1")
            );
            assert_eq!(requests[0].chat.project_path, "/old");
            assert_eq!(requests[0].chat.native_session.as_ref(), Some(&recovered));
            assert_eq!(requests[0].next_project_path, "/next");
            assert_eq!(
                chats.get_chat(CHAT).unwrap().native_session,
                Some(native("/old/session.jsonl"))
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_stale_request_before_calling_the_provider() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (chats, registry, updates) = fixture(root.path(), "/changed").await;
            let error = registry
                .prepare_project_path_update(&chats, "test", &preparation().scope, request())
                .await
                .err()
                .unwrap();
            assert_eq!(
                error.to_string(),
                format!("Session changed while preparing project path: {CHAT}")
            );
            assert!(updates.requests.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn rejects_a_preparation_from_another_worker_before_publication() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (chats, registry, updates) = fixture(root.path(), "/old").await;
            let mut scope = preparation().scope;
            scope.instance_id = "instance-b".into();
            let error = registry
                .prepare_project_path_update(&chats, "test", &scope, request())
                .await
                .err()
                .unwrap();
            assert_eq!(
                error.downcast_ref::<AgentCallError>().unwrap().outcome,
                AgentDeliveryOutcome::Unknown
            );
            assert!(updates.settlements.borrow().is_empty());
        })
        .await;
}
