use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, mpsc},
    thread::{self, ThreadId},
};

use garcon_base::{
    keyed_lock::LockAborted,
    task_worker::{TaskFailure, TaskWorker},
};
use garcon_chats::token_fitting::{
    budget::estimate_handoff_tokens,
    carryover::{CompactionBudget, CompactionDestination},
    client::{TokenFitting, TokenFittingWorker},
};
use garcon_contract::{
    chat_types::parse_chat_messages, error_codes::ErrorCode,
    handoff_sizing::usable_handoff_token_budget, transcript_seed::create_carryover_transcript,
};
use garcon_interface::domain_error::{DomainError, as_domain_error};
use garcon_js::json;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

enum Job {
    Block {
        entered: oneshot::Sender<ThreadId>,
        release: mpsc::Receiver<()>,
    },
    Work(u8),
    Fail,
    Exit,
}

fn worker() -> TaskWorker<Job, (), (u8, ThreadId)> {
    TaskWorker::new(
        "garcon-token-fitting-test",
        "Token fitting",
        |label| {
            DomainError::new(
                ErrorCode::TRANSCRIPT_WORK_BUSY,
                format!("{label} capacity is full. Try again later."),
                503,
                true,
            )
            .into()
        },
        |job, _, _| {
            let thread_id = thread::current().id();
            let value = match job {
                Job::Block { entered, release } => {
                    let _ = entered.send(thread_id);
                    let _ = release.recv();
                    0
                }
                Job::Work(value) => value,
                Job::Fail => return Err(TaskFailure::new("synthetic task failure")),
                Job::Exit => panic!("synthetic worker loss"),
            };
            Ok((value, thread_id))
        },
    )
}

async fn start_pending<F: Future>(future: F) -> Pin<Box<F>> {
    let mut future = Box::pin(future);
    assert!(futures::poll!(&mut future).is_pending());
    future
}

fn blocked_job() -> (Job, oneshot::Receiver<ThreadId>, mpsc::Sender<()>) {
    let (notify, entered) = oneshot::channel();
    let (release, receiver) = mpsc::channel();
    (
        Job::Block {
            entered: notify,
            release: receiver,
        },
        entered,
        release,
    )
}

#[tokio::test]
async fn bounds_queued_tasks_and_releases_an_aborted_waiting_slot() {
    LocalSet::new()
        .run_until(async {
            let worker = worker();
            let (blocked, entered, release) = blocked_job();
            let running = start_pending(worker.run(blocked, vec![], None)).await;
            let running_thread = entered.await.unwrap();
            assert_ne!(running_thread, thread::current().id());
            let abort = CancellationToken::new();
            let cancelled = start_pending(worker.run(Job::Work(100), vec![], Some(&abort))).await;
            let mut waiters = Vec::new();
            for value in 1..=7 {
                waiters.push(start_pending(worker.run(Job::Work(value), vec![], None)).await);
            }
            let err = worker.run(Job::Work(101), vec![], None).await.unwrap_err();
            assert!(err.is::<DomainError>());
            let domain = as_domain_error(err.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::TRANSCRIPT_WORK_BUSY);
            assert_eq!(domain.status, 503);
            assert!(domain.retryable);
            assert_eq!(
                domain.message,
                "Token fitting capacity is full. Try again later."
            );
            abort.cancel();
            let mut replacement = Box::pin(worker.run(Job::Work(8), vec![], None));
            let admitted = futures::poll!(&mut replacement);
            assert!(
                admitted.is_pending(),
                "cancelled slot was not reusable: {admitted:?}"
            );
            assert!(cancelled.await.unwrap_err().is::<LockAborted>());
            release.send(()).unwrap();
            assert_eq!(running.await.unwrap(), (0, running_thread));
            for (index, waiting) in waiters.into_iter().enumerate() {
                assert_eq!(waiting.await.unwrap(), ((index + 1) as u8, running_thread));
            }
            assert_eq!(replacement.await.unwrap(), (8, running_thread));
            worker.close();
        })
        .await;
}

#[tokio::test]
async fn abandons_an_aborted_running_task_and_serves_the_next_task_from_a_fresh_worker() {
    LocalSet::new()
        .run_until(async {
            let worker = worker();
            let abort = CancellationToken::new();
            let (blocked, entered, release) = blocked_job();
            let running = start_pending(worker.run(blocked, vec![], Some(&abort))).await;
            let old = entered.await.unwrap();
            let mut next = start_pending(worker.run(Job::Work(7), vec![], None)).await;
            abort.cancel();
            assert!(running.await.unwrap_err().is::<LockAborted>());
            assert!(futures::poll!(&mut next).is_pending());
            release.send(()).unwrap();
            let (value, new) = next.await.unwrap();
            assert_eq!(value, 7);
            assert_ne!(old, new, "cancelled worker must not run the next task");
            worker.close();
        })
        .await;
}

#[tokio::test]
async fn reports_task_failures_and_recovers_after_losing_the_worker() {
    LocalSet::new()
        .run_until(async {
            let worker = worker();
            let (_, initial) = worker.run(Job::Work(1), vec![], None).await.unwrap();
            let fail = worker.run(Job::Fail, vec![], None).await.unwrap_err();
            assert_eq!(fail.to_string(), "synthetic task failure");
            assert_eq!(
                worker.run(Job::Work(2), vec![], None).await.unwrap(),
                (2, initial)
            );
            let (exit, next) = tokio::join!(
                worker.run(Job::Exit, vec![], None),
                worker.run(Job::Work(3), vec![], None),
            );
            assert_eq!(
                exit.unwrap_err().to_string(),
                "Token fitting worker failed: synthetic worker loss"
            );
            let (value, replacement) = next.unwrap();
            assert_eq!(value, 3);
            assert_ne!(replacement, initial);
            worker.close();
        })
        .await;
}

#[tokio::test]
async fn rejects_running_queued_and_later_tasks_once_closed() {
    LocalSet::new()
        .run_until(async {
            let worker = worker();
            let (blocked, entered, release) = blocked_job();
            let running = start_pending(worker.run(blocked, vec![], None)).await;
            entered.await.unwrap();
            let waiting = start_pending(worker.run(Job::Work(1), vec![], None)).await;
            worker.close();
            assert_eq!(
                running.await.unwrap_err().to_string(),
                "Token fitting is closed"
            );
            assert_eq!(
                waiting.await.unwrap_err().to_string(),
                "Token fitting is closed"
            );
            assert_eq!(
                worker
                    .run(Job::Work(2), vec![], None)
                    .await
                    .unwrap_err()
                    .to_string(),
                "Token fitting is closed"
            );
            release.send(()).unwrap();
        })
        .await;
}

#[tokio::test]
async fn worker_preserves_assessment_and_projects_the_turns_selected_for_the_prompt() {
    LocalSet::new()
        .run_until(async {
            let probes: Vec<Value> = json::from_str(include_str!("../fixtures/token-fitting-worker.json")).unwrap();
            let worker = TokenFittingWorker::new();
            for (probe, (turns, words, kept)) in probes.into_iter().zip([(2, 10, 1), (150, 80, 3), (20, 320, 1), (30, 20, 3)]) {
                let timestamp = "2026-01-01T00:00:00.000Z";
                let mut input = vec![serde_json::json!({"type":"transcript-notice", "timestamp":timestamp, "content":"Synthetic output lost", "detail":{"type":"publication-gap"}})];
                for index in 0..turns {
                    input.extend([
                        serde_json::json!({"type":"user-message", "timestamp":timestamp, "content":format!("Request {index}")}),
                        serde_json::json!({"type":"bash-tool-use", "timestamp":timestamp, "toolId":format!("tool-{index}"), "command":format!("run --step {index}")}),
                        serde_json::json!({"type":"assistant-message", "timestamp":timestamp, "content":format!("Result {index}: {}", "zebra     piano".repeat(words))}),
                    ]);
                }
                let messages = Arc::new(parse_chat_messages(&Value::Array(input)).unwrap());
                let destination = &probe["destination"];
                let assessment = worker
                    .assess_carryover(Arc::clone(&messages), None)
                    .await
                    .unwrap();
                assert_eq!(
                    format!("{:x}", Sha256::digest(serde_json::to_vec(&assessment).unwrap())),
                    probe["assessmentSha256"].as_str().unwrap()
                );
                let window = probe["window"].as_f64().unwrap();
                let maximum = probe["maximumEntryBudget"].as_f64();
                let budget = maximum.map_or(CompactionBudget::Initial, CompactionBudget::ReducedHistory);
                let fitted = worker
                    .fit_compaction_prompt(
                        Arc::clone(&messages),
                        CompactionDestination {
                            agent_id: destination["agentId"].as_str().unwrap().into(),
                            model: destination["model"].as_str().unwrap().into(),
                            prompt: destination["prompt"].as_str().map(str::to_owned),
                        },
                        window,
                        budget,
                        None,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let usable = usable_handoff_token_budget(window);
                assert!(estimate_handoff_tokens(&fitted.prompt) as f64 <= usable);
                assert!(fitted.prompt.contains("Their next instruction is: <Keep> going"));
                if let Some(maximum) = maximum {
                    assert!(fitted.entry_budget_tokens <= maximum);
                }
                if let Some((_, recent)) = fitted.prompt.split_once("<recent-context>\n") {
                    let recent = recent.strip_suffix("\n</recent-context>").unwrap();
                    assert_eq!(recent, fitted.recent.prefix());
                } else {
                    assert_eq!(turns, 20);
                }
                let summary = probe["summary"].as_str().unwrap();
                let projection = fitted.recent.with_summary(summary).unwrap();
                let retained = &messages[messages.len() - kept * 3..];
                let expected: Vec<_> = messages[..1].iter().chain(retained).cloned().collect();
                let context = create_carryover_transcript(&expected, 0.0, Some(summary)).unwrap().unwrap();
                assert_eq!(projection, context);
            }
            worker.close();
        })
        .await;
}
