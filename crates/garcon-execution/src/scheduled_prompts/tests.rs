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
    scheduled_prompts::{
        SCHEDULED_PROMPT_CHAT_ID_TOKEN, SCHEDULED_PROMPT_MAX_LENGTH, ScheduledPromptRunOutcome,
        normalize_scheduled_prompt,
    },
    template_tokens::RuntimeTemplateValues,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{
    Clock, InvalidTimeValue,
    clock::{ManualClock, to_iso_string},
    date_parse::{IntlTimeZone, date_parse},
    utf16,
};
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

#[derive(Default)]
struct DispatchCommands {
    calls: RefCell<Vec<Value>>,
    existing_outcome: Option<ScheduledPromptRunOutcome>,
    start_id: Option<ChatId>,
    /// A set value is the next start reply, in place of the allocated chat.
    start_reply: RefCell<Option<Option<ChatId>>>,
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
            Some(ScheduledPromptRunOutcome::Queued) => Ok(ScheduledExistingChatOutcome::Queued {
                chat_id,
                entry_id: "fixture-entry".into(),
            }),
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
        match self.start_reply.borrow_mut().take() {
            Some(reply) => Ok(reply),
            None => Ok(Some(id)),
        }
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
        start_reply: RefCell::default(),
    });
    let allocations = Rc::new(Cell::new(0));
    let count = allocations.clone();
    let ids = RefCell::new(VecDeque::from(script.ids));
    let clock = Rc::new(DispatchClock {
        at: ManualClock::default(),
        reads: Cell::default(),
    });
    let zone = IntlTimeZone::parse("America/Los_Angeles").unwrap();
    let dispatcher = ScheduledPromptDispatcher::with_template_values(
        commands.clone(),
        Rc::new(move || {
            count.set(count.get() + 1);
            Ok(ids.borrow_mut().pop_front().unwrap())
        }),
        clock.clone(),
        Rc::new(move |chat_id, at| {
            let iso = to_iso_string(at)?;
            Ok(RuntimeTemplateValues {
                chat_id: chat_id.into(),
                current_date: utf16::slice(&iso, 0, Some(10)).into(),
                current_date_local: zone
                    .calendar_day(at)
                    .map_err(|_| InvalidTimeValue)?
                    .to_string(),
            })
        }),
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

fn chat_id(text: &str) -> ChatId {
    ChatId::parse_str(text).unwrap()
}

fn dispatch_prompt(
    target: Value,
    prompt: &str,
) -> garcon_contract::scheduled_prompts::ScheduledPrompt {
    normalize_scheduled_prompt(&json!({
        "id": "prompt-a", "enabled": true,
        "schedule": {"type": "once", "nextRunAt": "2030-01-01T09:00:00.000Z"},
        "target": target, "prompt": prompt,
        "createdAt":"2029-01-01T00:00:00.000Z", "updatedAt":"2029-01-01T00:00:00.000Z"
    }))
    .unwrap()
}

fn new_chat_target() -> Value {
    json!({
        "type": "new-chat", "agentId": "codex", "projectPath": "/synthetic/project",
        "model": "synthetic-model", "apiProviderId": null, "modelEndpointId": null,
        "modelProtocol": null, "permissionMode": "acceptEdits", "thinkingMode": "high",
        "agentSettingsById": {"codex": {"ownerId": "codex", "schemaVersion": 2, "values": {}}},
        "tags": [], "preambleChoice": {"mode": "defaults"},
    })
}

// The second value counts how often the dispatcher asked for a chat ID.
fn limited_dispatcher(
    commands: Rc<DispatchCommands>,
    allocate: Rc<dyn Fn() -> ExecutorResult<ChatId>>,
) -> (ScheduledPromptDispatcher, Rc<Cell<usize>>) {
    let allocations = Rc::new(Cell::new(0));
    let counted = Rc::clone(&allocations);
    (
        ScheduledPromptDispatcher::with_template_values(
            commands,
            Rc::new(move || {
                counted.set(counted.get() + 1);
                allocate()
            }),
            Rc::new(DispatchClock {
                at: ManualClock::default(),
                reads: Cell::default(),
            }),
            Rc::new(|chat_id, _| {
                Ok(RuntimeTemplateValues {
                    chat_id: chat_id.into(),
                    current_date: "2030-01-01".into(),
                    current_date_local: "2030-01-01".into(),
                })
            }),
        ),
        allocations,
    )
}

#[tokio::test]
async fn rejects_an_oversized_rendered_prompt_before_allocating_or_submitting() {
    let oversized = format!(
        "{}{SCHEDULED_PROMPT_CHAT_ID_TOKEN}",
        "x".repeat(SCHEDULED_PROMPT_MAX_LENGTH - SCHEDULED_PROMPT_CHAT_ID_TOKEN.len())
    );
    let commands = Rc::new(DispatchCommands::default());
    let (dispatcher, allocations) = limited_dispatcher(
        Rc::clone(&commands),
        Rc::new(|| Ok(chat_id("1783725900000000"))),
    );
    let error = dispatcher
        .dispatch(
            &dispatch_prompt(new_chat_target(), &oversized),
            "2030-01-01T09:00:00.000Z",
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Scheduled prompt exceeds the maximum length after variable expansion"
    );
    assert_eq!(allocations.get(), 0);
    assert!(commands.calls.borrow().is_empty());
}

#[tokio::test]
async fn fails_when_the_command_service_does_not_return_the_allocated_chat_id() {
    for reply in [None, Some(chat_id("1783725900000001"))] {
        let created = chat_id("1783725900000000");
        let commands = Rc::new(DispatchCommands::default());
        *commands.start_reply.borrow_mut() = Some(reply);
        let (dispatcher, allocations) =
            limited_dispatcher(Rc::clone(&commands), Rc::new(move || Ok(created.clone())));
        let error = dispatcher
            .dispatch(
                &dispatch_prompt(new_chat_target(), "Review the current work"),
                "2030-01-01T09:00:00.000Z",
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Scheduled chat start did not return the allocated chat ID"
        );
        assert_eq!(allocations.get(), 1);
        assert_eq!(commands.calls.borrow().len(), 1);
    }
}

#[tokio::test]
async fn reports_the_domain_error_for_a_persisted_existing_chat_id_that_renders_over_the_limit() {
    let created = "1783725900000000";
    // Exactly at the limit once the token renders the allocated chat's ID.
    let exact_for_canonical_id = format!(
        "{}{SCHEDULED_PROMPT_CHAT_ID_TOKEN}",
        "x".repeat(SCHEDULED_PROMPT_MAX_LENGTH - created.len())
    );
    let commands = Rc::new(DispatchCommands::default());
    let (dispatcher, _) = limited_dispatcher(
        Rc::clone(&commands),
        Rc::new(|| Ok(ChatId::parse_str(created).unwrap())),
    );
    let persisted = json!({
        "type": "existing-chat", "chatId": format!("{created}0"), "busyBehavior": "queue",
    });
    let error = dispatcher
        .dispatch(
            &dispatch_prompt(persisted, &exact_for_canonical_id),
            "2030-01-01T09:00:00.000Z",
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Scheduled prompt exceeds the maximum length after variable expansion"
    );
    assert!(commands.calls.borrow().is_empty());
}

mod scheduler;
