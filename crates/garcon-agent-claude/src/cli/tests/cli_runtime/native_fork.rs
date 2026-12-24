use std::cell::Cell;

use crate::native_fork::ClaudeNativeForkPlan;
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use tokio_util::sync::CancellationToken;

use super::*;

struct CancelOnInitialize(CancellationToken);

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for CancelOnInitialize {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        panic!("cancelled native fork must not start a prompt")
    }
}

struct RefuseStart(CancellationToken);

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for RefuseStart {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        Err("synthetic native fork admission refusal".into())
    }
}

const SOURCE: &str = "11111111-1111-4111-8111-111111111111";
const TARGET: &str = "22222222-2222-4222-8222-222222222222";
const CHECKPOINT: &str = "33333333-3333-4333-8333-333333333333";

fn plan() -> ClaudeNativeForkPlan {
    ClaudeNativeForkPlan {
        target_chat_id: CHAT_ID.into(),
        source_session_id: SOURCE.into(),
        target_session_id: TARGET.into(),
        checkpoint_entry_id: CHECKPOINT.into(),
        model_endpoint_id: None,
        native_seed_receipt: None,
    }
}

#[tokio::test(start_paused = true)]
async fn native_fork_activates_after_initialize_and_resume_uses_only_the_child_id() {
    let spawner = Spawner::shared();
    let initial = FakeClaude::new();
    let resumed = FakeClaude::new();
    spawner.then(initial.clone()).then(resumed.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let activated = Rc::new(Cell::new(false));
        let mut request = start_request(TARGET, quiet());
        request.native_fork = Some(plan());
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            let initial = initial.clone();
            move || {
                assert!(initial.writes().iter().any(|message| {
                    message["type"] == "control_request"
                        && message["request"]["subtype"] == "initialize"
                }));
                assert!(initial.user_messages().is_empty());
                activated.set(true);
            }
        }));
        let turn = start(&runtime, request);
        initial.wait_for_written_user_message().await;
        assert!(activated.get());
        let initial_args = spawner.arguments(0);
        assert!(initial_args.contains(&format!("--resume={SOURCE}")));
        assert!(initial_args.contains(&"--fork-session".to_owned()));
        assert!(initial_args.contains(&format!("--resume-session-at={CHECKPOINT}")));
        assert!(initial_args.contains(&format!("--session-id={TARGET}")));
        enqueue_input_started(&initial).await;
        initial.push(json!({"type":"conversation_reset","new_conversation_id":"conversation-2"}));
        assert_eq!(turn.await.unwrap().unwrap(), TARGET);

        let next = resume(&runtime, resume_request(TARGET, quiet()));
        resumed.wait_for_written_user_message().await;
        let resume_args = spawner.arguments(1);
        assert!(resume_args.contains(&format!("--resume={TARGET}")));
        assert!(!resume_args.iter().any(|argument| {
            argument == "--fork-session"
                || argument == &format!("--resume={SOURCE}")
                || argument == &format!("--resume-session-at={CHECKPOINT}")
                || argument == &format!("--session-id={TARGET}")
        }));
        enqueue_result(&resumed).await;
        next.await.unwrap().unwrap();
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn native_fork_cancellation_during_initialize_never_activates_or_submits_a_prompt() {
    let spawner = Spawner::shared();
    let cancelled = CancellationToken::new();
    let process = FakeClaude::new().with_controls({
        let cancelled = cancelled.clone();
        move |request, _| {
            if request["subtype"] == "initialize" {
                cancelled.cancel();
                return Some(json!({"subtype":"success","response":{"commands":[]}}));
            }
            None
        }
    });
    spawner.then(process.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner, async {
        let activated = Rc::new(Cell::new(false));
        let mut request = start_request(TARGET, quiet());
        request.native_fork = Some(plan());
        request.execution.execution_admission = Some(Rc::new(CancelOnInitialize(cancelled)));
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            move || activated.set(true)
        }));
        let error = start(&runtime, request).await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "The operation was aborted.");
        assert!(!activated.get());
        assert!(process.user_messages().is_empty());
        assert!(runtime.session(TARGET).is_none());
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn native_fork_admission_refusal_never_activates_or_submits_a_prompt() {
    let spawner = Spawner::shared();
    let process = FakeClaude::new();
    spawner.then(process.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner, async {
        let activated = Rc::new(Cell::new(false));
        let mut request = start_request(TARGET, quiet());
        request.native_fork = Some(plan());
        request.execution.execution_admission =
            Some(Rc::new(RefuseStart(CancellationToken::new())));
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            move || activated.set(true)
        }));
        let error = start(&runtime, request).await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "synthetic native fork admission refusal");
        assert!(!activated.get());
        assert!(process.user_messages().is_empty());
        assert!(runtime.session(TARGET).is_none());
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn native_fork_checkpoint_refusal_never_activates_or_submits_a_prompt() {
    let spawner = Spawner::shared();
    let refused = FakeClaude::new().with_controls(|request, _| {
        (request["subtype"] == "initialize")
            .then(|| json!({"subtype":"error","error":"unknown checkpoint"}))
    });
    spawner.then(refused.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let activated = Rc::new(Cell::new(false));
        let mut request = start_request(TARGET, quiet());
        request.native_fork = Some(plan());
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            move || activated.set(true)
        }));
        let error = start(&runtime, request).await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "unknown checkpoint");
        assert!(!activated.get());
        assert!(refused.user_messages().is_empty());
        assert!(runtime.session(TARGET).is_none());
        assert!(
            spawner
                .arguments(0)
                .contains(&format!("--resume-session-at={CHECKPOINT}"))
        );
        runtime.shutdown().await.unwrap();
    })
    .await;
}
