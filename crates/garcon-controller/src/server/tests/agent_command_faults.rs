mod http_continuation;
mod http_control;
mod http_files;
mod http_fork;
mod http_ledger_cts;
mod http_project;
mod http_queue;
mod http_runs;
mod http_settings;
mod http_start;
mod http_steer;
mod idle_ledger_residency;
mod ledger_boundary_matrix;
mod ledger_conformance;
mod project_path_publication;
pub(super) mod provider;
mod read_fold_matrix;
mod registry_session_cache;
mod resend_restart;
mod scheduled_start;
mod script_handoff;
mod script_policy_denials;
#[cfg(any(target_os = "linux", windows))]
mod storage_decision_gate;
mod tickets;
mod transcript_publication;
mod workflow_signal_handoff;

use std::{
    cell::{Cell, RefCell},
    future::ready,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_base::{
    detached_failures::DetachedFailures, log::create_logger, panic_containment::test_fault,
    path_boundary::realpath,
};
use garcon_chats::{
    agent_command_replies::{
        AgentCommandControl, ServerControlDisposition, ServerControlInput, ServerControlReceipt,
    },
    native_activity::{
        NativeActivityBinding, NativeTranscriptActivity, NativeTranscriptActivityOptions,
    },
    native_activity_page_reader::NativeActivityCheck,
    store::NewChatRegistryEntry,
};
use garcon_contract::{
    chat_id::ChatId,
    chat_types::{ChatMessage, parse_chat_message},
    garcon_command_results::garcon_command_result_content,
    preambles::ChatPreambleSelection,
    script_permissions::ScriptPermissionKey,
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_execution::{
    agent_command_ports::AgentCommandQueue,
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_ledger::CommandLedgerStatus,
    transcript_mutation::{
        ReloadIntegrations, TranscriptMutationCoordinator, TranscriptMutationRegistry,
    },
    types::ChatExecutionCommands,
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    execution_runtime::ExecutionRuntimeApi,
    native_history::AgentImportedTranscriptRow,
    producer::{AgentFinalResponse, AgentProducedRow, AgentProducerEvent, AgentRunOutcome},
};
use garcon_ledger::{
    contracts::{
        LedgerRow, LedgerRowData, LedgerRowDraft, RunOutcome, TranscriptView, TranscriptViewId,
    },
    presentation::ledger_rows_to_transcript_messages,
    producer_lease::ProducerLease,
    reload::{TranscriptReloadOptions, TranscriptReloadService, TranscriptReloadServiceOptions},
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    store::{
        InitializeViewInput, LedgerPin, StageViewInput, TranscriptLedgerStore, TranscriptWatermark,
    },
};
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    config::ServerConfig,
    fault_points::{AGENT_COMMAND_REQUEST, AGENT_COMMAND_TURN_TERMINAL_WAIT},
    test_support::WatchdogPhases,
};

use super::{
    Controller, ControllerOptions, ControllerResources, bind_listener, config, for_test,
    hold_metadata_repair,
};
use provider::{AGENT, Local, MODEL, Provider, session, settings};

const CHAT: &str = "1111111111111111";
const AT: &str = "2030-01-01T00:00:00.000Z";
const RESULT_AT: &str = "2030-01-01T00:01:00.000Z";
const WAIT: Duration = Duration::from_secs(10);
const START: &str = "<garcon-start-agent ref=\"task\" agent=\"test\" model=\"synthetic-model\" title=\"Synthetic task\">Synthetic task.</garcon-start-agent>";

const CHILD_START_RULES: &[ScriptPermissionKey] = &[ScriptPermissionKey::RunChildChats];

fn allow_local_rules(policy: Value, keys: &[ScriptPermissionKey]) -> Value {
    use garcon_contract::script_permissions::{
        ScriptPermissionValue, WorkspaceScriptPolicySnapshot,
    };

    let mut policy: WorkspaceScriptPolicySnapshot = serde_json::from_value(policy).unwrap();
    policy.local_script.limit = serde_json::from_value(json!({"rules": keys.iter().map(|key| (*key, ScriptPermissionValue::Allow)).collect::<std::collections::BTreeMap<_,_>>() })).unwrap();
    json!(policy)
}

async fn grant_local_rules(controller: &Controller, keys: &[ScriptPermissionKey]) {
    let path = "/script-permissions/workspace";
    let (status, policy) = http_runs::request_json_at(controller, "GET", path, &Value::Null).await;
    assert_eq!(status, 200, "{policy}");
    let policy = allow_local_rules(policy, keys);
    let (status, updated) = http_runs::request_json_at(controller, "PUT", path, &policy).await;
    assert_eq!(status, 200, "{updated}");
}

fn fixture_writer(store: &TranscriptLedgerStore, chat: &str) -> ExecutorResult<LedgerPin> {
    Ok(store.pin_installed(&store.capture_chat_key(chat)?)?)
}

fn fixture_rows(store: &TranscriptLedgerStore, chat: &str) -> ExecutorResult<Vec<LedgerRow>> {
    let _pin = fixture_writer(store, chat)?;
    store.current_rows(chat)
}

fn fixture_watermark(
    store: &TranscriptLedgerStore,
    chat: &str,
) -> ExecutorResult<TranscriptWatermark> {
    let _pin = fixture_writer(store, chat)?;
    store.high_watermark(chat)
}

async fn seed_fixture_writer(store: &Rc<TranscriptLedgerStore>, chat: &str) -> LedgerPin {
    let key = store.register_chat_key(chat).unwrap();
    store.ensure_open_pinned(&key).await.unwrap()
}

async fn probe_fixture_writer(store: &Rc<TranscriptLedgerStore>, chat: &str) -> LedgerPin {
    let key = store.capture_chat_key(chat).unwrap();
    store.probe_existing_pinned(&key).await.unwrap().unwrap()
}

async fn start_local_fixture(
    config: ServerConfig,
    local: Rc<dyn ExecutionRuntimeApi>,
    transport: Option<crate::telegram::TelegramTransport>,
) -> Controller {
    let mut options = for_test(ControllerOptions::with_local_runtime(config, local));
    options.telegram_transport = transport;
    Controller::start_with(options).await.unwrap()
}

struct Fixture {
    controller: Controller,
    provider: Rc<Provider>,
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    view: TranscriptViewId,
    db: PathBuf,
    _root: tempfile::TempDir,
}

impl Fixture {
    async fn open(with_session: bool) -> Self {
        Self::open_using(with_session, Rc::new(Provider::default())).await
    }

    async fn open_with_telegram(
        with_session: bool,
        transport: crate::telegram::TelegramTransport,
    ) -> Self {
        Self::open_configured(
            tempfile::tempdir().unwrap(),
            with_session,
            Rc::new(Provider::default()),
            None,
            None,
            ControllerResources::default(),
            Some(transport),
        )
        .await
    }

    async fn open_using(with_session: bool, provider: Rc<Provider>) -> Self {
        Self::open_fixture(with_session, provider, None).await
    }

    async fn open_fixture(
        with_session: bool,
        provider: Rc<Provider>,
        target: Option<(&Rc<Provider>, &str)>,
    ) -> Self {
        Self::open_in(
            tempfile::tempdir().unwrap(),
            with_session,
            provider,
            target,
            None,
        )
        .await
    }

    async fn open_in(
        root: tempfile::TempDir,
        with_session: bool,
        provider: Rc<Provider>,
        target: Option<(&Rc<Provider>, &str)>,
        phases: Option<&mut WatchdogPhases>,
    ) -> Self {
        Self::open_with_resources(
            root,
            with_session,
            provider,
            target,
            phases,
            ControllerResources::default(),
        )
        .await
    }

    async fn open_with_resources(
        root: tempfile::TempDir,
        with_session: bool,
        provider: Rc<Provider>,
        target: Option<(&Rc<Provider>, &str)>,
        phases: Option<&mut WatchdogPhases>,
        resources: ControllerResources,
    ) -> Self {
        Self::open_configured(
            root,
            with_session,
            provider,
            target,
            phases,
            resources,
            None,
        )
        .await
    }

    async fn open_configured(
        root: tempfile::TempDir,
        with_session: bool,
        provider: Rc<Provider>,
        target: Option<(&Rc<Provider>, &str)>,
        mut phases: Option<&mut WatchdogPhases>,
        resources: ControllerResources,
        transport: Option<crate::telegram::TelegramTransport>,
    ) -> Self {
        let mut config = config(root.path());
        config.bind_address = "127.0.0.1".into();
        config.auth_disabled = true;
        if !(provider.fork_delay.get().is_zero() && provider.project_delay.get().is_zero()) {
            config.http_idle_timeout = std::time::Duration::from_secs(1);
        }
        let base = root.path().to_str().unwrap().to_owned();
        config.project_base_path = base.clone();
        if provider.endpoint_fixture.get() {
            http_settings::seed_endpoint(&config.config_dir, &config.workspace_dir);
        }
        let db = PathBuf::from(&config.workspace_dir)
            .join("transcript-ledgers")
            .join(CHAT)
            .join("ledger-v4.sqlite");
        let mut local = Local::new(base.clone(), &provider);
        if let Some((target, id)) = target {
            local = local.with_agent(target, id);
        }
        let local: Rc<dyn ExecutionRuntimeApi> = if provider.unreported_local.get() {
            Rc::new(Local::without_agents(None))
        } else {
            Rc::new(local)
        };
        let mut options = ControllerOptions::with_local_runtime(config, local);
        options.resources = resources;
        options.telegram_transport = transport;
        let controller = Box::pin(Controller::start_with(for_test(options)))
            .await
            .unwrap();
        if let Some(phases) = phases.as_deref_mut() {
            phases.enter("write and flush fixture registry");
        }
        let surface = controller.chats();
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(CHAT).unwrap(),
            AGENT.into(),
            MODEL.into(),
            base,
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        entry
            .entry
            .agent_settings_by_id
            .insert(AGENT.into(), settings());
        entry.entry.agent_ownership_epoch = "synthetic-epoch".into();
        let rows = if with_session {
            let established = session();
            entry.entry.agent_session_id = Some(established.agent_session_id.clone());
            entry.entry.native_session = established.native_session.clone();
            vec![LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Session {
                    detail: established,
                },
            }]
        } else {
            vec![]
        };
        let commands = &surface.execution.start_commands;
        let store = commands.transcript_store.clone();
        let ledger = commands.transcript_service.clone();
        let key = store.register_chat_key(CHAT).unwrap();
        let registry = surface.registry();
        timeout(WAIT, async {
            while !surface.startup_tasks().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("startup metadata repair did not settle");
        registry.add_chat(entry).unwrap();
        registry.flush().await.unwrap();
        if let Some(phases) = phases {
            phases.enter("seed fixture ledger (cold open and initial rows)");
        }
        let _pin = store.ensure_open_pinned(&key).await.unwrap();
        let view = store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &rows,
                },
            )
            .unwrap()
            .view_id;
        Self {
            controller,
            provider,
            ledger,
            store,
            view,
            db,
            _root: root,
        }
    }

    fn execution(&self) -> &Rc<ChatExecutionCoordinator> {
        &self.controller.chats().execution.runtime.coordinator
    }

    fn rows(&self, chat: &str) -> ExecutorResult<Vec<LedgerRow>> {
        fixture_rows(&self.store, chat)
    }

    fn watermark(&self, chat: &str) -> ExecutorResult<TranscriptWatermark> {
        fixture_watermark(&self.store, chat)
    }

    fn with_writer<T>(
        &self,
        chat: &str,
        operation: impl FnOnce() -> ExecutorResult<T>,
    ) -> ExecutorResult<T> {
        let _pin = fixture_writer(&self.store, chat)?;
        operation()
    }

    fn submission(
        &self,
        view: &TranscriptViewId,
        client_message_id: &str,
    ) -> ExecutorResult<Option<LedgerRow>> {
        self.with_writer(CHAT, || {
            self.store
                .find_submission_row(CHAT, view, client_message_id)
                .map_err(Into::into)
        })
    }

    fn assert_no_view(&self, chat: &str) {
        let path = self
            ._root
            .path()
            .join("workspace/transcript-ledgers")
            .join(chat)
            .join("ledger-v4.sqlite");
        if path.try_exists().unwrap() {
            let connection = rusqlite::Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let views: i64 = connection
                .query_row(
                    "SELECT count(*) FROM transcript_views WHERE status = 'current'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(views, 0, "unexpected current view for {chat}");
        }
    }

    fn append(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        rows: &[LedgerRowDraft],
    ) -> ExecutorResult<Vec<LedgerRow>> {
        self.with_writer(chat, || self.store.append(chat, view, rows))
    }

    fn producer(&self) -> ExecutorResult<Rc<ProducerLease>> {
        self.with_writer(CHAT, || self.ledger.open_producer(CHAT, AGENT))
    }

    async fn remove_fixture_view(&self, chat: &str) {
        let key = self.store.capture_chat_key(chat).unwrap();
        self.store.delete_chat(&key).await.unwrap();
        self.store.register_chat_key(chat).unwrap();
    }

    fn checkpoint_fixture_prefix(&self) {
        let db = rusqlite::Connection::open(&self.db).unwrap();
        let (busy, log, checkpointed): (i64, i64, i64) = db
            .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(busy, 0);
        assert_eq!(log, checkpointed);
    }

    async fn replace_view(&self, input: StageViewInput<'_>) -> ExecutorResult<TranscriptView> {
        let key = self.store.capture_chat_key(CHAT)?;
        let mut staged = self
            .store
            .stage_view_for_key(&key, &self.view, input, None)
            .await?;
        let pin = self
            .store
            .probe_existing_pinned(&key)
            .await?
            .ok_or("Fixture writer is missing after staging")?;
        self.ledger.replace_managed_current_view(&mut staged, &pin)
    }

    fn publish(&self, content: &str) {
        let producer = self.producer().unwrap();
        producer
            .sink()
            .publish(AgentProducerEvent::Rows {
                rows: vec![AgentProducedRow {
                    message: message("assistant-message", AT, content),
                    provider_meta: None,
                }],
            })
            .unwrap();
        producer.close().unwrap();
    }

    fn reload(&self) -> Rc<TranscriptReloadService> {
        let surface = self.controller.chats();
        let execution = &surface.execution;
        let runtime = &execution.runtime;
        let registry = runtime.registry.clone();
        Rc::new(TranscriptReloadService::new(
            TranscriptReloadServiceOptions {
                ledger: self.ledger.clone(),
                adoption: runtime.adoption.clone(),
                registry: Rc::new(TranscriptMutationRegistry::new(surface.registry())),
                ownership_transfer_pending: Rc::new({
                    let ownership = surface.ownership.clone();
                    move |chat| ownership.has_pending(chat)
                }),
                integrations: Rc::new(ReloadIntegrations::new(runtime.directory.clone())),
                execution: Rc::new(TranscriptMutationCoordinator::new(
                    runtime.coordinator.clone(),
                )),
                reopen_producer: Rc::new(move |chat| registry.reopen_transcript_producer(chat)),
                chat_mutation_lock: execution
                    .session_commands
                    .support
                    .chat_mutation_lock
                    .clone(),
                detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger(
                    "command-fault",
                )))),
                clock: None,
            },
        ))
    }

    fn notice(&self, view: &TranscriptViewId, at: &str, detail: Option<&TranscriptNoticeDetail>) {
        let _pin = fixture_writer(&self.store, CHAT).unwrap();
        self.ledger
            .append_notice(
                CHAT,
                view,
                TranscriptNoticeInput {
                    title: Some("Local result"),
                    content: "Local result.",
                    at: Some(at),
                    detail,
                },
            )
            .unwrap();
    }

    async fn close(self) {
        self.controller.shutdown().await.unwrap();
    }
}

fn message(kind: &str, at: &str, content: &str) -> ChatMessage {
    parse_chat_message(&json!({"type":kind,"timestamp":at,"content":content}))
        .unwrap()
        .unwrap()
}

fn imported(kind: &str, at: &str, content: &str) -> AgentImportedTranscriptRow {
    AgentImportedTranscriptRow {
        message: message(kind, at, content),
        provider_meta: None,
    }
}

fn notice_value(row: &LedgerRow) -> Option<Value> {
    match &row.data {
        LedgerRowData::Notice { detail, .. } => Some(serde_json::to_value(detail).unwrap()),
        _ => None,
    }
}

#[tokio::test]
async fn releases_accepted_child_work_after_the_parent_sqlite_ledger_becomes_read_fenced() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            grant_local_rules(&fixture.controller, CHILD_START_RULES).await;
            let (_, finish_parent) = http_queue::start_held_run(&fixture).await;
            let scope = realpath(fixture._root.path()).await.unwrap();
            let terminal_waits = test_fault::count(AGENT_COMMAND_TURN_TERMINAL_WAIT, &scope);
            let (accepted, acceptance) = oneshot::channel();
            let subscription = fixture.execution().on_input_accepted({
                let db = fixture.db.clone();
                let store = fixture.store.clone();
                let accepted = Cell::new(Some(accepted));
                move |chat, turn| {
                    assert_ne!(
                        chat, CHAT,
                        "read-fenced parent must not receive an acknowledgment control turn"
                    );
                    rusqlite::Connection::open(&db)
                        .unwrap()
                        .execute_batch("DROP TABLE transcript_rows")
                        .unwrap();
                    assert!(store.current_rows(CHAT).is_err());
                    accepted
                        .take()
                        .expect("only one child accepted")
                        .send((chat.to_owned(), turn.unwrap().to_owned()))
                        .unwrap();
                    Ok(())
                }
            });
            script_policy_denials::publish_active_batch(&fixture, &[START.into()]);
            let (child, turn) = timeout(WAIT, acceptance).await.unwrap().unwrap();
            timeout(WAIT, async {
                while fixture.execution().owns_execution(&child) {
                    tokio::task::yield_now().await;
                }
                fixture.execution().wait_for_dispatches().await.unwrap();
            })
            .await
            .expect("accepted child was not released after parent read fence");
            let surface = fixture.controller.chats();
            assert_eq!(terminal_waits.count(), 1);
            let lock = &surface
                .execution
                .session_commands
                .support
                .chat_mutation_lock;
            assert!(
                lock.run_exclusive_many(
                    &[&format!("chat:{CHAT}"), &format!("chat:{child}")],
                    || ready(())
                )
                .now_or_never()
                .is_some(),
                "failed dispatch must release both mutation locks"
            );
            let rows = fixture.rows(&child).unwrap();
            assert_eq!(
                rows.iter()
                    .filter(|row| matches!(row.data, LedgerRowData::UserInput { .. }))
                    .count(),
                1
            );
            let record = surface
                .execution
                .runtime
                .command_ledger
                .get_turn_record(&child, &turn)
                .await
                .unwrap();
            assert_eq!(record.turn_id.as_deref(), Some(turn.as_str()));
            assert_eq!(record.status, CommandLedgerStatus::Failed);
            assert_eq!(fixture.provider.start_count.get(), 0);
            assert_eq!(fixture.provider.resumed.borrow().len(), 1);
            drop(finish_parent);
            drop(subscription);
            fixture.close().await;
        })
        .await;
}

async fn preserves_committed_failure(interrupt: bool) {
    let fixture = Fixture::open(true).await;
    grant_local_rules(&fixture.controller, CHILD_START_RULES).await;
    let (_, finish_parent) = http_queue::start_held_run(&fixture).await;
    let (enter, entered) = oneshot::channel();
    fixture.provider.start.set(Some(enter));
    let (release, held) = oneshot::channel();
    fixture.provider.start_release.set(Some(held));
    script_policy_denials::publish_active_batch(&fixture, &[START.into()]);
    let child = timeout(WAIT, entered).await.unwrap().unwrap();
    finish_parent.send(()).unwrap();
    fixture
        .ledger
        .fail_run(&child.chat, &child.run, None)
        .unwrap()
        .unwrap();
    let rows = fixture.rows(&child.chat).unwrap();
    assert!(matches!(
        rows.last().unwrap().data,
        LedgerRowData::RunEnded {
            outcome: RunOutcome::Failed,
            ..
        }
    ));
    if interrupt {
        fixture
            .execution()
            .interrupt_active_turn(&child.chat)
            .await
            .unwrap();
    } else {
        fixture
            .execution()
            .stop_active_turn(&child.chat)
            .await
            .unwrap();
    }
    fixture
        .ledger
        .capture_after_commit_dispatch(&child.chat, || ())
        .await;
    let rows = fixture.rows(&child.chat).unwrap();
    let phases: Vec<_> = rows
        .iter()
        .filter_map(notice_value)
        .filter(|detail| detail["type"] == "agent-start-progress")
        .map(|detail| detail["phase"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(phases, ["preparing-context", "starting-agent", "failed"]);
    assert!(!child.signal.is_cancelled());
    release.send(()).unwrap();
    fixture.execution().wait_for_dispatches().await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn delegated_startup_notice_uses_the_committed_failure_without_its_diagnostic() {
    const DIAGNOSTIC: &str = "Synthetic compaction diagnostic";
    const NOTICE: &str = "Agent startup failed. The chat and task have been retained.";
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            grant_local_rules(&fixture.controller, CHILD_START_RULES).await;
            let (_, finish_parent) = http_queue::start_held_run(&fixture).await;
            let mut browser = transcript_publication::Browser::connect(&fixture.controller).await;
            let (entered, child) = oneshot::channel();
            fixture
                .provider
                .before_start
                .set(Some(Box::new(move |request| {
                    entered.send(request.context.chat_id.clone()).unwrap();
                    Err(garcon_interface::domain_error::DomainError::new(
                        garcon_contract::error_codes::ErrorCode::CARRYOVER_COMPACTION_FAILED,
                        DIAGNOSTIC,
                        422,
                        false,
                    )
                    .into())
                })));
            script_policy_denials::publish_active_batch(&fixture, &[START.into()]);
            let chat = timeout(WAIT, child).await.unwrap().unwrap();
            finish_parent.send(()).unwrap();
            timeout(WAIT, fixture.execution().wait_for_dispatches())
                .await
                .unwrap()
                .unwrap();
            fixture
                .ledger
                .capture_after_commit_dispatch(&chat, || ())
                .await;
            let rows = fixture.rows(&chat).unwrap();
            assert!(rows.iter().any(|row| matches!(&row.data,
                LedgerRowData::RunEnded { error: Some(error), .. }
                if error.message.as_deref() == Some(DIAGNOSTIC)
            )));
            assert!(rows.iter().any(|row| matches!(&row.data,
                LedgerRowData::Notice { message, .. }
                if message == NOTICE
            )));
            let notice_preceded_terminal = timeout(WAIT, async {
                let mut observed = false;
                loop {
                    let event = browser
                        .next_matching(&["chat-messages", "agent-run-failed"])
                        .await;
                    if event["chatId"] != chat {
                        continue;
                    }
                    if event["type"] == "agent-run-failed" {
                        return observed;
                    }
                    observed |= event["messages"].as_array().unwrap().iter().any(|row| {
                        row["message"]["detail"]["phase"] == "failed"
                            && row["message"]["content"] == NOTICE
                    });
                }
            })
            .await
            .unwrap();
            assert!(
                notice_preceded_terminal,
                "the failure notice must precede the terminal frame"
            );
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn stop_active_turn_preserves_startup_failure_committed_before_notification() {
    LocalSet::new()
        .run_until(preserves_committed_failure(false))
        .await;
}

#[tokio::test]
async fn interrupt_active_turn_preserves_startup_failure_committed_before_notification() {
    LocalSet::new()
        .run_until(preserves_committed_failure(true))
        .await;
}

const LATE_CHILD_ANSWER: &str = "Synthetic late child answer";

struct WatchedChild {
    chat: String,
    run: String,
}

async fn start_watched_child(fixture: &Fixture) -> (WatchedChild, oneshot::Sender<()>) {
    grant_local_rules(&fixture.controller, CHILD_START_RULES).await;
    let (_, release_parent) = http_queue::start_held_run(fixture).await;
    let scope = realpath(fixture._root.path()).await.unwrap();
    let terminal_waits = test_fault::count(AGENT_COMMAND_TURN_TERMINAL_WAIT, &scope);
    let (started, contexts) = oneshot::channel();
    fixture
        .provider
        .before_start
        .set(Some(Box::new(move |request| {
            started
                .send((
                    request.context.chat_id.clone(),
                    request.context.run_id.clone(),
                ))
                .unwrap();
            Ok(())
        })));
    script_policy_denials::publish_active_batch(fixture, &[START.into()]);
    let (chat, run) = timeout(WAIT, contexts).await.unwrap().unwrap();
    timeout(WAIT, async {
        while terminal_waits.count() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    assert_eq!(terminal_waits.count(), 1);
    assert_eq!(
        fixture.ledger.active_run_id(&chat).as_deref(),
        Some(run.as_str())
    );
    (WatchedChild { chat, run }, release_parent)
}

async fn finish_watched_child(fixture: &Fixture, child: &WatchedChild) {
    fixture
        .controller
        .chats()
        .execution
        .runtime
        .registry
        .runtime_sessions()
        .producer(&child.chat)
        .unwrap()
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: child.run.clone(),
            outcome: AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: LATE_CHILD_ANSWER.into(),
                }),
            },
            working_directory: None,
        })
        .unwrap();
}

async fn parent_child_results(fixture: &Fixture) -> Vec<Value> {
    let key = fixture.store.capture_chat_key(CHAT).unwrap();
    let _pin = fixture
        .store
        .probe_existing_pinned(&key)
        .await
        .unwrap()
        .unwrap();
    fixture
        .store
        .current_rows(CHAT)
        .unwrap()
        .iter()
        .filter_map(notice_value)
        .filter(|detail| detail["type"] == "agent-start-outcome" && detail["status"] != "accepted")
        .collect()
}

async fn parent_child_result_inputs(fixture: &Fixture) -> Vec<String> {
    let key = fixture.store.capture_chat_key(CHAT).unwrap();
    let _pin = fixture
        .store
        .probe_existing_pinned(&key)
        .await
        .unwrap()
        .unwrap();
    fixture
        .execution()
        .read_chat_execution_control(CHAT)
        .await
        .unwrap()
        .control_entries
        .into_iter()
        .map(|entry| entry.input.content)
        .filter(|content| {
            content.contains("<garcon-start-agent-result")
                && !content.contains("status=\"accepted\"")
        })
        .collect()
}

async fn await_child_results(fixture: &Fixture) -> (Vec<Value>, Vec<String>) {
    for _ in 0..200 {
        let inputs = parent_child_result_inputs(fixture).await;
        if !inputs.is_empty() {
            return (parent_child_results(fixture).await, inputs);
        }
        tokio::time::advance(Duration::from_millis(50)).await;
    }
    (
        parent_child_results(fixture).await,
        parent_child_result_inputs(fixture).await,
    )
}

#[tokio::test]
async fn child_result_waits_past_five_minutes_and_expires_after_one_hour() {
    LocalSet::new()
        .run_until(async {
            let (early, early_inputs, results, inputs) = {
                let fixture = Fixture::open(true).await;
                let (child, release_parent) = start_watched_child(&fixture).await;
                tokio::time::pause();
                for _ in 0..12 {
                    tokio::time::advance(Duration::from_secs(30)).await;
                }
                for _ in 0..32 {
                    tokio::task::yield_now().await;
                }
                let early = parent_child_results(&fixture).await;
                let early_inputs = parent_child_result_inputs(&fixture).await;
                tokio::time::advance(Duration::from_secs(4 * 60)).await;
                finish_watched_child(&fixture, &child).await;
                let (results, inputs) = await_child_results(&fixture).await;
                tokio::time::resume();
                drop(release_parent);
                fixture.close().await;
                (early, early_inputs, results, inputs)
            };
            assert!(
                early.is_empty(),
                "child result arrived within six minutes while child was still working: {early:?}"
            );
            assert!(early_inputs.is_empty(), "{early_inputs:?}");
            assert_eq!(results.len(), 1, "{results:?}");
            assert_eq!(results[0]["status"], "completed", "{results:?}");
            assert_eq!(
                results[0]["output"]["text"], LATE_CHILD_ANSWER,
                "{results:?}"
            );
            assert!(
                inputs.iter().any(|content| {
                    content.contains("status=\"completed\"") && content.contains(LATE_CHILD_ANSWER)
                }),
                "{inputs:?}"
            );

            let (early, early_inputs, results, inputs, after) = {
                let fixture = Fixture::open(true).await;
                let (child, release_parent) = start_watched_child(&fixture).await;
                tokio::time::pause();
                for _ in 0..59 {
                    tokio::time::advance(Duration::from_secs(60)).await;
                }
                for _ in 0..32 {
                    tokio::task::yield_now().await;
                }
                let early = parent_child_results(&fixture).await;
                let early_inputs = parent_child_result_inputs(&fixture).await;
                tokio::time::advance(Duration::from_secs(61)).await;
                let (results, inputs) = await_child_results(&fixture).await;
                finish_watched_child(&fixture, &child).await;
                for _ in 0..64 {
                    tokio::task::yield_now().await;
                }
                let after = parent_child_results(&fixture).await;
                tokio::time::resume();
                drop(release_parent);
                fixture.close().await;
                (early, early_inputs, results, inputs, after)
            };
            assert!(
                early.is_empty(),
                "child result arrived within one hour while child was still working: {early:?}"
            );
            assert!(early_inputs.is_empty(), "{early_inputs:?}");
            assert_eq!(results.len(), 1, "{results:?}");
            assert_eq!(results[0]["status"], "result-unavailable", "{results:?}");
            assert_eq!(results[0]["reason"], "receipt-unavailable", "{results:?}");
            assert!(
                inputs.iter().any(|content| {
                    content.contains("status=\"result-unavailable\"")
                        && content.contains("reason=\"receipt-unavailable\"")
                }),
                "{inputs:?}"
            );
            assert_eq!(after.len(), 1, "{after:?}");
        })
        .await;
}

async fn drops_old_view(receipt: Option<ServerControlReceipt>) {
    let fixture = Fixture::open(true).await;
    *fixture.provider.history.borrow_mut() =
        vec![imported("assistant-message", AT, "Imported reply.")];
    let (reading, read) = oneshot::channel();
    let (resume, wait) = oneshot::channel();
    fixture.provider.import_barrier.set(Some((reading, wait)));
    let reload = fixture.reload();
    let reloading = tokio::task::spawn_local(async move {
        reload
            .reload(CHAT, TranscriptReloadOptions::default())
            .await
    });
    timeout(WAIT, read).await.unwrap().unwrap();
    let execution = fixture.execution();
    assert!(
        execution
            .read_chat_execution_control(CHAT)
            .await
            .unwrap()
            .control_entries
            .is_empty()
    );
    let queue = AgentCommandQueue(execution.clone());
    let signal = CancellationToken::new();
    let old = queue
        .deliver_server_control_input(
            CHAT,
            ServerControlInput {
                content: "Old view result.".into(),
                transcript_view_id: fixture.view.clone(),
                created_at: AT.into(),
                receipt,
            },
            &signal,
        )
        .await
        .unwrap();
    assert_eq!(old, ServerControlDisposition::Queued);
    let (idle, drained) = oneshot::channel();
    let listener = idle_once(execution, idle);
    resume.send(()).unwrap();
    let replacement = timeout(WAIT, reloading).await.unwrap().unwrap().unwrap();
    timeout(WAIT, drained)
        .await
        .expect("old-view reply was not discarded and drained")
        .unwrap();
    drop(listener);
    assert_ne!(replacement.view_id, fixture.view);
    assert!(
        execution
            .read_chat_execution_control(CHAT)
            .await
            .unwrap()
            .control_entries
            .is_empty()
    );
    assert!(fixture.provider.resumed.borrow().is_empty());
    let rows = serde_json::to_string(&fixture.rows(CHAT).unwrap()).unwrap();
    assert!(!rows.contains("Old view result.") && !rows.contains("Synthetic receipt"));

    let (entered, enter) = oneshot::channel();
    let (release, held) = oneshot::channel();
    fixture.provider.resume_barrier.set(Some((entered, held)));
    let (idle, drained) = oneshot::channel();
    let _listener = idle_once(execution, idle);
    queue
        .deliver_server_control_input(
            CHAT,
            ServerControlInput {
                content: "Current view result.".into(),
                transcript_view_id: replacement.view_id,
                created_at: AT.into(),
                receipt: None,
            },
            &signal,
        )
        .await
        .unwrap();
    timeout(WAIT, enter)
        .await
        .expect("current-view input never reached the provider")
        .unwrap();
    assert_eq!(*fixture.provider.resumed.borrow(), ["Current view result."]);
    release.send(()).unwrap();
    timeout(WAIT, drained)
        .await
        .expect("current-view input did not settle")
        .unwrap();
    fixture.close().await;
}

fn idle_once(
    execution: &ChatExecutionCoordinator,
    idle: oneshot::Sender<()>,
) -> garcon_base::subscription::Subscription {
    let send = Cell::new(Some(idle));
    execution.on_chat_idle(move |chat| {
        if chat == CHAT
            && let Some(send) = send.take()
        {
            let _ = send.send(());
        }
        Ok(())
    })
}

#[tokio::test]
async fn drops_an_old_view_control_enqueued_after_reload_checks_the_queue_with_null_receipt() {
    LocalSet::new().run_until(drops_old_view(None)).await;
}

#[tokio::test]
async fn drops_an_old_view_control_enqueued_after_reload_checks_the_queue_with_received_receipt() {
    LocalSet::new()
        .run_until(drops_old_view(Some(ServerControlReceipt {
            title: "Synthetic receipt".into(),
            content: "Received message.".into(),
            detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
                from_run_id: None,
                from_chat_id: None,
            }),
        })))
        .await;
}

#[tokio::test]
async fn reload_preserves_original_request_addresses_and_trailing_result_evidence_without_redispatch()
 {
    LocalSet::new().run_until(async {
        let fixture = Fixture::open(true).await;
        let scope = realpath(fixture._root.path()).await.unwrap();
        let requests = test_fault::fail_all(AGENT_COMMAND_REQUEST, &scope);
        let command = format!("{START}\n<garcon-schedule every=\"5m\" />\n<garcon-resume-agent ref=\"followup\" chat-id=\"2222222222222222\">Follow up.</garcon-resume-agent>");
        fixture.notice(&fixture.view, AT, None);
        fixture.publish(&command);
        assert_eq!(requests.count(), 3);
        let outcomes = [
            (json!({ "type":"agent-start-outcome", "ref":"task", "async":false, "status":"completed", "chatId":"2222222222222222", "requestViewId":fixture.view, "requestOrdinal":3, "output":{"availability":"available","completeness":"complete","text":"Synthetic start answer with A & B."} }), "Start agent"),
            (json!({ "type":"agent-schedule-outcome", "status":"failed", "reason":"limit-reached", "requestViewId":fixture.view, "requestOrdinal":4 }), "Schedule prompt"),
            (json!({ "type":"agent-resume-outcome", "ref":"followup", "async":false, "status":"completed", "chatId":"2222222222222222", "requestViewId":fixture.view, "requestOrdinal":5, "output":{"availability":"available","completeness":"best-effort","text":"Synthetic resumed answer with <text>."} }), "Resume agent"),
        ];
        let reload = fixture.reload();
        for trailing in 0..outcomes.len() {
            let mut history = vec![imported("assistant-message", AT, &command)];
            for (i, (outcome, _)) in outcomes.iter().enumerate().filter(|(i, _)| *i != trailing).chain(std::iter::once((trailing, &outcomes[trailing]))) {
                history.push(imported("user-message", if i == trailing { RESULT_AT } else { AT }, &garcon_command_result_content(outcome).unwrap()));
            }
            *fixture.provider.history.borrow_mut() = history;
            let replaced = timeout(WAIT, reload.reload(CHAT, TranscriptReloadOptions::default())).await.unwrap().unwrap();
            let rows = {
                let _pin = probe_fixture_writer(&fixture.store, CHAT).await;
                fixture.rows(CHAT).unwrap()
            };
            let requests: Vec<_> = rows.iter().filter(|row| notice_value(row).is_some_and(|detail| detail["type"].as_str().is_some_and(|kind| kind.ends_with("-request")))).map(|row| row.ordinal).collect();
            assert_eq!(requests, [2, 3, 4]);
            let notices = serde_json::to_value(ledger_rows_to_transcript_messages(CHAT, &rows)).unwrap();
            for (detail, title) in &outcomes {
                assert!(notices.as_array().unwrap().iter().any(|entry| entry["message"]["detail"] == *detail && entry["message"]["title"] == *title), "missing imported command outcome {detail}");
            }
            assert!(!notices.to_string().contains("nativeResultInput"));
            fixture.ledger.close_managed_chat(CHAT).await.unwrap();
            {
                let _pin = probe_fixture_writer(&fixture.store, CHAT).await;
                assert_eq!(fixture.ledger.native_activity_state(CHAT).unwrap().provider_watermark.unwrap().at, RESULT_AT);
            }
            let (activity, warnings) = activity_probe(&fixture);
            fixture.provider.native_at.set(Some(RESULT_AT));
            activity.request_activation_check(CHAT);
            timeout(WAIT, fixture.provider.probed.notified()).await.unwrap();
            assert!(warnings.borrow().is_empty());

            let detail = garcon_contract::transcript_notice_details::parse_transcript_notice_detail(&outcomes[trailing].0).unwrap();
            {
                let _pin = probe_fixture_writer(&fixture.store, CHAT).await;
                fixture.notice(&replaced.view_id, "2030-01-01T00:03:00.000Z", Some(&detail));
            }
            fixture.provider.native_at.set(Some("2030-01-01T00:02:00.000Z"));
            tokio::task::yield_now().await;
            activity.request_activation_check(CHAT);
            timeout(WAIT, fixture.provider.probed.notified()).await.unwrap();
            tokio::task::yield_now().await;
            assert_eq!(warnings.borrow().len(), 1);
        }
        assert_eq!(requests.count(), 3);
        fixture.close().await;
    }).await;
}

fn activity_probe(fixture: &Fixture) -> (NativeTranscriptActivity, Rc<RefCell<Vec<String>>>) {
    let warnings = Rc::new(RefCell::new(vec![]));
    let ledger = fixture.ledger.clone();
    let provider = fixture.provider.clone();
    let execution = fixture.execution().clone();
    let activity = NativeTranscriptActivity::new(NativeTranscriptActivityOptions {
        registry: fixture.controller.chats().registry(),
        store: fixture.store.clone(),
        read_binding: Rc::new(move |chat_id| {
            let state = ledger.native_activity_state(chat_id)?;
            let (Some(session), Some(watermark)) = (state.session, state.provider_watermark) else {
                return Ok(None);
            };
            let LedgerRowData::Session { detail } = session.data else {
                return Ok(None);
            };
            Ok(detail
                .native_session
                .map(|native_session| NativeActivityBinding {
                    view_id: state.view_id,
                    session_ordinal: session.ordinal,
                    native_session,
                    provider_ordinal: watermark.ordinal,
                    provider_at: watermark.at,
                }))
        }),
        probe_for: Rc::new(move |agent, _| {
            assert_eq!(agent, AGENT);
            Some(provider.clone())
        }),
        owns_execution: Rc::new(move |chat| execution.owns_execution(chat)),
        notify_operational_notice: Rc::new({
            let warnings = warnings.clone();
            move |chat, _, message, _| {
                assert_eq!(chat, CHAT);
                warnings.borrow_mut().push(message.into());
                Ok(())
            }
        }),
    });
    (activity, warnings)
}

struct ReportFixture {
    f: Fixture,
    service: Rc<crate::workflows::WorkflowRunService>,
    id: ChatId,
    inputs: Rc<std::cell::Cell<usize>>,
    _input: garcon_base::subscription::Subscription,
}

impl ReportFixture {
    async fn open(case: &str) -> Self {
        let busy = case == "busy";
        let provider = Rc::new(Provider::default());
        provider.steering_enabled.set(true);
        provider
            .steer_available
            .set(busy || matches!(case, "uncertain" | "refused" | "shutdown"));
        provider.steer_outcome_unknown.set(case == "uncertain");
        provider.shutdown_steer.set(case == "shutdown");
        provider.reject_steer.set(case == "refused");
        provider.endpoint_fixture.set(case == "model-removed");
        use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
        provider.resume_result.set(match case {
            "program-missing" => Some(Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Agent program not found",
            )
            .into())),
            "resume-refused" => Some(Err(AgentCallError::new(
                AgentDeliveryOutcome::Rejected,
                "Remote executor refused resume",
            )
            .into())),
            _ => None,
        });
        let f = if case == "no-folder" {
            provider::event_wiring::missing_project_fixture().await
        } else {
            Fixture::open_using(true, provider).await
        };
        grant_local_rules(&f.controller, &[ScriptPermissionKey::RunChildChats]).await;
        let inputs = Rc::new(std::cell::Cell::new(0));
        let _input = f.ledger.subscribe_input_committed(Rc::new({
            let inputs = inputs.clone();
            move |_, _| inputs.set(inputs.get() + 1)
        }));
        let service = f
            .controller
            .resources
            .workflows
            .as_ref()
            .unwrap()
            .run_service()
            .unwrap();
        Self {
            f,
            service,
            id: ChatId::parse_str("1783725900000124").unwrap(),
            inputs,
            _input,
        }
    }

    async fn start(
        &self,
        id: &ChatId,
        parent: &ChatId,
        mut policy: garcon_stores::workflows::records::WorkflowChatRights,
    ) -> u64 {
        use garcon_contract::workflows::WorkflowRunOrigin;
        let service = &self.service;
        let mut request = super::workflow_routes::sidebar_start(id);
        policy.chat_id = parent.clone();
        request.snapshot.chat_rights = Some(policy);
        let started = service
            .journal
            .start_run(
                WorkflowRunOrigin::Chat {
                    chat_id: parent.clone(),
                },
                request,
            )
            .await
            .unwrap();
        service
            .registry
            .register_workflow_run(
                id.clone(),
                garcon_chats::registry_contracts::WorkflowRunEntry {
                    definition_id: None,
                    parent_chat_id: Some(parent.clone()),
                    title: "Review".into(),
                    executor_id: "local".into(),
                    project_path: "/synthetic".into(),
                },
            )
            .await
            .unwrap();
        started.run.journal_version
    }

    async fn complete(&self, case: &str) {
        self.inputs.set(0);
        let f = &self.f;
        let service = &self.service;
        let id = &self.id;
        use garcon_stores::workflows::records::{JournalCommit, RunTerminal};
        let parent = ChatId::parse_str(CHAT).unwrap();
        if case == "idle" {
            let store = f.store.clone();
            f.provider.before_resume.set(Some(Box::new(move |_| {
                let rows = fixture_rows(&store, CHAT).unwrap();
                assert!(serde_json::to_string(&rows).unwrap().contains("fromRunId"));
            })));
        }
        let mut rights = service.driver.capture_rights(&parent).unwrap();
        if case == "model-removed" {
            use garcon_contract::trimmed_string::NonEmptyTrimmedString;
            service
                .registry
                .update_chat(
                    CHAT,
                    garcon_chats::store::ChatRegistryPatch {
                        model: Some("unexposed-model".into()),
                        api_provider_id: Some(NonEmptyTrimmedString::new(http_settings::PROFILE)),
                        model_endpoint_id: Some(NonEmptyTrimmedString::new(
                            http_settings::ENDPOINT,
                        )),
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
        }
        match case {
            "moved" => rights.source.executor_id = "prior".into(),
            "disabled" => script_policy_denials::disable_local_scripts(f).await,
            _ => {}
        }
        let expected_version = self.start(id, &parent, rights).await;
        service
            .journal
            .commit(
                id.to_string(),
                JournalCommit {
                    expected_version,
                    operations: vec![],
                    subscriptions: vec![],
                    deliveries: vec![],
                    terminal: Some(if case == "failed" {
                        RunTerminal::Failed {
                            diagnostic: garcon_contract::workflows::WorkflowDiagnostic {
                                code: "TEST".into(),
                                message: "Failure details".into(),
                                severity: garcon_contract::workflows::WorkflowSeverity::Error,
                                source: None,
                            },
                        }
                    } else {
                        RunTerminal::Completed {
                            result: json!("Private result"),
                        }
                    }),
                },
            )
            .await
            .unwrap();
    }

    async fn rows(&self, case: &str) -> String {
        let f = &self.f;
        let id = &self.id;
        let busy = case == "busy";
        let _pin = probe_fixture_writer(&f.store, CHAT).await;
        let failed_start = matches!(case, "model-removed" | "program-missing" | "resume-refused");
        let rows = timeout(WAIT, async {
            loop {
                let rows = serde_json::to_string(&f.rows(CHAT).unwrap()).unwrap();
                if rows.contains("fromRunId")
                    && (if failed_start {
                        !f.execution().owns_execution(CHAT)
                    } else if busy {
                        !f.provider.steers.borrow().is_empty()
                    } else {
                        !f.provider.resumed.borrow().is_empty()
                    })
                {
                    break rows;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("workflow report missing for {case}"));
        assert_eq!(rows.matches("fromRunId").count(), 1);
        assert!(
            rows.contains(id.as_str())
                && rows.contains(if case == "failed" {
                    "Failure details"
                } else {
                    "completed"
                }),
            "{case}"
        );
        rows
    }

    async fn assert_resume(&self, case: &str, disclosed: bool, count: usize) {
        let rows = self.rows(case).await;
        let f = &self.f;
        let id = &self.id;
        assert_eq!(rows.contains("Private result"), disclosed, "{case}");
        let resumed = f.provider.resumed.borrow();
        let input = resumed.last().unwrap();
        assert!(input.starts_with(&format!("<garcon-message from=\"{id}\">\nWorkflow ")));
        assert_eq!(input.contains("Private result"), disclosed, "{case}");
        assert_eq!(resumed.len(), count);
        assert_eq!(self.inputs.get(), 0);
    }

    async fn close(self) {
        drop(self.service);
        timeout(WAIT, self.f.close()).await.unwrap();
    }
}
#[tokio::test]
async fn workflow_report_shows_only_permitted_details() {
    LocalSet::new()
        .run_until(async {
            for case in ["idle", "moved", "disabled", "failed"] {
                let report = ReportFixture::open(case).await;
                report.complete(case).await;
                report.assert_resume(case, case == "idle", 1).await;
                report.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn workflow_report_precedes_a_failed_resume() {
    LocalSet::new()
        .run_until(async {
            for case in ["program-missing", "resume-refused", "model-removed"] {
                let report = ReportFixture::open(case).await;
                let f = &report.f;
                let service = &report.service;
                report.complete(case).await;
                report.rows(case).await;
                assert!(
                    service.journal.pending_reports().await.unwrap().is_empty(),
                    "{case}"
                );
                assert_eq!(
                    f.provider.resumed.borrow().len(),
                    usize::from(case != "model-removed"),
                    "{case}"
                );
                provider::event_wiring::assert_error_in_list_and_snapshot(f).await;

                report.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn workflow_report_rechecks_the_chat_before_reserving() {
    LocalSet::new()
        .run_until(async {
            for case in ["no-folder", "new-model", "stop-waiting"] {
                let report = ReportFixture::open(case).await;
                let f = &report.f;
                let service = &report.service;
                let id = &report.id;
                let inspection = matches!(case, "new-model" | "stop-waiting").then(|| {
                    let (entered, waiting) = oneshot::channel();
                    let (release, held) = oneshot::channel();
                    f.provider.project_barrier.set(Some((entered, held)));
                    (waiting, release)
                });
                let reservations = Rc::new(std::cell::Cell::new(0));
                let _turns = f.execution().on_turn_started({
                    let reservations = reservations.clone();
                    move |_, _| {
                        reservations.set(reservations.get() + 1);
                        Ok(())
                    }
                });
                report.complete(case).await;
                if let Some((waiting, release)) = inspection {
                    timeout(WAIT, waiting).await.unwrap().unwrap();
                    let chats = f.controller.chats();
                    let lock = &chats.execution.start_commands.support.chat_mutation_lock;
                    lock.run_exclusive(
                        &format!("chat:{CHAT}"),
                        || async {
                            release.send(()).unwrap();
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            assert_eq!(reservations.get(), 0);
                            if case == "new-model" {
                                service
                                    .registry
                                    .update_chat(
                                        CHAT,
                                        garcon_chats::store::ChatRegistryPatch {
                                            model: Some("updated-model".into()),
                                            ..Default::default()
                                        },
                                    )
                                    .unwrap();
                                f.provider.before_resume.set(Some(Box::new(|request| {
                                    assert_eq!(request.context.model, "updated-model");
                                })));
                            } else {
                                chats
                                    .execution
                                    .session_commands
                                    .queue
                                    .stop_active_turn(CHAT)
                                    .await
                                    .unwrap();
                            }
                        },
                        None,
                    )
                    .await
                    .unwrap();
                }
                if matches!(case, "no-folder" | "stop-waiting") {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    assert_eq!(reservations.get(), 0, "{case}");
                    assert_eq!(
                        service.journal.pending_reports().await.unwrap(),
                        [id.as_str()]
                    );
                    assert!(f.provider.resumed.borrow().is_empty());
                } else {
                    report.assert_resume(case, true, 1).await;
                }
                report.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn workflow_report_waits_for_a_receiving_chat() {
    LocalSet::new()
        .run_until(async {
            for case in ["archived", "deleted", "handoff", "stop"] {
                let report = ReportFixture::open(case).await;
                let f = &report.f;
                let service = &report.service;
                let id = &report.id;
                let parent = ChatId::parse_str(CHAT).unwrap();
                let mut release = if case == "stop" {
                    Some(http_queue::start_held_run(f).await.1)
                } else {
                    None
                };
                if case != "stop" {
                    service
                        .settings
                        .set_archived(CHAT.into(), true, |_| true)
                        .await
                        .unwrap();
                }
                report.complete(case).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(
                    service.journal.pending_reports().await.unwrap(),
                    [id.to_string()],
                    "{case}"
                );
                assert!(
                    f.execution()
                        .read_chat_execution_control(CHAT)
                        .await
                        .unwrap()
                        .control_entries
                        .is_empty()
                );
                if case == "stop" {
                    let (status, _, body) = f
                        .http(
                            "POST",
                            "stop",
                            json!({"chatId":CHAT,"clientRequestId":"stop-report","agentId":AGENT}),
                        )
                        .await;
                    assert_eq!(status, 200, "{body}");
                    release.take().unwrap().send(()).unwrap();
                } else {
                    if case == "deleted" {
                        service
                            .registry
                            .remove_chat(
                                &parent,
                                garcon_chats::store::ChatRemovalReason::UserDeletion,
                            )
                            .unwrap();
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        assert!(f.provider.resumed.borrow().is_empty());
                        report.close().await;
                        continue;
                    }
                    if case == "handoff" {
                        let project = service
                            .registry
                            .get_chat(CHAT)
                            .unwrap()
                            .project_path
                            .clone();
                        service
                            .registry
                            .install_agent_ownership(
                                CHAT,
                                None,
                                project,
                                garcon_chats::store::ChatRegistryPatch {
                                    agent_ownership_epoch: Some(uuid::Uuid::new_v4().to_string()),
                                    ..Default::default()
                                },
                            )
                            .await
                            .unwrap();
                    }
                    service
                        .settings
                        .set_archived(CHAT.into(), false, |_| true)
                        .await
                        .unwrap();
                }
                report
                    .assert_resume(case, case != "handoff", if case == "stop" { 2 } else { 1 })
                    .await;
                report.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn workflow_report_passes_unavailable_or_stale_reports() {
    LocalSet::new()
        .run_until(async {
            for case in ["damaged", "missing", "stale", "offline", "disconnected"] {
                let report = ReportFixture::open(case).await;
                let f = &report.f;
                let service = &report.service;
                let id = &report.id;
                let parent = ChatId::parse_str(CHAT).unwrap();
                let rights = service.driver.capture_rights(&parent).unwrap();
                if matches!(case, "damaged" | "missing" | "stale") {
                    service
                        .settings
                        .set_archived(CHAT.into(), true, |_| true)
                        .await
                        .unwrap();
                }
                let previous = "1783725900000123";
                let stop = async |previous: &str, owner: &ChatId| {
                    report
                        .start(&ChatId::parse_str(previous).unwrap(), owner, rights.clone())
                        .await;
                    let mut receipt = super::workflow_routes::sidebar_start(previous).receipt;
                    receipt.operation_id = format!("stop-{previous}");
                    service
                        .journal
                        .stop(garcon_stores::workflows::records::StopRequest {
                            receipt,
                            run_id: previous.into(),
                        })
                        .await
                        .unwrap();
                };
                if matches!(case, "damaged" | "missing" | "stale") {
                    stop(previous, &parent).await;
                    if case == "stale" {
                        assert!(
                            service
                                .journal
                                .set_report_claimed(previous.into(), true)
                                .await
                                .unwrap()
                        );
                        rusqlite::Connection::open(
                            f._root.path().join("workspace/workflows.sqlite"),
                        )
                        .unwrap()
                        .execute(
                            "UPDATE workflow_runs SET report_claimed=0 WHERE id=?",
                            [previous],
                        )
                        .unwrap();
                    }
                }
                if case == "offline" {
                    let remote = f
                        .controller
                        .chats()
                        .execution
                        .start_commands
                        .manager
                        .create(
                            json!({"label":"Offline worker","direction":"executor-connects"}),
                            Some("https://fixture.invalid".into()),
                            None,
                        )
                        .await
                        .unwrap();
                    let executor =
                        garcon_contract::executors::parse_executor_id(&json!(remote.id)).unwrap();
                    for n in 0..4 {
                        let owner = ChatId::parse_str(&format!("178372590000023{n}")).unwrap();
                        let mut entry = service.registry.get_chat(CHAT).unwrap();
                        entry.executor_id = garcon_js::OptionalNullable::some(executor.clone());
                        service
                            .registry
                            .add_chat(NewChatRegistryEntry {
                                id: owner.clone(),
                                entry,
                            })
                            .unwrap();
                        stop(&format!("178372590000033{n}"), &owner).await;
                    }
                }
                let mut stalled = Vec::new();
                if case == "disconnected" {
                    for n in 0..4 {
                        let owner = ChatId::parse_str(&format!("178372590000023{n}")).unwrap();
                        idle_ledger_residency::add_session_chat(f, &owner).await;
                        let (entered, waiting) = oneshot::channel();
                        let (disconnect, held) = oneshot::channel();
                        f.provider
                            .resume_admission_barrier
                            .set(Some((entered, held)));
                        stop(&format!("178372590000033{n}"), &owner).await;
                        timeout(WAIT, waiting).await.unwrap().unwrap();
                        stalled.push(disconnect);
                    }
                }
                report.complete(case).await;
                if matches!(case, "missing" | "damaged") {
                    let path = f
                        ._root
                        .path()
                        .join("workspace/workflow-runs")
                        .join(previous)
                        .join("journal.sqlite");
                    if case == "missing" {
                        std::fs::rename(&path, path.with_extension("offline")).unwrap();
                    } else {
                        rusqlite::Connection::open(path)
                            .unwrap()
                            .execute(
                                "UPDATE execution_state SET terminal_json='{' WHERE id=?",
                                [previous],
                            )
                            .unwrap();
                    }
                }
                if matches!(case, "damaged" | "missing" | "stale") {
                    assert_eq!(
                        service.journal.pending_reports().await.unwrap(),
                        [previous, id.as_str()]
                    );
                    service
                        .settings
                        .set_archived(CHAT.into(), false, |_| true)
                        .await
                        .unwrap();
                }
                if case == "disconnected" {
                    report.rows(case).await;
                    assert_eq!(stalled.len(), 4);
                    drop(stalled);
                    timeout(WAIT, f.execution().wait_for_dispatches())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(service.journal.pending_reports().await.unwrap().is_empty());
                    assert_eq!(f.provider.resumed.borrow().len(), 5);
                } else {
                    report.assert_resume(case, true, 1).await;
                    if case == "stale" {
                        assert!(service.journal.pending_reports().await.unwrap().is_empty());
                    }
                    if case == "offline" {
                        assert_eq!(service.journal.pending_reports().await.unwrap().len(), 4);
                    }
                }
                report.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn workflow_report_steers_once_and_retries_only_definite_refusals() {
    LocalSet::new()
        .run_until(async {
            for case in ["busy", "uncertain", "refused", "shutdown"] {
                let report = ReportFixture::open(case).await;
                let f = &report.f;
                let service = &report.service;
                let id = &report.id;
                let release = http_queue::start_held_run(f).await.1;
                report.complete(case).await;
                if case == "busy" {
                    let rows = report.rows(case).await;
                    assert!(rows.contains("Private result"));
                    assert_eq!(report.inputs.get(), 0);
                    let expected = format!(
                        "<garcon-message from=\"{id}\">\nWorkflow completed. \"Synthetic sidebar\"\n\
                        \"Private result\"\n</garcon-message>"
                    );
                    let check_steer = || {
                        let steers = f.provider.steers.borrow();
                        assert_eq!(steers.len(), 1);
                        assert_eq!(steers[0].chat_id, CHAT);
                        assert_eq!(steers[0].input, expected);
                    };
                    check_steer();
                    release.send(()).unwrap();
                    timeout(WAIT, f.execution().wait_for_dispatches())
                    .await
                    .unwrap()
                    .unwrap();
                    check_steer();
                    assert_eq!(f.provider.resumed.borrow().len(), 1);
                    assert!(service.journal.pending_reports().await.unwrap().is_empty());
                } else {
                    timeout(WAIT, async {
                        while f.provider.steers.borrow().is_empty() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    release.send(()).unwrap();
                    if case == "uncertain" {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        assert!(service.journal.pending_reports().await.unwrap().is_empty());
                        assert_eq!(f.provider.steers.borrow().len(), 1);
                        assert_eq!(f.provider.resumed.borrow().len(), 1);
                    } else {
                        report.assert_resume(case, true, 2).await;
                    }
                }
                report.close().await;
            }
        })
        .await;
}
