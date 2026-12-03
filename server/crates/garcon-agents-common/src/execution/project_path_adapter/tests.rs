use std::cell::Cell;

use tokio::{task::LocalSet, time::sleep};

use super::*;
use futures::poll;
use std::{io, pin::pin};
use tokio::sync::oneshot;

struct Change {
    commits: Cell<u32>,
    rollbacks: Cell<u32>,
    fail_commit: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Change {
    fn native_session(
        &self,
    ) -> OptionalNullable<&garcon_interface::transcript::AgentNativeSessionRef> {
        OptionalNullable::NULL
    }
    async fn commit(&self) -> ExecutorResult<()> {
        self.commits.update(|n| n + 1);
        if self.fail_commit.get() {
            return Err(std::io::Error::other("Synthetic uncertain commit").into());
        }
        Ok(())
    }
    async fn rollback(&self) -> ExecutorResult<()> {
        self.rollbacks.update(|n| n + 1);
        Ok(())
    }
}

fn scope() -> AgentResourceScope {
    AgentResourceScope {
        executor_id: "executor".into(),
        instance_id: "instance".into(),
        integration_id: "test".into(),
    }
}

fn request() -> AgentPrepareProjectPathUpdateRequest {
    garcon_js::json::from_str(r#"{
        "chat":{"chatId":"chat-1","agentId":"test","agentSessionId":"native","projectPath":"/old",
                "model":"model","nativeSession":null,"carryOverRevision":"revision","nativeSeedReceipt":null,
                "settings":{"ownerId":"test","schemaVersion":1,"values":{}}},
        "nextProjectPath":"/next"
    }"#).unwrap()
}

fn new_ids() -> Rc<dyn Fn() -> String> {
    let id = Cell::new(0);
    Rc::new(move || {
        id.update(|id| id + 1);
        id.get().to_string()
    })
}

fn code<T>(result: ExecutorResult<T>) -> AgentIntegrationErrorCode {
    result
        .err()
        .unwrap()
        .downcast_ref::<AgentCallError>()
        .unwrap()
        .code
}

#[tokio::test(start_paused = true)]
async fn commits_or_rolls_back_once_and_does_not_unblock_unknown_or_expired_decisions() {
    LocalSet::new()
        .run_until(async {
            let native = Rc::new(Change {
                commits: Cell::new(0),
                rollbacks: Cell::new(0),
                fail_commit: Cell::new(false),
            });
            let updates = create_agent_project_path_updates(
                scope(),
                Rc::new({
                    let native = native.clone();
                    move |request| {
                        let native = native.clone();
                        Box::pin(async move {
                            assert_eq!(request.next_project_path, "/next");
                            assert!(!request.signal.is_cancelled());
                            Ok(Some(native as Rc<dyn AgentProjectPathUpdatePreparation>))
                        })
                    }
                }),
                new_ids(),
            );
            let first = updates.prepare(request(), None).await.unwrap().unwrap();
            assert!(first.native_session.is_null());
            assert_eq!(
                code(updates.prepare(request(), None).await),
                AgentIntegrationErrorCode::SESSION_BUSY
            );
            updates
                .commit(first.preparation.clone(), None)
                .await
                .unwrap();
            assert_eq!(native.commits.get(), 1);
            assert_eq!(
                code(updates.commit(first.preparation, None).await),
                AgentIntegrationErrorCode::STALE_RESOURCE
            );
            let second = updates.prepare(request(), None).await.unwrap().unwrap();
            updates.rollback(second.preparation, None).await.unwrap();
            assert_eq!(native.rollbacks.get(), 1);

            let expired = updates.prepare(request(), None).await.unwrap().unwrap();
            sleep(Duration::from_secs(31)).await;
            assert_eq!(
                code(updates.rollback(expired.preparation, None).await),
                AgentIntegrationErrorCode::STALE_RESOURCE
            );
            assert_eq!(
                code(updates.prepare(request(), None).await),
                AgentIntegrationErrorCode::SESSION_BUSY
            );
            assert_eq!(native.rollbacks.get(), 1);

            let mut other = request();
            other.chat.chat_id = "chat-2".into();
            let unknown = updates.prepare(other.clone(), None).await.unwrap().unwrap();
            native.fail_commit.set(true);
            assert_eq!(
                updates
                    .commit(unknown.preparation, None)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Synthetic uncertain commit"
            );
            assert_eq!(
                code(updates.prepare(other, None).await),
                AgentIntegrationErrorCode::SESSION_BUSY
            );
        })
        .await;
}

#[tokio::test]
async fn a_path_refusal_permits_a_corrected_destination() {
    for expected in [
        AgentIntegrationErrorCode::SESSION_BUSY,
        AgentIntegrationErrorCode::SESSION_NOT_FOUND,
        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
        AgentIntegrationErrorCode::PROJECT_PATH_DESTINATION_REJECTED,
    ] {
        let (updates, seen) = refuses_first(Box::new(AgentIntegrationError::new(
            expected,
            "Path update refused",
            false,
            None,
        )));
        let first = updates.prepare(request(), None).await.unwrap_err();
        assert_eq!(
            first.downcast_ref::<AgentIntegrationError>().unwrap().code,
            expected
        );
        assert_corrected_path_available(updates, seen).await;
    }
}

type Destinations = Rc<RefCell<Vec<String>>>;

fn refuses_first(error: Box<dyn Error>) -> (Rc<dyn AgentProjectPathUpdates>, Destinations) {
    let seen = Destinations::default();
    let updates = create_agent_project_path_updates(
        scope(),
        Rc::new({
            let seen = seen.clone();
            let error = RefCell::new(Some(error));
            move |request| {
                seen.borrow_mut().push(request.next_project_path);
                let error = error.take();
                Box::pin(async move { error.map_or(Ok(None), Err) })
            }
        }),
        new_ids(),
    );
    (updates, seen)
}

async fn assert_corrected_path_available(
    updates: Rc<dyn AgentProjectPathUpdates>,
    seen: Destinations,
) {
    let mut corrected = request();
    corrected.next_project_path = "/correct".into();
    assert!(
        updates
            .prepare(corrected.clone(), None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(updates.prepare(corrected, None).await.unwrap().is_none());
    assert_eq!(*seen.borrow(), ["/next", "/correct", "/correct"]);
}

#[tokio::test]
async fn keeps_an_uncertain_path_preparation_blocked() {
    let unknown = AgentDeliveryOutcome::Unknown;
    for error in [
        Box::new(AgentIntegrationError::new(
            AgentIntegrationErrorCode::TIMEOUT,
            "Timed out",
            true,
            None,
        )) as Box<dyn Error>,
        Box::new(AgentIntegrationError::new(
            AgentIntegrationErrorCode::UNAVAILABLE,
            "Unavailable",
            true,
            None,
        )),
        Box::new(AgentIntegrationError::new(
            AgentIntegrationErrorCode::PROVIDER_FAILURE,
            "Native failure",
            false,
            None,
        )),
        Box::new(AgentCallError::with_code(
            unknown,
            "Lost result",
            AgentIntegrationErrorCode::SESSION_BUSY,
        )),
        Box::new(AgentCallError::with_code(
            unknown,
            "Lost refusal",
            AgentIntegrationErrorCode::PROJECT_PATH_DESTINATION_REJECTED,
        )),
    ] {
        let expected = error.to_string();
        let (updates, seen) = refuses_first(error);
        assert_eq!(
            updates
                .prepare(request(), None)
                .await
                .unwrap_err()
                .to_string(),
            expected
        );
        let mut retry = request();
        retry.next_project_path = "/retry".into();
        let blocked = updates.prepare(retry, None).await.unwrap_err();
        assert_eq!(
            blocked.to_string(),
            "Project path decision requires reconciliation"
        );
        assert_eq!(*seen.borrow(), ["/next"]);
    }
}

#[tokio::test]
async fn permits_retry_after_a_definite_path_preparation_refusal() {
    for outcome in [
        AgentDeliveryOutcome::Rejected,
        AgentDeliveryOutcome::NotDispatched,
    ] {
        let (updates, seen) = refuses_first(Box::new(AgentCallError::new(outcome, "No change")));
        let first = updates.prepare(request(), None).await.unwrap_err();
        assert_eq!(
            first.downcast_ref::<AgentCallError>().unwrap().outcome,
            outcome
        );
        assert_corrected_path_available(updates, seen).await;
    }
}

#[tokio::test]
async fn path_capacity_is_reserved_before_native_mutation_and_ambiguity_stays_quarantined() {
    let mutations = Rc::new(Cell::new(0));
    let (release, held) = oneshot::channel();
    let updates = create_agent_project_path_updates(
        scope(),
        Rc::new({
            let mutations = mutations.clone();
            let held = RefCell::new(Some(held));
            move |request| {
                mutations.update(|count| count + 1);
                let wait = (request.chat.chat_id == "held").then(|| held.take().unwrap());
                Box::pin(async move {
                    if let Some(wait) = wait {
                        wait.await.unwrap();
                    }
                    Err(io::Error::other("Native result lost").into())
                })
            }
        }),
        new_ids(),
    );
    let path = |id: String| {
        let mut request = request();
        request.chat.chat_id = id;
        request
    };
    let mut preparing = pin!(updates.prepare(path("held".into()), None));
    assert!(poll!(&mut preparing).is_pending());
    let err = updates
        .prepare(path("held".into()), None)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Project path decision requires reconciliation"
    );
    for index in 1..64 {
        assert_eq!(
            updates
                .prepare(path(format!("chat-{index}")), None)
                .await
                .unwrap_err()
                .to_string(),
            "Native result lost"
        );
    }
    let overflow = || path("overflow".into());
    let err = updates.prepare(overflow(), None).await.unwrap_err();
    assert_eq!(err.to_string(), "Project path preparation budget exhausted");
    assert_eq!(
        err.downcast_ref::<AgentCallError>().unwrap().outcome,
        AgentDeliveryOutcome::NotDispatched
    );
    release.send(()).unwrap();
    assert_eq!(
        preparing.await.unwrap_err().to_string(),
        "Native result lost"
    );
    assert_eq!(
        updates
            .prepare(path("held".into()), None)
            .await
            .unwrap_err()
            .to_string(),
        "Project path decision requires reconciliation"
    );
    assert_eq!(
        updates
            .prepare(overflow(), None)
            .await
            .unwrap_err()
            .to_string(),
        "Project path preparation budget exhausted"
    );
    assert_eq!(mutations.get(), 64);
}
