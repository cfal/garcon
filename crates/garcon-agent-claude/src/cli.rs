use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_agents_common::{
    execution::{
        permission_modes::provider_startup_permission_mode,
        runtime_events::{AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome},
    },
    native_session::path_native_session::PathNativeSessionCodec,
    shared::idle_session_purger::{
        DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, IdleSessionPurger,
    },
};
use garcon_base::{log::AgentLogger, panic_containment::contain_sync};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{ClaudeThinkingMode, PermissionMode, ThinkingMode},
    chat_types::{AssistantMessage, ChatMessage, CompactionMessage, ErrorMessage},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::AgentRunningSession,
    native_message_source::{
        NativeMessageSourceInput, NativeSourced, attach_native_message_source,
    },
    producer::{AgentProviderPermissionLifecycle, AgentRunFailureDetail, AgentTerminalPermission},
    resources::ExecutorResult,
};
use garcon_js::{
    Number,
    json::{Opaque, is_truthy},
    trim,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::task::TaskTracker;

use crate::{
    active_turn::ClaudeActiveTurn,
    cli_control::{ClaudeControlBroker, ClaudeControlRequestOptions},
    cli_environment::build_claude_cli_environment,
    cli_invocation::{ClaudeCliArgOptions, build_claude_cli_args},
    cli_process_transport::{
        ClaudeExitUnconfirmed, ClaudeProcessExit, ClaudeProcessOptions, ClaudeProcessSignal,
        ClaudeProcessTransport, ClaudeProcessTransportOptions, ClaudeTransportFailure,
        ClaudeTransportFailureKind, Retirement, spawn_claude_subprocess,
    },
    cli_protocol::{
        ClaudeResultCorrelation, ClaudeTurnInputEvent, ClaudeTurnTerminalState,
        claude_result_failure_message, convert_cli_message_to_chat_messages,
        is_claude_subagent_content,
    },
    cli_session_state::{
        ClaudeProviderStateHandlers, flush_deferred_claude_provider_idle,
        handle_claude_provider_lifecycle_message,
    },
    cli_version::{ClaudeCliVersionProbe, CliVersion},
    compaction::{compaction_summary_text, extract_compaction_summary, parse_compact_metadata},
    disk_attachments::{MaterializedClaudeDiskAttachments, materialize_claude_disk_attachments},
    interrupt_receipt::{
        ClaudeInterruptReceiptHandlers, ClaudeInterruptSession, handle_claude_interrupt_receipt,
    },
    model_context::resolve_claude_model,
    process_retirements::ClaudeProcessRetirementTracker,
    runtime_state::{
        CONVERSATION_RESET_FAILURE, ClaudeRunningSession, ClaudeSessionProcess,
        INTERRUPT_COMPLETION_TIMEOUT, INTERRUPT_RECEIPT_TIMEOUT, InterruptFallbackStage,
        PendingPermission,
    },
    runtime_types::{
        ClaudeProjectPathUpdate, ClaudeResumeRequest, ClaudeStartRequest,
        assert_claude_execution_open,
    },
    session_model::{ClaudeSessionModelOptions, configure_claude_session_model},
    session_options::{
        ClaudeSessionOptions, merge_claude_session_options,
        normalize_claude_thinking_mode_for_state,
    },
    steering::{
        CLAUDE_STEER_IDLE_FENCE_TIMEOUT, CLAUDE_STEER_WRITE_TIMEOUT, ClaudeSteeringController,
        ClaudeSteeringControllerOptions,
    },
    turn_publisher::ClaudeTurnPublisher,
    user_input::{
        ClaudeUserInputFrameOptions, build_claude_initial_user_content,
        build_claude_user_input_frame,
    },
};

mod launch;
mod retirement;
mod session_file;
mod settlement;
mod stream;
mod turns;

pub(crate) type ClaudeStreamHandler = dyn Fn(&Rc<ClaudeRunningSession>, Opaque);
const CLAUDE_INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) struct ClaudeCli {
    pub logger: Rc<dyn AgentLogger>,
    pub control: ClaudeControlBroker,
    pub publisher: ClaudeTurnPublisher,
    pub steering: ClaudeSteeringController,
    pub shutting_down: Cell<bool>,
    sessions: RefCell<IndexMap<String, Rc<ClaudeRunningSession>>>,
    retirements: ClaudeProcessRetirementTracker,
    attachment_directories: TaskTracker,
    idle_purger: IdleSessionPurger,
    native_sessions: Rc<PathNativeSessionCodec>,
    pub transcript_location_check: RefCell<session_file::TranscriptLocationCheck>,
    pub pending_permissions: RefCell<Vec<PendingPermission>>,
    executable: Rc<dyn Fn() -> ExecutorResult<OsString>>,
    pub version_probe: Rc<ClaudeCliVersionProbe>,
}

impl ClaudeCli {
    pub(crate) fn with_executable_reader(
        executable: Rc<dyn Fn() -> ExecutorResult<OsString>>,
        logger: Rc<dyn AgentLogger>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|runtime: &std::rc::Weak<Self>| {
            let runtime = runtime.clone();
            Self {
                executable,
                version_probe: Rc::new(ClaudeCliVersionProbe::default()),
                publisher: ClaudeTurnPublisher::new(logger.clone()),
                steering: ClaudeSteeringController::new(ClaudeSteeringControllerOptions {
                    session: Rc::new({
                        let runtime = runtime.clone();
                        move |id| runtime.upgrade().and_then(|runtime| runtime.session(id))
                    }),
                    is_shutting_down: Rc::new({
                        let runtime = runtime.clone();
                        move || {
                            runtime
                                .upgrade()
                                .is_none_or(|runtime| runtime.shutting_down.get())
                        }
                    }),
                    logger: logger.clone(),
                    write_timeout: CLAUDE_STEER_WRITE_TIMEOUT,
                    flush_deferred_idle: Rc::new({
                        let runtime = runtime.clone();
                        move |session, turn| {
                            if let Some(runtime) = runtime.upgrade() {
                                runtime.flush_provider_idle(session, turn);
                            }
                        }
                    }),
                }),
                logger,
                shutting_down: Cell::new(false),
                sessions: RefCell::default(),
                retirements: ClaudeProcessRetirementTracker::default(),
                attachment_directories: TaskTracker::new(),
                idle_purger: IdleSessionPurger::default(),
                native_sessions: Rc::new(PathNativeSessionCodec::new("claude")),
                transcript_location_check: RefCell::new(Rc::new(|path| {
                    Box::pin(async move { crate::native_path::is_transcript_location(&path).await })
                })),
                pending_permissions: RefCell::default(),
                control: ClaudeControlBroker::new(Rc::new(move |session_id, frame| {
                    let process = runtime
                        .upgrade()
                        .and_then(|runtime| runtime.session(&session_id))
                        .and_then(|session| session.process());
                    match process {
                        Some(process) => process.transport.write_line(frame, Default::default()),
                        None => Box::pin(async move {
                            Err(
                                format!("Claude session {session_id} has no writable process")
                                    .into(),
                            )
                        }),
                    }
                })),
            }
        })
    }

    pub(crate) fn session(&self, id: &str) -> Option<Rc<ClaudeRunningSession>> {
        self.sessions.borrow().get(id).cloned()
    }

    pub(crate) fn register_session(
        &self,
        session: Rc<ClaudeRunningSession>,
    ) -> Option<Rc<ClaudeRunningSession>> {
        self.sessions
            .borrow_mut()
            .insert(session.id.clone(), session)
    }

    pub(crate) fn begin_turn(
        &self,
        session: &ClaudeRunningSession,
        operation: AgentRuntimeOperation,
    ) -> ExecutorResult<Rc<ClaudeActiveTurn>> {
        if session.has_active_turn() {
            return Err(format!("Claude session {} already has an active turn", session.id).into());
        }
        let mut turn = ClaudeActiveTurn::new(session.background_task_count(), operation);
        turn.started_at_iso = Some(session.now_iso()?);
        let turn = Rc::new(turn);
        session.replace_unowned_provider_activity(false);
        session.activate_turn(turn.clone());
        session.touch(turn.started_at);
        Ok(turn)
    }

    pub(crate) fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.sessions
            .borrow()
            .values()
            .filter_map(|session| {
                let turn = session.active_turn()?;
                Some(AgentRunningSession {
                    agent_session_id: session.id.clone(),
                    status: Some("running".into()),
                    started_at: turn.started_at_iso.clone(),
                })
            })
            .collect()
    }
}

#[cfg(all(test, unix))]
mod tests;

fn session_log_id(id: &str) -> String {
    String::from_utf16_lossy(&id.encode_utf16().take(8).collect::<Vec<_>>())
}

fn complete_session_initialization(session: &ClaudeRunningSession) {
    if let Some(initialization) = session.take_initialization() {
        initialization.cancel();
    }
}

async fn await_retirement(
    retirement: ExecutorResult<Option<Rc<Retirement>>>,
) -> ExecutorResult<()> {
    if let Some(retirement) = retirement? {
        retirement.as_ref().clone().await?;
    }
    Ok(())
}

fn env_overrides_changed(
    previous: Option<&IndexMap<String, String>>,
    current: Option<&IndexMap<String, String>>,
) -> bool {
    previous.filter(|environment| !environment.is_empty())
        != current.filter(|environment| !environment.is_empty())
}

fn cli_log_fields<const N: usize>(
    fields: [(&str, serde_json::Value); N],
) -> IndexMap<String, Opaque> {
    IndexMap::from_iter(fields.map(|(key, value)| (key.to_owned(), value.into())))
}
