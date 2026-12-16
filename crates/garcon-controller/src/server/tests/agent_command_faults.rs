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
mod review_storage;
mod scheduled_start;
#[cfg(any(target_os = "linux", windows))]
mod storage_decision_gate;
mod tickets;
mod transcript_publication;

use std::{
    cell::{Cell, RefCell},
    future::ready,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_base::{detached_failures::DetachedFailures, log::create_logger};
use garcon_chats::{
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
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_execution::{
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_ledger::CommandLedgerStatus,
    control_input_delivery::ControlInputSignal,
    control_state::{ScriptControlCheck, StoredControlInput, StoredControlReceipt},
    transcript_mutation::{
        ReloadIntegrations, TranscriptMutationCoordinator, TranscriptMutationRegistry,
    },
    types::ChatExecutionCommands,
    types::ServerControlDisposition,
};
use garcon_interface::{
    execution_runtime::ExecutionRuntimeApi,
    native_history::AgentImportedTranscriptRow,
    producer::{AgentProducedRow, AgentProducerEvent},
};
use garcon_ledger::{
    contracts::{
        LedgerRow, LedgerRowData, LedgerRowDraft, RunOutcome, TranscriptView, TranscriptViewId,
    },
    presentation::ledger_rows_to_transcript_messages,
    producer_lease::ProducerLease,
    reload::{TranscriptReloadOptions, TranscriptReloadService, TranscriptReloadServiceOptions},
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    sqlite_operations::LedgerResult,
    store::{
        InitializeViewInput, LedgerPin, StageViewInput, TranscriptLedgerStore, TranscriptWatermark,
    },
};
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{config::ServerConfig, test_support::WatchdogPhases};

use super::{
    Controller, ControllerResources, ControllerTestHooks, bind_listener, config,
    hold_metadata_repair,
};
use provider::{AGENT, Local, MODEL, Provider, session, settings};

const CHAT: &str = "1111111111111111";
const AT: &str = "2030-01-01T00:00:00.000Z";
const RESULT_AT: &str = "2030-01-01T00:01:00.000Z";
const WAIT: Duration = Duration::from_secs(10);
const RETIRED_START: &str = "<garcon-start-agent ref=\"task\" agent=\"test\" model=\"synthetic-model\" title=\"Synthetic task\">Synthetic task.</garcon-start-agent>";

fn fixture_writer(store: &TranscriptLedgerStore, chat: &str) -> LedgerResult<LedgerPin> {
    Ok(store.pin_installed(&store.capture_chat_key(chat)?)?)
}

fn fixture_rows(store: &TranscriptLedgerStore, chat: &str) -> LedgerResult<Vec<LedgerRow>> {
    let _pin = fixture_writer(store, chat)?;
    store.current_rows(chat)
}

fn fixture_watermark(
    store: &TranscriptLedgerStore,
    chat: &str,
) -> LedgerResult<TranscriptWatermark> {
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

async fn start_with_hooks(
    config: ServerConfig,
    local: Rc<dyn ExecutionRuntimeApi>,
    hooks: ControllerTestHooks,
) -> Controller {
    Controller::start_with_test_hooks(config, Some(local), hooks)
        .await
        .unwrap()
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

    async fn open_with_hooks(with_session: bool, hooks: ControllerTestHooks) -> Self {
        Self::open_with_resources(
            tempfile::tempdir().unwrap(),
            with_session,
            Rc::new(Provider::default()),
            None,
            None,
            ControllerResources::with_test_hooks(hooks),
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
        mut phases: Option<&mut WatchdogPhases>,
        resources: ControllerResources,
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
        let controller = Box::pin(Controller::start_with_resources(
            config,
            async move |_| Ok(Some(local)),
            resources,
            Rc::new(create_logger("server")),
            bind_listener,
        ))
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

    fn rows(&self, chat: &str) -> LedgerResult<Vec<LedgerRow>> {
        fixture_rows(&self.store, chat)
    }

    fn watermark(&self, chat: &str) -> LedgerResult<TranscriptWatermark> {
        fixture_watermark(&self.store, chat)
    }

    fn with_writer<T>(
        &self,
        chat: &str,
        operation: impl FnOnce() -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        let _pin = fixture_writer(&self.store, chat)?;
        operation()
    }

    fn submission(
        &self,
        view: &TranscriptViewId,
        client_message_id: &str,
    ) -> LedgerResult<Option<LedgerRow>> {
        self.with_writer(CHAT, || {
            self.store
                .find_submission_row(CHAT, view, client_message_id)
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
    ) -> LedgerResult<Vec<LedgerRow>> {
        self.with_writer(chat, || self.store.append(chat, view, rows))
    }

    fn producer(&self) -> LedgerResult<Rc<ProducerLease>> {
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

    async fn replace_view(&self, input: StageViewInput<'_>) -> LedgerResult<TranscriptView> {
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

async fn start_script_child(controller: &Controller, parent: &str, view: &TranscriptViewId) {
    use garcon_base::interactive_deadline::interactive_deadline_at;
    use garcon_chats::agent_start_controller::AgentStartRequest;
    use garcon_contract::{
        executors::effective_executor_id,
        start_selection::{ResolvedModelSelection, ResolvedStartSelection},
    };
    use tokio_util::task::TaskTracker;

    let commands = &controller.chats().execution.start_commands;
    let source = commands.support.chats.get_chat(parent).unwrap();
    let executor = effective_executor_id(source.executor_id.as_option().map(String::as_str));
    let child = format!("2{}", &parent[1..]);
    let request = AgentStartRequest {
        selection: ResolvedStartSelection {
            model_selection: ResolvedModelSelection {
                model: source.model.clone(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
            permission_mode: source.permission_mode,
            thinking_mode: source.thinking_mode,
            agent_settings: source.agent_settings_by_id[&source.agent_id].clone(),
        },
        agent_id: &source.agent_id,
        executor_id: &executor,
        chat_id: &child,
        parent_chat_id: parent,
        source_view_id: view,
        client_request_id: format!("script-start-{child}"),
        client_message_id: format!("script-message-{child}"),
        command: "Synthetic task.",
        project_path: &source.project_path,
        title: Some("Synthetic task"),
        transcript_snapshot: None,
    };
    let signal = CancellationToken::new();
    let accepted = commands
        .support
        .chat_mutation_lock
        .run_exclusive_many(
            &[&format!("chat:{parent}"), &format!("chat:{child}")],
            || async {
                commands
                    .submit_script_start_locked(
                        request,
                        garcon_execution::start_commands::ApprovedScriptStart {
                            permissions: Default::default(),
                            guard: ScriptControlCheck::new(|| true),
                            preambles: Vec::new(),
                            reference: None,
                            exact_target_approval: false,
                        },
                        &signal,
                        interactive_deadline_at((commands.support.now)()),
                        TaskTracker::new(),
                    )
                    .await
            },
        )
        .await
        .unwrap_or_else(|failure| panic!("script start failed: {}", failure.cause));
    (accepted.start)();
}

#[tokio::test]
async fn releases_accepted_child_work_after_the_parent_sqlite_ledger_becomes_read_fenced() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            let (enter, entered) = oneshot::channel();
            fixture.provider.start.set(Some(enter));
            let (release, held) = oneshot::channel();
            fixture.provider.start_release.set(Some(held));
            let fenced = Rc::new(Cell::new(false));
            let subscription = fixture.execution().on_input_accepted({
                let db = fixture.db.clone();
                let store = fixture.store.clone();
                let fenced = fenced.clone();
                move |chat, _| {
                    assert_ne!(
                        chat, CHAT,
                        "read-fenced parent must not receive an acknowledgment control turn"
                    );
                    assert!(!fenced.replace(true));
                    rusqlite::Connection::open(&db)
                        .unwrap()
                        .execute_batch("DROP TABLE transcript_rows")
                        .unwrap();
                    assert!(store.current_rows(CHAT).is_err());
                    Ok(())
                }
            });
            start_script_child(&fixture.controller, CHAT, &fixture.view).await;
            let child = timeout(WAIT, entered)
                .await
                .expect("accepted child was not released after parent read fence")
                .unwrap();
            assert!(fenced.get());
            let surface = fixture.controller.chats();
            let lock = &surface
                .execution
                .session_commands
                .support
                .chat_mutation_lock;
            assert!(
                lock.run_exclusive_many(
                    &[&format!("chat:{CHAT}"), &format!("chat:{}", child.chat)],
                    || ready(())
                )
                .now_or_never()
                .is_some(),
                "dispatch must start after both mutation locks are released"
            );
            let rows = fixture.rows(&child.chat).unwrap();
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
                .get_turn_record(&child.chat, &child.run)
                .await
                .unwrap();
            assert_eq!(record.turn_id.as_deref(), Some(child.run.as_str()));
            assert_eq!(record.status, CommandLedgerStatus::Scheduled);
            assert_eq!(fixture.provider.start_count.get(), 1);
            assert!(fixture.provider.resumed.borrow().is_empty());
            drop(subscription);
            release.send(()).unwrap();
            fixture.execution().wait_for_dispatches().await.unwrap();
            fixture.close().await;
        })
        .await;
}

async fn preserves_committed_failure(interrupt: bool) {
    let fixture = Fixture::open(false).await;
    let (enter, entered) = oneshot::channel();
    fixture.provider.start.set(Some(enter));
    let (release, held) = oneshot::channel();
    fixture.provider.start_release.set(Some(held));
    start_script_child(&fixture.controller, CHAT, &fixture.view).await;
    let child = timeout(WAIT, entered).await.unwrap().unwrap();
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
            let fixture = Fixture::open(false).await;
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
            start_script_child(&fixture.controller, CHAT, &fixture.view).await;
            let chat = timeout(WAIT, child).await.unwrap().unwrap();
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

fn received_message_receipt() -> StoredControlReceipt {
    StoredControlReceipt {
        title: "Synthetic receipt".into(),
        content: "Received message.".into(),
        detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived { from_chat_id: None }),
    }
}

fn control_signal(token: &CancellationToken) -> ControlInputSignal<'_> {
    ControlInputSignal {
        token,
        reason: &garcon_base::errors::abort_error,
    }
}

async fn drops_old_view(receipt: Option<StoredControlReceipt>) {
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
    let signal = CancellationToken::new();
    let old = execution
        .deliver_server_control_input(
            CHAT,
            StoredControlInput {
                content: "Old view result.".into(),
                transcript_view_id: fixture.view.as_str().into(),
                created_at: AT.into(),
                receipt,
            },
            control_signal(&signal),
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
    execution
        .deliver_server_control_input(
            CHAT,
            StoredControlInput {
                content: "Current view result.".into(),
                transcript_view_id: replacement.view_id.as_str().into(),
                created_at: AT.into(),
                receipt: None,
            },
            control_signal(&signal),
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
        .run_until(drops_old_view(Some(received_message_receipt())))
        .await;
}

#[tokio::test]
async fn reload_preserves_original_request_addresses_and_trailing_result_evidence_without_redispatch()
 {
    LocalSet::new().run_until(async {
        let fixture = Fixture::open(true).await;
        let command = format!("{RETIRED_START}\n<garcon-schedule every=\"5m\" />\n<garcon-resume-agent ref=\"followup\" chat-id=\"2222222222222222\">Follow up.</garcon-resume-agent>");
        fixture.notice(&fixture.view, AT, None);
        fixture.publish(&command);
        fixture.ledger.drain_commit_notifications().await;
        let published = fixture.rows(CHAT).unwrap();
        assert!(matches!(&published.last().unwrap().data,
            LedgerRowData::ProviderRow { message: ChatMessage::Assistant(row) } if row.content == command
        ));
        assert_eq!(fixture.provider.start_count.get(), 0);
        assert!(fixture.provider.resumed.borrow().is_empty());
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
            assert!(requests.is_empty());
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
