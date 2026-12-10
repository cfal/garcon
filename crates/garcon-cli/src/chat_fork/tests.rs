use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use garcon_contract::chat_id::parse_chat_id;
use serde_json::{Value, json};

use crate::{
    abortable_delay::Cancelled,
    errors::{CliErrorPhase, CliExitCode},
    garcon_client::fake_runtime::{
        CHAT_ID, FakeRuntime, Reply, TIMESTAMP, acceptance, chat_entry, failure, fork_lineage,
    },
};

use super::*;

const SOURCE_CHAT_ID: &str = "1785337200123400";
const OTHER_CHAT_ID: &str = "1785337200123401";

fn chat_id(id: &str) -> ChatId {
    parse_chat_id(&json!(id)).unwrap()
}

/// Receipt polling without waiting.
struct Immediate;

#[async_trait::async_trait(?Send)]
impl ReceiptPollerDependencies for Immediate {
    fn now_ms(&self) -> i64 {
        0
    }

    fn random(&self) -> f64 {
        0.5
    }

    async fn delay(&self, _: u64, _: Option<&CancellationToken>) -> Result<(), Cancelled> {
        Ok(())
    }
}

/// Deterministic identities for one fork attempt sequence.
struct Identities {
    chat_ids: RefCell<VecDeque<ChatId>>,
    next_id: Cell<u32>,
}

impl Identities {
    fn new(chat_ids: &[&str]) -> Self {
        Self {
            chat_ids: RefCell::new(chat_ids.iter().map(|id| chat_id(id)).collect()),
            next_id: Cell::new(0),
        }
    }

    fn create_id(&self) -> String {
        self.next_id.set(self.next_id.get() + 1);
        format!("id-{}", self.next_id.get())
    }

    fn create_chat_id(&self) -> Result<ChatId, InvalidChatIdError> {
        Ok(self
            .chat_ids
            .borrow_mut()
            .pop_front()
            .expect("a chat ID for each attempt"))
    }
}

fn collision() -> Reply {
    Reply::error(409, "CHAT_ID_COLLISION", "The chat ID is taken")
}

fn forked() -> Reply {
    Reply::ok(json!({
        "success": true,
        "chat": chat_entry(CHAT_ID, fork_lineage(SOURCE_CHAT_ID)),
    }))
}

#[tokio::test]
async fn forks_into_a_fresh_chat_id_after_a_collision() {
    let identities = Identities::new(&[OTHER_CHAT_ID, CHAT_ID]);
    let create_id = || identities.create_id();
    let create_chat_id = || identities.create_chat_id();
    let dependencies = ChatForkDependencies {
        create_id: &create_id,
        create_chat_id: &create_chat_id,
        poller: &Immediate,
    };
    let targets = RefCell::new(Vec::new());
    let source = chat_id(SOURCE_CHAT_ID);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [collision(), forked()],
            create_fork(&source, false, &client, None, &dependencies, |id| {
                targets.borrow_mut().push(id.to_string());
            }),
        )
        .await;
    assert_eq!(result.unwrap().chat.id.as_str(), CHAT_ID);
    assert_eq!(targets.into_inner(), [OTHER_CHAT_ID, CHAT_ID]);
    let bodies = requests
        .iter()
        .map(|request| request.body.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        bodies,
        [
            json!({ "sourceChatId": SOURCE_CHAT_ID, "chatId": OTHER_CHAT_ID }),
            json!({ "sourceChatId": SOURCE_CHAT_ID, "chatId": CHAT_ID }),
        ]
    );
}

#[tokio::test]
async fn asks_for_a_handoff_fork_only_when_allowed() {
    let identities = Identities::new(&[CHAT_ID]);
    let create_id = || identities.create_id();
    let create_chat_id = || identities.create_chat_id();
    let dependencies = ChatForkDependencies {
        create_id: &create_id,
        create_chat_id: &create_chat_id,
        poller: &Immediate,
    };
    let source = chat_id(SOURCE_CHAT_ID);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [forked()],
            create_fork(&source, true, &client, None, &dependencies, |_| {}),
        )
        .await;
    assert!(result.is_ok());
    assert_eq!(requests[0].body["allowHandoffFork"], true);
}

#[tokio::test]
async fn gives_up_after_three_collisions() {
    let identities = Identities::new(&[OTHER_CHAT_ID, CHAT_ID, SOURCE_CHAT_ID]);
    let create_id = || identities.create_id();
    let create_chat_id = || identities.create_chat_id();
    let dependencies = ChatForkDependencies {
        create_id: &create_id,
        create_chat_id: &create_chat_id,
        poller: &Immediate,
    };
    let source = chat_id(SOURCE_CHAT_ID);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [collision(), collision(), collision()],
            create_fork(&source, false, &client, None, &dependencies, |_| {}),
        )
        .await;
    assert_eq!(requests.len(), 3);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            "could not allocate a unique fork chat ID after 3 attempts".into(),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn refuses_an_empty_fork_message_before_choosing_a_chat() {
    let identities = Identities::new(&[]);
    let create_id = || identities.create_id();
    let create_chat_id = || identities.create_chat_id();
    let dependencies = ChatForkDependencies {
        create_id: &create_id,
        create_chat_id: &create_chat_id,
        poller: &Immediate,
    };
    let source = chat_id(SOURCE_CHAT_ID);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [],
            submit_fork_run(
                &source,
                false,
                " \n\t",
                &client,
                None,
                &dependencies,
                |_| panic!("no target chat is chosen"),
            ),
        )
        .await;
    assert!(requests.is_empty());
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Arguments,
            "the fork message must not be empty".into(),
            CliExitCode::InvalidArguments
        )
    );
}

#[tokio::test]
async fn retries_a_fork_run_collision_with_new_identities_and_settles_its_turn() {
    let identities = Identities::new(&[OTHER_CHAT_ID, CHAT_ID]);
    let create_id = || identities.create_id();
    let create_chat_id = || identities.create_chat_id();
    let dependencies = ChatForkDependencies {
        create_id: &create_id,
        create_chat_id: &create_chat_id,
        poller: &Immediate,
    };
    let source = chat_id(SOURCE_CHAT_ID);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let mut accepted = acceptance("fork-run", "id-3");
    accepted["chat"] = chat_entry(CHAT_ID, fork_lineage(SOURCE_CHAT_ID));
    accepted["lineage"] = fork_lineage(SOURCE_CHAT_ID);
    let (result, requests) = runtime
        .serve(
            [collision(), Reply::ok(accepted)],
            submit_fork_run(
                &source,
                false,
                "Review it",
                &client,
                None,
                &dependencies,
                |_| {},
            ),
        )
        .await;
    let accepted = result.unwrap();
    let identity = |body: &Value| {
        (
            body["clientRequestId"].clone(),
            body["clientMessageId"].clone(),
            body["chatId"].clone(),
        )
    };
    assert_eq!(
        requests
            .iter()
            .map(|request| identity(&request.body))
            .collect::<Vec<_>>(),
        [
            (json!("id-1"), json!("id-2"), json!(OTHER_CHAT_ID)),
            (json!("id-3"), json!("id-4"), json!(CHAT_ID)),
        ]
    );
    assert_eq!(requests[1].target, "/api/v1/chats/fork-run");
    assert_eq!(requests[1].body["command"], "Review it");
    assert_eq!(requests[1].body["sourceChatId"], SOURCE_CHAT_ID);

    let pending = json!({
        "chatId": CHAT_ID,
        "turnId": "turn-1",
        "clientRequestId": "id-3",
        "acceptedAt": TIMESTAMP,
        "updatedAt": TIMESTAMP,
        "state": "pending",
    });
    let mut completed = pending.clone();
    completed["state"] = json!("completed");
    completed["settledAt"] = json!(TIMESTAMP);
    completed["output"] = json!({
        "availability": "available",
        "completeness": "complete",
        "text": "Reviewed",
    });
    let (result, requests) = runtime
        .serve(
            [Reply::ok(pending), Reply::ok(completed)],
            settle_fork_run(source, accepted, &client, None, &Immediate),
        )
        .await;
    let settled = result.unwrap();
    assert_eq!(settled.source_chat_id.as_str(), SOURCE_CHAT_ID);
    assert!(matches!(
        settled.turn_receipt,
        AgentTurnReceipt::Completed(_)
    ));
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.target
        == format!("/api/v1/chats/turn-receipt?chatId={CHAT_ID}&turnId=turn-1")));
}

#[tokio::test]
async fn returns_other_fork_run_refusals_unchanged() {
    let identities = Identities::new(&[CHAT_ID]);
    let create_id = || identities.create_id();
    let create_chat_id = || identities.create_chat_id();
    let dependencies = ChatForkDependencies {
        create_id: &create_id,
        create_chat_id: &create_chat_id,
        poller: &Immediate,
    };
    let source = chat_id(SOURCE_CHAT_ID);
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::error(
                409,
                "FORK_UNSUPPORTED",
                "Native fork unavailable",
            )],
            submit_fork_run(
                &source,
                false,
                "Review it",
                &client,
                None,
                &dependencies,
                |_| {},
            ),
        )
        .await;
    assert_eq!(requests.len(), 1);
    let Err(GarconClientError::Http(error)) = result else {
        panic!("expected an HTTP error, got {result:?}");
    };
    assert_eq!(error.error_code.as_deref(), Some("FORK_UNSUPPORTED"));
}
