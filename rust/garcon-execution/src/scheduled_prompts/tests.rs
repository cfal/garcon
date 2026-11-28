use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::Path,
    rc::Rc,
    time::Duration,
};

use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::{
    chat_id::ChatId,
    scheduled_prompts::{ScheduledPromptRunOutcome, normalize_scheduled_prompt},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, clock::ManualClock, date_parse::date_parse};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{dispatcher::*, run_log::*, scheduler::cron_expression_for_utc_instant};

fn cases(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cases")
        .join(name)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DispatchScript {
    prompt: garcon_contract::scheduled_prompts::ScheduledPrompt,
    scheduled_for: Vec<String>,
    instants: Vec<String>,
    ids: Vec<ChatId>,
    existing_outcome: Option<ScheduledPromptRunOutcome>,
    start_id: Option<ChatId>,
}

struct DispatchCommands {
    calls: RefCell<Vec<Value>>,
    existing_outcome: Option<ScheduledPromptRunOutcome>,
    start_id: Option<ChatId>,
}

#[async_trait::async_trait(?Send)]
impl ScheduledPromptCommands for DispatchCommands {
    async fn submit_scheduled_existing_chat(
        &self,
        input: ScheduledExistingChatInput,
    ) -> ExecutorResult<ScheduledExistingChatOutcome> {
        self.calls.borrow_mut().push(serde_json::to_value(input)?);
        let chat_id = "123".into();
        match self.existing_outcome {
            None | Some(ScheduledPromptRunOutcome::Sent) => {
                Ok(ScheduledExistingChatOutcome::Sent { chat_id })
            }
            Some(ScheduledPromptRunOutcome::Queued) => {
                Ok(ScheduledExistingChatOutcome::Queued { chat_id })
            }
            Some(ScheduledPromptRunOutcome::SkippedBusy) => {
                Ok(ScheduledExistingChatOutcome::SkippedBusy { chat_id })
            }
            _ => Err("Invalid test outcome".into()),
        }
    }

    async fn submit_scheduled_start(
        &self,
        input: ScheduledChatStartInput,
    ) -> ExecutorResult<Option<ChatId>> {
        let id = self
            .start_id
            .clone()
            .unwrap_or_else(|| input.chat_id.clone());
        self.calls.borrow_mut().push(serde_json::to_value(input)?);
        Ok(Some(id))
    }
}

struct DispatchClock {
    at: ManualClock,
    reads: Cell<usize>,
}

impl Clock for DispatchClock {
    fn now_ms(&self) -> i64 {
        self.reads.set(self.reads.get() + 1);
        self.at.now_ms()
    }
}

async fn dispatch_script(script: DispatchScript) -> Value {
    let commands = Rc::new(DispatchCommands {
        calls: RefCell::default(),
        existing_outcome: script.existing_outcome,
        start_id: script.start_id,
    });
    let allocations = Rc::new(Cell::new(0));
    let count = allocations.clone();
    let ids = RefCell::new(VecDeque::from(script.ids));
    let clock = Rc::new(DispatchClock {
        at: ManualClock::default(),
        reads: Cell::default(),
    });
    let dispatcher = ScheduledPromptDispatcher::new(
        commands.clone(),
        Rc::new(move || {
            count.set(count.get() + 1);
            Ok(ids.borrow_mut().pop_front().unwrap())
        }),
        clock.clone(),
    );
    let mut results = Vec::new();
    for (scheduled_for, at) in script.scheduled_for.iter().zip(script.instants) {
        clock.at.set(date_parse(&at).unwrap());
        results.push(
            match dispatcher.dispatch(&script.prompt, scheduled_for).await {
                Ok(outcome) => json!({"outcome": outcome}),
                Err(error) => json!({"error": error.to_string()}),
            },
        );
    }
    json!({
        "results": results, "calls": &*commands.calls.borrow(),
        "allocations": allocations.get(), "clockReads": clock.reads.get(),
    })
}

#[test]
fn replays_dispatch_arguments_and_outcomes_from_the_original() {
    const CHILD: &str = "GARCON_SCHEDULED_DISPATCH_ORACLE";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "scheduled_prompts::tests::replays_dispatch_arguments_and_outcomes_from_the_original",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("TZ", "America/Los_Angeles")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(cases("scheduled-prompt-dispatcher"), |function, args| {
        if function != "runDispatchScript" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let script = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        Ok(runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), dispatch_script(script))
                .await
                .unwrap()
        }))
    });
}

#[test]
fn replays_run_log_retention_whitespace_and_utf16_limits() {
    replay(cases("scheduled-prompt-run-log"), |function, args| {
        if function != "runLogEntries" {
            return Err(CaseError::unhandled(function));
        }
        let count = args
            .first()
            .and_then(Value::as_u64)
            .ok_or_else(|| CaseError::undeliverable("entry count"))?;
        let records: Vec<ScheduledPromptRunRecord> =
            serde_json::from_value(unknown(function, args.get(1))?.into_owned())
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        let at = date_parse("2030-01-01T00:00:00.000Z").unwrap();
        let log = ScheduledPromptRunLog::default();
        for index in 0..count {
            log.append(
                ScheduledPromptRunRecord {
                    source: Some(ScheduledPromptRunSource {
                        scheduled_prompt_id: "repeat".into(),
                        prompt_label: "Continue the work".into(),
                    }),
                    outcome: ScheduledPromptRunOutcome::Sent,
                    chat_id: Some("123".into()),
                    message: format!("entry\n{index}"),
                },
                at,
            )
            .unwrap();
        }
        for record in records {
            log.append(record, at).unwrap();
        }
        let mut list = log.list();
        if let Some(first) = list.first_mut() {
            first.message = "mutated".into();
        }
        Ok(json!(log.list()))
    });
}

#[test]
fn replays_exact_utc_minute_expressions() {
    replay(cases("scheduled-prompt-cron"), |function, args| {
        if function != "cronExpressionForUtcInstant" {
            return Err(CaseError::unhandled(function));
        }
        let iso =
            text(function, args.first())?.ok_or_else(|| CaseError::undeliverable("date text"))?;
        Ok(json!(cron_expression_for_utc_instant(iso)))
    });
}

fn stored_prompt(id: &str, schedule: Value) -> garcon_contract::scheduled_prompts::ScheduledPrompt {
    normalize_scheduled_prompt(&json!({
        "id": id, "enabled": true, "schedule": schedule,
        "target": {"type":"existing-chat","chatId":"123","busyBehavior":"queue"},
        "prompt": format!("Synthetic prompt {id}\nsecond line"),
        "createdAt":"2029-01-01T00:00:00.000Z",
        "updatedAt":"2029-01-01T00:00:00.000Z"
    }))
    .unwrap()
}

mod scheduler;
