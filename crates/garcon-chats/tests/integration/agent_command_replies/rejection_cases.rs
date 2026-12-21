use garcon_base::keyed_lock::KeyedLock;
use garcon_contract::garcon_command_rejection::{
    GarconCommandRejection, parse_garcon_command_rejection,
};
use garcon_interface::resources::ExecutorResult;

use super::*;

struct RejectionControl {
    fixture: Rc<Fixture>,
    lock: Rc<KeyedLock>,
    entered: CancellationToken,
}

#[async_trait(?Send)]
impl AgentCommandControl for RejectionControl {
    async fn deliver_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        panic!("parse rejections use the queue control path")
    }

    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        self.lock
            .run_exclusive(&format!("chat:{chat_id}"), || async {}, Some(signal))
            .await?;
        self.entered.cancel();
        self.fixture
            .queue_server_control_input(chat_id, input, signal)
            .await
    }
}

struct RejectionFixture {
    state: Rc<Fixture>,
    exists: Rc<Cell<bool>>,
    tasks: TaskTracker,
    entered: CancellationToken,
    replies: AgentCommandRejections,
}

impl RejectionFixture {
    fn new() -> Self {
        let state = Rc::new(Fixture::default());
        let exists = Rc::new(Cell::new(true));
        let mut context = state.context();
        let entered = CancellationToken::new();
        context.execution = Rc::new(RejectionControl {
            fixture: state.clone(),
            lock: context.chat_mutation_lock.clone(),
            entered: entered.clone(),
        });
        let exists_on_delivery = exists.clone();
        context.chat_exists = Rc::new(move |chat_id| chat_id == CHAT && exists_on_delivery.get());
        let tasks = context.tasks.clone();
        let replies = AgentCommandRejections::new(context, Rc::new(|_| true));
        Self {
            state,
            exists,
            tasks,
            entered,
            replies,
        }
    }

    async fn settle(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    fn controls(&self) -> Vec<GarconCommandRejection> {
        self.state
            .events
            .borrow()
            .iter()
            .map(|event| {
                assert_eq!(event["chatId"], CHAT);
                assert_eq!(event["transcriptViewId"], VIEW);
                assert_eq!(event["receipt"], Value::Null);
                let control =
                    parse_garcon_command_rejection(event["content"].as_str().unwrap()).unwrap();
                assert_eq!(control.source_view_id, VIEW);
                control
            })
            .collect()
    }
}

#[tokio::test]
async fn queues_one_grouped_view_qualified_control_input_without_a_user_row_receipt_or_extra_notice()
 {
    LocalSet::new()
        .run_until(async {
            let f = RejectionFixture::new();
            let mut source = rejection_source();
            f.replies.reject(source.clone(), candidates());
            f.settle().await;
            let first = f.controls();
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].source_ordinal, 2);
            assert_eq!(first[0].issues, candidates());

            source.notice_ordinal = 4;
            f.replies.reject(source, candidates());
            f.settle().await;
            let both = f.controls();
            assert_eq!(both.len(), 2);
            assert_eq!(both[0], first[0]);
            assert_eq!(both[1].source_ordinal, 4);
            assert_eq!(both[1].issues, candidates());
        })
        .await;
}

#[tokio::test]
async fn does_not_deliver_after_deletion_view_change_discard_or_shutdown() {
    LocalSet::new()
        .run_until(async {
            for fence in ["deleted", "view", "discard", "shutdown"] {
                let f = RejectionFixture::new();
                f.replies.reject(rejection_source(), candidates());
                match fence {
                    "deleted" => f.exists.set(false),
                    "view" => {
                        f.state.view.replace(Some(
                            transcript_view_id("22222222-2222-4222-8222-222222222222").unwrap(),
                        ));
                    }
                    "discard" => f.replies.discard_source(CHAT),
                    "shutdown" => f.replies.shutdown(),
                    _ => unreachable!(),
                }
                f.settle().await;
                assert!(f.controls().is_empty(), "{fence}");
            }
        })
        .await;
}

#[tokio::test]
async fn aborts_a_held_delivery_on_discard_or_shutdown_without_retrying() {
    LocalSet::new()
        .run_until(async {
            for shutdown in [false, true] {
                let f = RejectionFixture::new();
                f.state.hold.set(true);
                f.state.fail.set(true);
                f.replies.reject(rejection_source(), candidates());
                tokio::time::timeout(std::time::Duration::from_secs(5), f.entered.cancelled())
                    .await
                    .unwrap();
                assert_eq!(f.controls().len(), 1);
                let signal = f.state.signals.borrow()[0].clone();
                assert!(!signal.is_cancelled());
                if shutdown {
                    f.replies.shutdown();
                } else {
                    f.replies.discard_source(CHAT);
                }
                assert!(signal.is_cancelled());
                f.settle().await;
                assert_eq!(f.controls().len(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn a_delivery_failure_does_not_retry_or_append_a_second_diagnostic() {
    LocalSet::new()
        .run_until(async {
            let f = RejectionFixture::new();
            f.state.fail.set(true);
            f.replies.reject(rejection_source(), candidates());
            f.settle().await;
            assert_eq!(f.controls().len(), 1);
            f.replies.shutdown();
            f.replies.reject(rejection_source(), candidates());
            f.settle().await;
            assert_eq!(f.controls().len(), 1);
        })
        .await;
}
