use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_cases::{CaseError, replay, text};
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet, time::Instant};

use super::*;

struct Fake {
    scenario: String,
    calls: RefCell<Vec<Value>>,
    release: RefCell<CancellationToken>,
    released: Notify,
    last_signal: RefCell<Option<CancellationToken>>,
}

impl Fake {
    fn new(scenario: &str) -> Rc<Self> {
        Rc::new(Self {
            scenario: scenario.into(),
            calls: RefCell::default(),
            release: RefCell::default(),
            released: Notify::new(),
            last_signal: RefCell::default(),
        })
    }

    fn context(self: &Rc<Self>) -> SteerFileContext {
        SteerFileContext::new(
            self.clone(),
            Rc::new(create_logger("steer-file-context-test")),
        )
    }
}

#[async_trait(?Send)]
impl ResolveFileMentions for Fake {
    async fn resolve(
        &self,
        content: &str,
        path: &str,
        executor: Option<&str>,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        self.calls.borrow_mut().push(json!([
            content,
            path,
            executor,
            options
                .signal
                .as_ref()
                .is_some_and(|signal| !signal.is_cancelled())
        ]));
        self.last_signal.replace(options.signal);
        match self.scenario.as_str() {
            "error" | "or-typed" => return Err("synthetic file error".into()),
            "capacity" | "one-per-chat" | "stalled" => {
                let release = self.release.borrow().clone();
                release.cancelled().await;
                self.released.notify_one();
            }
            _ => {}
        }
        Ok(format!("resolved: {content}"))
    }
}

fn input<'a>(chat_id: &'a str, content: &'a str, no_path: bool) -> SteerFileContextInput<'a> {
    SteerFileContextInput {
        chat_id,
        content,
        client_request_id: "steer-request",
        executor_id: Some("remote"),
        project_path: (!no_path).then_some("/project"),
    }
}

async fn trace(scenario: &str) -> Value {
    let fake = Fake::new(scenario);
    let context = fake.context();
    let result = if matches!(scenario, "capacity" | "one-per-chat") {
        let count = if scenario == "capacity" { 8 } else { 1 };
        let pending = futures::future::join_all((0..count).map(|index| {
            let context = &context;
            async move {
                context
                    .resolve(input(
                        &format!("chat-{index}"),
                        &format!("input-{index}"),
                        false,
                    ))
                    .await
                    .unwrap()
            }
        }));
        tokio::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        let repeat = context
            .resolve(input(
                if scenario == "capacity" {
                    "overflow"
                } else {
                    "chat-0"
                },
                "typed fallback",
                false,
            ))
            .await
            .unwrap();
        fake.release.borrow().cancel();
        json!([
            repeat,
            pending.await,
            context
                .resolve(input("chat-0", "next input", false))
                .await
                .unwrap()
        ])
    } else if scenario == "or-typed" {
        json!(
            context
                .resolve_or_typed(input("chat", "raw input", false))
                .await
        )
    } else {
        match context
            .resolve(input("chat", "raw input", scenario == "missing-path"))
            .await
        {
            Ok(result) => json!(result),
            Err(error) => json!({"error": error.to_string()}),
        }
    };
    json!({"result":result,"calls":&*fake.calls.borrow()})
}

#[test]
fn steer_file_context_matches_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/steer-file-context"
        ),
        |function, args| {
            if function != "steerFileContextTrace" {
                return Err(CaseError::unhandled(function));
            }
            let scenario = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            Ok(local.block_on(&runtime, trace(scenario)))
        },
    );
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_lookup_holds_capacity_until_the_original_read_settles() {
    LocalSet::new()
        .run_until(async {
            let fake = Fake::new("stalled");
            let context = fake.context();
            let start = Instant::now();
            assert_eq!(
                context
                    .resolve(input("chat", "first", false))
                    .await
                    .unwrap(),
                "first"
            );
            assert_eq!(start.elapsed(), FILE_CONTEXT_TIMEOUT);
            assert!(fake.last_signal.borrow().as_ref().unwrap().is_cancelled());
            assert_eq!(
                context
                    .resolve(input("chat", "second", false))
                    .await
                    .unwrap(),
                "second"
            );
            assert_eq!(fake.calls.borrow().len(), 1);
            fake.release.borrow().cancel();
            tokio::task::yield_now().await;
            assert_eq!(
                context
                    .resolve(input("chat", "third", false))
                    .await
                    .unwrap(),
                "resolved: third"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn tlv5_test_07_timed_out_steer_reads_release_capacity_when_they_settle() {
    LocalSet::new()
        .run_until(async {
            let fake = Fake::new("stalled");
            let context = fake.context();
            assert_eq!(
                context.resolve(input("peer", "peer", false)).await.unwrap(),
                "peer"
            );
            let peer_release = fake.release.take();
            assert!(fake.last_signal.borrow().as_ref().unwrap().is_cancelled());
            assert_eq!(*context.in_flight.borrow(), HashSet::from(["peer".into()]));

            for _ in 0..8 {
                let chats: Vec<_> = (0..IN_FLIGHT_LIMIT - 1)
                    .map(|index| format!("chat-{index}"))
                    .collect();
                let first_call = fake.calls.borrow().len();
                let timed_out = futures::future::join_all(
                    chats
                        .iter()
                        .map(|chat| context.resolve(input(chat, "typed context", false))),
                )
                .await;
                for result in timed_out {
                    assert_eq!(result.unwrap(), "typed context");
                }
                assert_eq!(context.in_flight.borrow().len(), IN_FLIGHT_LIMIT);
                assert_eq!(fake.calls.borrow().len() - first_call, chats.len());
                assert_eq!(
                    context
                        .resolve(input("overflow", "overflow", false))
                        .await
                        .unwrap(),
                    "overflow"
                );
                assert_eq!(fake.calls.borrow().len() - first_call, chats.len());

                fake.release.take().cancel();
                tokio::time::timeout(FILE_CONTEXT_TIMEOUT, async {
                    while context.in_flight.borrow().len() != 1 {
                        fake.released.notified().await;
                    }
                })
                .await
                .expect("settled reads must return their capacity");
                assert_eq!(*context.in_flight.borrow(), HashSet::from(["peer".into()]));
            }

            peer_release.cancel();
            tokio::time::timeout(FILE_CONTEXT_TIMEOUT, async {
                while !context.in_flight.borrow().is_empty() {
                    fake.released.notified().await;
                }
            })
            .await
            .expect("the settled peer must return its capacity");
        })
        .await;
}
