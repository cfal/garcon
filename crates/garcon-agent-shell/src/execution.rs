use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
};

use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt, stream};
use garcon_agents_common::execution::{
    admission::assert_execution_open,
    producer_adapter::failure_detail,
    resource_table::{AgentResourceTable, DEFAULT_AGENT_RESOURCE_LIMIT},
    runtime_events::panic_error,
};
use garcon_base::subscription::Subscription;
use garcon_base::{
    listener_set::ListenerSet,
    log::AgentLogger,
    panic_containment::{contain_future, contain_sync, defer, test_fault},
};
use garcon_contract::{
    chat_message_coercion::{ChatContentMode, ChatMessageMetadata},
    chat_types::{
        ChatMessage, CommandOutputChannel, CommandOutputFormat, CommandOutputMessage,
        CommandResultMessage, UserMessage,
    },
    command_output::{
        CommandCapture, CommandOutcome, CommandOutcomeKind, CommandOutputContext,
        CommandWorkingDirectory,
    },
    input_format::InputFormat,
};
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    execution::{
        AgentExecution, AgentExecutionAdmission, AgentExecutionContext, AgentExecutionHandle,
        AgentExecutionKind, AgentExecutionResumeRequest, AgentExecutionStartRequest,
        AgentRunningSession, WorkflowInputJson,
    },
    host::AgentEnvironmentReader,
    native_history::AgentHistoryStream,
    producer::{
        AgentEstablishedSession, AgentFinalResponse, AgentPermissionRespondRequest,
        AgentPermissions, AgentProducedRow, AgentProducerBindRequest, AgentProducerControlEvent,
        AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent,
        AgentProducers, AgentRunFailureDetail, AgentRunOutcome,
    },
    resources::{
        AgentProducerBinding, AgentProducerBindingKind, AgentResourceScope, ExecutorCallOptions,
        ExecutorResult, create_agent_resource_ref,
    },
};
use garcon_js::{Clock, to_iso_string, utf16};
use indexmap::IndexMap;
use serde_json::json;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{
    catalog::{DiscoveredShell, is_notes_mode, require_shell_async},
    check_signal,
    native_store::{NativeLog, ShellNativeStore, StoreIo},
    output::CommandOutputTail,
    process::{ShellProcessOptions, ShellWorkingDirectory, execute_shell},
    source::{Submission, parse_submission},
};

enum BindingState {
    Attached,
    DetachOnSettlement,
    Retired,
}

struct Binding {
    reference: AgentProducerBinding,
    chat_id: String,
    state: RefCell<BindingState>,
}

impl Binding {
    fn is_attached(&self) -> bool {
        matches!(*self.state.borrow(), BindingState::Attached)
    }

    fn finish_detach(&self) -> bool {
        let mut state = self.state.borrow_mut();
        if !matches!(*state, BindingState::DetachOnSettlement) {
            return false;
        }
        *state = BindingState::Retired;
        true
    }
}

struct Invocation {
    binding: Rc<Binding>,
    session_id: String,
    started_at: String,
    cancellation: CancellationToken,
    initial_input_committed: CancellationToken,
    settled: CancellationToken,
    handle: AgentExecutionHandle,
}

type Listener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;

struct State<I> {
    scope: AgentResourceScope,
    logger: Rc<dyn AgentLogger>,
    environment: Rc<dyn AgentEnvironmentReader>,
    store: Rc<ShellNativeStore<I>>,
    clock: Rc<dyn Clock>,
    new_id: Rc<dyn Fn() -> String>,
    bindings: AgentResourceTable<AgentProducerBindingKind, Rc<Binding>>,
    handles: AgentResourceTable<AgentExecutionKind, Rc<Invocation>>,
    listeners: ListenerSet<Listener>,
    active: RefCell<IndexMap<String, Rc<Invocation>>>,
    native_readers: RefCell<HashSet<String>>,
    lifecycle: Mutex<()>,
    closed: Cell<bool>,
}

#[derive(Clone)]
pub(crate) struct ShellExecution<I>(Rc<State<I>>);

struct Request {
    context: AgentExecutionContext,
    prompt: String,
    resume: bool,
}

struct Command {
    source: String,
    format: CommandOutputFormat,
    shell: DiscoveredShell,
    workflow_input: Option<WorkflowInputJson>,
}

impl<I: StoreIo> ShellExecution<I> {
    pub(crate) fn new(
        scope: AgentResourceScope,
        logger: Rc<dyn AgentLogger>,
        environment: Rc<dyn AgentEnvironmentReader>,
        store: Rc<ShellNativeStore<I>>,
        clock: Rc<dyn Clock>,
        new_id: Rc<dyn Fn() -> String>,
    ) -> Self {
        Self(Rc::new(State {
            bindings: AgentResourceTable::new(
                scope.clone(),
                AgentProducerBindingKind::Producer,
                usize::MAX,
            ),
            handles: AgentResourceTable::new(
                scope.clone(),
                AgentExecutionKind::Execution,
                DEFAULT_AGENT_RESOURCE_LIMIT,
            ),
            scope,
            logger,
            environment,
            store,
            clock,
            new_id,
            listeners: ListenerSet::default(),
            active: RefCell::default(),
            native_readers: RefCell::default(),
            lifecycle: Mutex::default(),
            closed: Cell::default(),
        }))
    }

    async fn launch(
        &self,
        request: Request,
        session: impl FnOnce() -> ExecutorResult<String>,
        has_extra_input: bool,
        options: Option<ExecutorCallOptions>,
        admission: Option<Rc<dyn AgentExecutionAdmission>>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let signal = match &admission {
            Some(admission) => Some(admission.signal().clone()),
            None => options.and_then(|options| options.signal),
        };
        let assert_open = || {
            match admission.as_deref() {
                Some(admission) => assert_execution_open(admission),
                None => check_signal(signal.as_ref()),
            }?;
            self.0.assert_admitting()
        };
        assert_open()?;
        if has_extra_input || request.context.endpoint.is_some() {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::INVALID_SETTINGS,
                "Shell accepts only the explicitly submitted command.",
                false,
                None,
            )
            .into());
        }
        let workflow_input = request
            .context
            .submission
            .as_ref()
            .and_then(|submission| submission.workflow_input_json.clone());
        if workflow_input.is_some() && is_notes_mode(&request.context.model) {
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::INVALID_SETTINGS,
                "Notes do not accept workflow input data; select a shell mode.",
                false,
                None,
            )
            .into());
        }
        let chat = &request.context.chat_id;
        if let Some(active) = self
            .0
            .active(chat)
            .filter(|active| active.cancellation.is_cancelled())
        {
            active.settled.cancelled().await;
        }
        assert_open()?;
        let binding = self.0.bindings.get(&request.context.producer_binding)?;
        if !binding.is_attached() || binding.chat_id != *chat {
            return Err(stale("Producer binding is unavailable").into());
        }
        self.0.assert_available(chat)?;
        let command = if is_notes_mode(&request.context.model) {
            None
        } else {
            let Submission { source, format } = parse_submission(&request.prompt)?;
            Some(Command {
                source: source.to_owned(),
                format,
                shell: require_shell_async(self.0.environment.as_ref(), &request.context.model)
                    .await?,
                workflow_input,
            })
        };
        assert_open()?;
        if !binding.is_attached() {
            return Err(stale("Producer binding is unavailable").into());
        }
        self.0.assert_available(chat)?;
        let session_id = session()?;
        let fresh_session = !request.resume;
        let handle =
            create_agent_resource_ref(self.0.scope.clone(), AgentExecutionKind::Execution, || {
                (self.0.new_id)()
            });
        let invocation = Rc::new(Invocation {
            binding,
            session_id,
            handle: handle.clone(),
            started_at: self.0.timestamp()?,
            cancellation: signal
                .as_ref()
                .map_or_else(CancellationToken::new, CancellationToken::child_token),
            initial_input_committed: CancellationToken::new(),
            settled: CancellationToken::new(),
        });
        self.0.handles.bind(&handle, invocation.clone())?;
        self.0
            .active
            .borrow_mut()
            .insert(chat.clone(), invocation.clone());
        let state = self.0.clone();
        let settle = defer({
            let (state, invocation) = (state.clone(), invocation.clone());
            move || {
                if invocation.binding.finish_detach() {
                    let _ = state.bindings.delete(&invocation.binding.reference);
                }
                invocation.settled.cancel();
            }
        });
        let release = defer({
            let (state, invocation) = (state.clone(), invocation.clone());
            let chat = request.context.chat_id.clone();
            move || {
                if let Ok(mut active) = state.active.try_borrow_mut()
                    && active
                        .get(&chat)
                        .is_some_and(|current| Rc::ptr_eq(current, &invocation))
                {
                    active.shift_remove(&chat);
                }
                let _ = state.handles.delete(&invocation.handle);
            }
        });
        let (committed, settled) = (
            invocation.initial_input_committed.clone(),
            invocation.settled.clone(),
        );
        tokio::task::spawn_local(async move {
            let terminal = match contain_future(
                "shell_execution.run",
                state.run(&invocation, &request, command),
            )
            .await
            {
                Ok(result) => result,
                Err(report) => {
                    report.log_agent(&*state.logger, "Shell run failed", &[]);
                    Err(panic_error(&report))
                }
            }
            .unwrap_or_else(|error| {
                run_ended(
                    &request,
                    AgentRunOutcome::Failed {
                        error: Some(failure_detail(error.as_ref())),
                    },
                    None,
                )
            });
            test_fault::maybe_panic("shell_execution.settle");
            release.run_now();
            state.emit(&invocation.binding, provider(terminal));
            settle.run_now();
        });
        if fresh_session {
            tokio::select! {
                () = committed.cancelled() => {},
                () = settled.cancelled() => {},
            }
        }
        Ok(handle)
    }

    pub(crate) fn history(
        &self,
        chat_id: String,
        session_id: ExecutorResult<String>,
        signal: CancellationToken,
    ) -> AgentHistoryStream<'static> {
        let state = self.0.clone();
        stream::once(async move {
            let session_id = session_id?;
            state.assert_available(&chat_id)?;
            state.native_readers.borrow_mut().insert(chat_id.clone());
            let reader = NativeReader { state, chat_id };
            let log = reader
                .state
                .store
                .load(&session_id, &reader.chat_id)
                .await?;
            if let Err(error) = log.reconcile().await {
                let _ = log.close().await;
                return Err(error);
            }
            Ok::<_, Box<dyn std::error::Error>>(stream::try_unfold(
                (log.messages(signal), reader),
                |(mut messages, reader)| async move {
                    Ok(messages
                        .try_next()
                        .await?
                        .map(|batch| (batch, (messages, reader))))
                },
            ))
        })
        .try_flatten()
        .boxed_local()
    }

    pub(crate) async fn release(&self, chat_id: &str, session_id: &str) -> ExecutorResult<()> {
        if let Some(active) = self
            .0
            .active(chat_id)
            .filter(|active| active.session_id == session_id)
        {
            active.cancellation.cancel();
            active.settled.cancelled().await;
        }
        if self.0.native_readers.borrow().contains(chat_id) {
            return Err(busy().into());
        }
        self.0.store.remove(session_id).await
    }

    pub(crate) async fn start(&self) -> ExecutorResult<()> {
        let _lifecycle = self.0.lifecycle.lock().await;
        self.0.store.initialize().await?;
        self.0.closed.set(false);
        Ok(())
    }

    pub(crate) async fn stop(&self) -> ExecutorResult<()> {
        let _lifecycle = self.0.lifecycle.lock().await;
        self.0.closed.set(true);
        let active: Vec<_> = self.0.active.borrow().values().cloned().collect();
        for invocation in &active {
            invocation.cancellation.cancel();
        }
        for invocation in active {
            invocation.settled.cancelled().await;
        }
        self.0.bindings.clear();
        Ok(())
    }
}

impl<I: StoreIo> State<I> {
    fn assert_admitting(&self) -> ExecutorResult<()> {
        if self.closed.get() {
            return Err(stale("Shell execution has shut down").into());
        }
        Ok(())
    }

    fn active(&self, chat: &str) -> Option<Rc<Invocation>> {
        self.active.borrow().get(chat).cloned()
    }

    fn assert_available(&self, chat: &str) -> ExecutorResult<()> {
        if self.active.borrow().contains_key(chat) || self.native_readers.borrow().contains(chat) {
            return Err(busy().into());
        }
        Ok(())
    }

    fn timestamp(&self) -> ExecutorResult<String> {
        Ok(to_iso_string(self.clock.now_ms())?)
    }

    fn emit(&self, binding: &Binding, event: AgentProducerNotificationEvent) -> bool {
        if !binding.is_attached() {
            return false;
        }
        let notice = AgentProducerNotification {
            binding: binding.reference.clone(),
            event,
        };
        for listener in self.listeners.snapshot() {
            match contain_sync("shell_execution.publish", || listener(notice.clone())) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.logger.warn(
                    "Shell transcript publication failed; native history retained",
                    Some(&reason(error.as_ref())),
                ),
                Err(report) => report.log_agent(
                    &*self.logger,
                    "Shell transcript publication failed; native history retained",
                    &[],
                ),
            }
        }
        true
    }

    fn publish_session(&self, invocation: &Invocation) -> ExecutorResult<bool> {
        let session = AgentEstablishedSession {
            agent_session_id: invocation.session_id.clone(),
            native_session: Some(self.store.reference(&invocation.session_id)?),
            native_seed_receipt: None,
        };
        let published = self.emit(
            &invocation.binding,
            provider(AgentProducerEvent::Session { session }),
        );
        invocation.initial_input_committed.cancel();
        Ok(published)
    }

    fn publish_started(&self, invocation: &Invocation, request: &Request) {
        self.emit(
            &invocation.binding,
            AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Started {
                run_id: request.context.run_id.clone(),
            }),
        );
    }

    fn publish_row(&self, invocation: &Invocation, message: ChatMessage) {
        self.emit(
            &invocation.binding,
            provider(AgentProducerEvent::Rows {
                rows: vec![AgentProducedRow {
                    message,
                    provider_meta: None,
                }],
            }),
        );
    }

    async fn run(
        &self,
        invocation: &Invocation,
        request: &Request,
        command: Option<Command>,
    ) -> ExecutorResult<AgentProducerEvent> {
        let mut session_published = false;
        let log = if request.resume {
            self.store
                .load(&invocation.session_id, &request.context.chat_id)
                .await
        } else {
            self.store
                .create(&invocation.session_id, &request.context.chat_id)
                .await
        };
        let outcome = match log {
            Err(error) => invocation_failure(invocation, request, failure_detail(error.as_ref())),
            Ok(log) => {
                let result = match log
                    .reconcile()
                    .await
                    .and_then(|()| check_signal(Some(&invocation.cancellation)))
                {
                    Err(error) => Ok(invocation_failure(
                        invocation,
                        request,
                        failure_detail(error.as_ref()),
                    )),
                    Ok(()) => match command {
                        None => {
                            self.record_note(&log, invocation, request, &mut session_published)
                                .await
                        }
                        Some(command) => {
                            self.run_command(
                                &log,
                                invocation,
                                request,
                                command,
                                &mut session_published,
                            )
                            .await
                        }
                    },
                };
                let result = match log.close().await {
                    Ok(()) => {
                        if !request.resume && !session_published {
                            self.store.remove(&invocation.session_id).await?;
                        }
                        result
                    }
                    Err(error) => result.and(Err(error)),
                };
                result.unwrap_or_else(|error| {
                    invocation_failure(invocation, request, failure_detail(error.as_ref()))
                })
            }
        };
        Ok(outcome)
    }

    async fn record_note(
        &self,
        log: &NativeLog,
        invocation: &Invocation,
        request: &Request,
        session_published: &mut bool,
    ) -> ExecutorResult<AgentProducerEvent> {
        let format = if request.context.model == "notes-markdown" {
            InputFormat::Markdown
        } else {
            InputFormat::Plain
        };
        let input = native_input(request, invocation, format);
        log.append(
            &(self.new_id)(),
            &input,
            Some(&json!({
                "kind": "note", "version": 1, "format": format, "completed": true,
            })),
        )
        .await?;
        *session_published = self.publish_session(invocation)?;
        self.publish_started(invocation, request);
        Ok(run_ended(
            request,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::LiteralText {
                    text: String::new(),
                }),
            },
            None,
        ))
    }

    async fn run_command(
        &self,
        log: &NativeLog,
        invocation: &Invocation,
        request: &Request,
        command: Command,
        session_published: &mut bool,
    ) -> ExecutorResult<AgentProducerEvent> {
        let command_id = (self.new_id)();
        let context = CommandOutputContext {
            executor_id: self.scope.executor_id.clone(),
            project_path: request.context.project_path.clone(),
        };
        let input = native_input(request, invocation, InputFormat::Plain);
        log.append(&command_id, &input, Some(&json!({
            "source": command.source, "format": command.format, "family": command.shell.family.as_str(),
            "executable": command.shell.executable, "projectPath": context.project_path,
            "executorId": context.executor_id,
        }))).await?;
        let mut output = CommandOutputTail::default();
        let mut offsets = [0, 0];
        let result = async {
            *session_published = self.publish_session(invocation)?;
            self.publish_started(invocation, request);
            execute_shell(ShellProcessOptions {
                family: command.shell.family,
                executable: &command.shell.executable,
                source: &command.source,
                cwd: &context.project_path,
                temporary_root: self.store.directory().await?,
                signal: &invocation.cancellation,
                environment: None,
                workflow_input: command.workflow_input.as_ref(),
                output: &mut |channel, content| {
                    test_fault::maybe_panic("shell_execution.output");
                    let (index, format) = if channel == CommandOutputChannel::Stdout {
                        (0, command.format)
                    } else {
                        (1, CommandOutputFormat::Plain)
                    };
                    let offset = offsets[index];
                    offsets[index] += utf16::len(&content) as u64;
                    output.append(CommandOutputMessage {
                        timestamp: self.timestamp()?,
                        command_id: command_id.clone(),
                        channel,
                        format,
                        content,
                        context: Some(context.clone()),
                        offset,
                    });
                    Ok(())
                },
            })
            .await
        }
        .await;
        let snapshot = output.messages();
        let publish_output = async || {
            for message in &snapshot {
                let message = ChatMessage::CommandOutput(message.clone());
                log.append(&command_id, &message, None).await?;
                self.publish_row(invocation, message);
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let outcome = result.map(|result| {
            let (cwd, invalid) = match result.cwd {
                ShellWorkingDirectory::Invalid { reason } => {
                    (CommandWorkingDirectory::Unavailable { reason }, true)
                }
                ShellWorkingDirectory::Outcome(cwd) => (cwd, false),
            };
            let outcome = if result.interrupted {
                CommandOutcomeKind::Interrupted
            } else if result.exit_code == Some(0) && result.complete && !invalid {
                CommandOutcomeKind::Finished
            } else {
                CommandOutcomeKind::Failed
            };
            let capture = if !result.complete {
                CommandCapture::Incomplete
            } else if output.truncated {
                CommandCapture::Truncated
            } else {
                CommandCapture::Complete
            };
            CommandOutcome {
                outcome,
                exit_code: result.exit_code,
                signal: result.signal,
                capture,
                cwd,
            }
        });
        let result_message = |outcome| {
            self.timestamp()
                .map(|timestamp| CommandResultMessage::new(timestamp, command_id.clone(), outcome))
        };
        let combined = match outcome {
            Ok(outcome) => {
                async {
                    publish_output().await?;
                    let message = result_message(outcome.clone())?;
                    log.append_process_result(&message).await?;
                    let text = message.content.clone();
                    self.publish_row(invocation, ChatMessage::CommandResult(message));
                    Ok((outcome, text))
                }
                .await
            }
            Err(error) => {
                publish_output().await?;
                Err(error)
            }
        };
        let (outcome, result_text) = match combined {
            Ok(result) => result,
            Err(error) => {
                let mut failure = failure_detail(error.as_ref());
                let cancelled = invocation.cancellation.is_cancelled();
                let partial = CommandOutcome {
                    outcome: if cancelled {
                        CommandOutcomeKind::Interrupted
                    } else {
                        CommandOutcomeKind::Failed
                    },
                    exit_code: None,
                    signal: None,
                    capture: CommandCapture::Incomplete,
                    cwd: CommandWorkingDirectory::Unavailable {
                        reason: utf16::truncate(&error.to_string(), 1024).to_owned(),
                    },
                };
                let recorded = async {
                    let message = result_message(partial)?;
                    let text = message.content.clone();
                    let message = ChatMessage::CommandResult(message);
                    log.append(&command_id, &message, None).await?;
                    self.publish_row(invocation, message);
                    Ok::<_, Box<dyn std::error::Error>>(text)
                }
                .await;
                match recorded {
                    Ok(text) => failure.message = Some(text),
                    Err(error) => self.logger.error(
                        "Shell native history is incomplete",
                        Some(&reason(error.as_ref())),
                    ),
                }
                return Ok(invocation_failure(invocation, request, failure));
            }
        };
        let terminal = match outcome.outcome {
            CommandOutcomeKind::Finished => {
                let mut text = snapshot
                    .into_iter()
                    .find(|message| message.channel == CommandOutputChannel::Stdout)
                    .map_or_else(String::new, |message| message.content);
                if output.truncated {
                    text.insert_str(
                        0,
                        "[Output truncated to the last 64 KiB across stdout and stderr]\n",
                    );
                }
                AgentRunOutcome::Finished {
                    final_response: Some(AgentFinalResponse::LiteralText { text }),
                }
            }
            CommandOutcomeKind::Interrupted => AgentRunOutcome::Interrupted,
            _ => AgentRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "PROVIDER_FAILURE".to_owned(),
                    message: Some(result_text),
                }),
            },
        };
        Ok(run_ended(request, terminal, Some(outcome.cwd)))
    }
}

#[async_trait(?Send)]
impl<I: StoreIo> AgentExecution for ShellExecution<I> {
    async fn start(
        &self,
        request: AgentExecutionStartRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.start_with_admission(request, options, None).await
    }

    async fn start_with_admission(
        &self,
        request: AgentExecutionStartRequest,
        options: Option<ExecutorCallOptions>,
        admission: Option<Rc<dyn AgentExecutionAdmission>>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let has_extra_input = !request.attachments.is_empty() || request.carried_context.is_some();
        self.launch(
            Request {
                context: request.context,
                prompt: request.prompt,
                resume: false,
            },
            || Ok((self.0.new_id)()),
            has_extra_input,
            options,
            admission,
        )
        .await
    }

    async fn resume(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.resume_with_admission(request, options, None).await
    }

    async fn resume_with_admission(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
        admission: Option<Rc<dyn AgentExecutionAdmission>>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let has_extra_input = !request.attachments.is_empty();
        self.launch(
            Request {
                context: request.context,
                prompt: request.prompt,
                resume: true,
            },
            || {
                self.0
                    .store
                    .session_id(
                        request.native_session.as_ref(),
                        Some(&request.agent_session_id),
                    )
                    .map(str::to_owned)
                    .map_err(Into::into)
            },
            has_extra_input,
            options,
            admission,
        )
        .await
    }

    async fn abort(
        &self,
        handle: AgentExecutionHandle,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        let invocation = self.0.handles.get(&handle)?;
        invocation.cancellation.cancel();
        invocation.settled.cancelled().await;
        Ok(true)
    }

    async fn running_sessions(
        &self,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>> {
        Ok(self
            .0
            .active
            .borrow()
            .values()
            .map(|invocation| AgentRunningSession {
                agent_session_id: invocation.session_id.clone(),
                status: Some("running".to_owned()),
                started_at: Some(invocation.started_at.clone()),
            })
            .collect())
    }
}

#[async_trait(?Send)]
impl<I: StoreIo> AgentProducers for ShellExecution<I> {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(self.0.scope.clone())
    }

    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.0.assert_admitting()?;
        let AgentProducerBindRequest { binding, chat_id } = request;
        self.0.bindings.bind(
            &binding,
            Rc::new(Binding {
                reference: binding.clone(),
                chat_id,
                state: RefCell::new(BindingState::Attached),
            }),
        )
    }

    async fn close(
        &self,
        reference: AgentProducerBinding,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        let binding = self.0.bindings.get(&reference)?;
        binding.state.replace(BindingState::Retired);
        self.0.bindings.delete(&reference)?;
        if let Some(active) = self
            .0
            .active(&binding.chat_id)
            .filter(|active| Rc::ptr_eq(&active.binding, &binding))
        {
            active.cancellation.cancel();
            active.settled.cancelled().await;
        }
        Ok(())
    }

    fn detach(&self, reference: AgentProducerBinding) {
        let Ok(binding) = self.0.bindings.get(&reference) else {
            return;
        };
        if self
            .0
            .active(&binding.chat_id)
            .is_some_and(|active| Rc::ptr_eq(&active.binding, &binding))
        {
            binding.state.replace(BindingState::DetachOnSettlement);
        } else {
            binding.state.replace(BindingState::Retired);
            let _ = self.0.bindings.delete(&reference);
        }
    }

    fn subscribe(&self, listener: Rc<Listener>) -> Subscription {
        self.0.listeners.subscribe(listener)
    }
}

#[async_trait(?Send)]
impl<I: StoreIo> AgentPermissions for ShellExecution<I> {
    async fn respond(
        &self,
        _request: AgentPermissionRespondRequest,
        _options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Err(stale("Shell has no permission requests").into())
    }
}

struct NativeReader<I> {
    state: Rc<State<I>>,
    chat_id: String,
}

impl<I> Drop for NativeReader<I> {
    fn drop(&mut self) {
        self.state.native_readers.borrow_mut().remove(&self.chat_id);
    }
}

fn native_input(request: &Request, invocation: &Invocation, format: InputFormat) -> ChatMessage {
    let submission = request.context.submission.as_ref();
    let mut metadata = ChatMessageMetadata::default();
    metadata.content_mode = Some(ChatContentMode::Literal);
    metadata.content_format = Some(format);
    metadata.client_message_id = submission
        .and_then(|submission| submission.client_message_id.as_ref())
        .filter(|id| !id.is_empty())
        .cloned();
    ChatMessage::User(UserMessage {
        timestamp: submission
            .map_or(&invocation.started_at, |submission| &submission.timestamp)
            .clone(),
        content: request.prompt.clone(),
        images: None,
        metadata: Some(metadata),
        presentation: submission.and_then(|submission| submission.presentation.clone()),
    })
}

fn provider(event: AgentProducerEvent) -> AgentProducerNotificationEvent {
    AgentProducerNotificationEvent::Provider(event)
}

fn run_ended(
    request: &Request,
    outcome: AgentRunOutcome,
    working_directory: Option<CommandWorkingDirectory>,
) -> AgentProducerEvent {
    AgentProducerEvent::RunEnded {
        run_id: request.context.run_id.clone(),
        outcome,
        working_directory,
    }
}

fn invocation_failure(
    invocation: &Invocation,
    request: &Request,
    failure: AgentRunFailureDetail,
) -> AgentProducerEvent {
    let outcome = if invocation.cancellation.is_cancelled() {
        AgentRunOutcome::Interrupted
    } else {
        AgentRunOutcome::Failed {
            error: Some(failure),
        }
    };
    run_ended(request, outcome, None)
}

fn reason(error: &dyn std::error::Error) -> IndexMap<String, garcon_js::json::Opaque> {
    IndexMap::from_iter([("reason".to_owned(), json!(error.to_string()).into())])
}

fn busy() -> AgentIntegrationError {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::SESSION_BUSY,
        "The previous shell invocation or native import has not settled.",
        true,
        None,
    )
}

fn stale(message: &str) -> AgentCallError {
    AgentCallError::with_code(
        AgentDeliveryOutcome::Rejected,
        message,
        AgentIntegrationErrorCode::STALE_RESOURCE,
    )
}
