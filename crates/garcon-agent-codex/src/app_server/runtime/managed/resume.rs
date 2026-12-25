use std::rc::Rc;

use garcon_agents_common::shared::shared_probe::wait_unless_aborted;
use garcon_base::event_loop::spawn_started;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code};
use serde_json::json;

use crate::{
    app_server::{
        request_builders::{
            build_thread_resume_params, codex_sandbox_settings, codex_source_runtime_identity,
        },
        runtime_support::{is_active_session_status, is_terminal_session_status},
    },
    native_path::resolve_codex_native_path,
    runtime_types::{CodexResumeRequest, restore_admission_abort},
    service_tier::{CodexServiceTier, codex_service_tier},
};

use super::{
    CodexAppServerClient, CodexAppServerRuntime, CodexClientEvents, CodexExecutionRequest,
    CodexSessionSource, ExecutorResult, FinishSessionOptions, Reactivation, RunningStatus,
    humanize_codex_app_server_error, publish_failed,
};

type OpeningClient = (CodexAppServerClient, CodexClientEvents);

impl CodexAppServerRuntime {
    pub(crate) fn retains_thread(&self, chat: &str, id: &str) -> bool {
        self.sources()
            .latest_for_chat(chat)
            .is_some_and(|source| source.thread_id == id)
    }

    pub async fn run_turn(&self, request: CodexResumeRequest) -> ExecutorResult<()> {
        self.resume_admitted(request, ResumeAction::Turn).await
    }

    pub async fn compact(&self, request: CodexResumeRequest) -> ExecutorResult<()> {
        request.execution.assert_open()?;
        if self.sources().active(&request.agent_session_id).is_some() {
            return Err("Cannot compact while a Codex turn is active".into());
        }
        self.resume_admitted(request, ResumeAction::Compaction)
            .await
    }

    async fn resume_admitted(
        &self,
        request: CodexResumeRequest,
        action: ResumeAction,
    ) -> ExecutorResult<()> {
        let runtime = self.clone();
        spawn_started(async move { runtime.resume_and_deliver(request, action).await }).await?
    }

    async fn resume_and_deliver(
        &self,
        mut request: CodexResumeRequest,
        action: ResumeAction,
    ) -> ExecutorResult<()> {
        request.execution.assert_open()?;
        let mut opening = None;
        let mut active = None;
        let result = async {
            let source = self
                .resume_session(&mut request, action, &mut opening)
                .await?;
            active = Some(source.clone());
            let events = opening.as_ref().map(|(_, events)| events);
            match action {
                ResumeAction::Turn => {
                    self.deliver_resumed_turn(&source, &request.execution, events)
                        .await
                }
                ResumeAction::Compaction => {
                    self.deliver_compaction(&source, &request.execution, events)
                        .await
                }
            }
        }
        .await;
        if let Err(error) = &result {
            let operation = &request.execution.operation;
            let message = humanize_codex_app_server_error(error.as_ref());
            let admission_closed = request.execution.assert_open().is_err();
            let stopping = if let Some(source) = &active {
                (admission_closed && action == ResumeAction::Turn)
                    .then(|| self.shutdown_client(&source.client))
            } else {
                opening
                    .as_ref()
                    .map(|(client, _)| self.shutdown_client(client))
            };
            if let Some(source) = active {
                if let Some((_, events)) = &opening {
                    events.discard();
                }
                let options = FinishSessionOptions {
                    aborted: admission_closed,
                    failed_message: (!admission_closed).then_some(message),
                    ..Default::default()
                };
                self.finish_session(&source, options, Some(operation));
                if admission_closed && action == ResumeAction::Turn {
                    self.retire_source(&source);
                }
            } else {
                if !admission_closed {
                    publish_failed(
                        self.0.logger.as_ref(),
                        &operation.chat_id,
                        message,
                        Some(operation),
                    );
                }
                if let Some((_, events)) = opening {
                    events.discard();
                }
            }
            if let Some(shutdown) = stopping {
                shutdown.await;
            }
        }
        result
    }

    async fn deliver_resumed_turn(
        &self,
        source: &CodexSessionSource,
        execution: &CodexExecutionRequest,
        events: Option<&CodexClientEvents>,
    ) -> ExecutorResult<()> {
        source.begin_delivery();
        let outcome = async {
            if !self.is_current(source) {
                return Err("Codex session ended while resuming the thread".into());
            }
            let _input = source.input_lane.lock().await;
            if let Some(events) = events {
                events.release()?;
            }
            if !self.is_current(source) || source.has_terminal_pending_finish() {
                return Err("Codex session ended before turn delivery".into());
            }
            source
                .settings
                .record_explicit_effort(&execution.thread_configuration());
            mark_resume_started(execution).await?;
            self.start_requested_turn(source, execution).await?;
            if source.active_turn_id().is_some() && !source.has_terminal_pending_finish() {
                source.take_pending_finish();
            }
            Ok(())
        }
        .await;
        source.end_delivery();
        self.flush_pending_finish(source);
        outcome
    }

    async fn deliver_compaction(
        &self,
        source: &CodexSessionSource,
        execution: &CodexExecutionRequest,
        events: Option<&CodexClientEvents>,
    ) -> ExecutorResult<()> {
        source.with_items(|items, _| items.mark_manual_compaction());
        if let Some(events) = events {
            events.release()?;
        }
        mark_resume_started(execution).await?;
        self.assert_thread_exited(&source.thread_id)?;
        source.expect_turn(execution.operation.clone());
        source
            .client
            .request(
                "thread/compact/start",
                Some(&json!({ "threadId": source.thread_id })),
                None,
            )
            .await?;
        Ok(())
    }

    async fn resume_session(
        &self,
        request: &mut CodexResumeRequest,
        action: ResumeAction,
        opening: &mut Option<OpeningClient>,
    ) -> ExecutorResult<Rc<CodexSessionSource>> {
        let thread_id = request.agent_session_id.clone();
        self.wait_for_closing_thread(&thread_id, request.execution.admission.as_deref())
            .await?;
        request.execution.assert_open()?;
        let chat_id = request.execution.operation.chat_id.clone();
        let runtime_identity = codex_source_runtime_identity(
            request.execution.env_overrides.as_ref(),
            request.execution.activation.codex_config.as_ref(),
        );
        let retained = self
            .sources()
            .latest_for_chat(&chat_id)
            .filter(|source| source.thread_id == thread_id);
        let path_changed = retained.as_ref().is_some_and(|source| {
            source
                .native_path()
                .as_deref()
                .zip(request.native_path.as_deref())
                .is_some_and(|(retained, requested)| retained != requested)
        });
        if path_changed {
            self.resolve_resume_path(request).await?;
        }
        let can_reuse = |source: &CodexSessionSource, request: &CodexResumeRequest| {
            source.runtime_identity == runtime_identity
                && source
                    .native_path()
                    .as_deref()
                    .zip(request.native_path.as_deref())
                    .is_none_or(|(retained, requested)| retained == requested)
                && can_reuse_settings(source, &request.execution)
        };
        let mut interrupted_writer_ready = false;
        if let Some(source) = &retained
            && self.is_retained(source)
            && is_active_session_status(source.status())
        {
            match source.status() {
                RunningStatus::Interrupting if can_reuse(source, request) => {
                    let acknowledgement = source.interrupt.current().ok_or_else(|| busy(
                        "Codex thread interruption has not established a replacement-turn barrier",
                    ))?;
                    interrupted_writer_ready =
                        wait_for_admission(&request.execution, acknowledgement).await?;
                    if !interrupted_writer_ready {
                        return Err(busy(
                            "Codex turn interruption failed before the next turn could start",
                        )
                        .into());
                    }
                }
                RunningStatus::Interrupting | RunningStatus::Completing => {
                    self.wait_for_terminal(source, &request.execution).await?;
                }
                _ => return Err(busy("Codex thread already has an active turn").into()),
            }
            request.execution.assert_open()?;
        }

        let writer_ready = |source: &CodexSessionSource| {
            is_terminal_session_status(source.status())
                || (source.status() == RunningStatus::Interrupting && interrupted_writer_ready)
        };
        let mut path_resolved = false;
        loop {
            if let Some(source) = &retained {
                if source.status() == RunningStatus::Interrupting
                    && interrupted_writer_ready
                    && self.is_retained(source)
                    && !can_reuse_settings(source, &request.execution)
                {
                    self.wait_for_terminal(source, &request.execution).await?;
                    request.execution.assert_open()?;
                }
                if source.settings.has_pending_configuration() {
                    source.settings.wait_for_configuration().await;
                    request.execution.assert_open()?;
                    if !self.is_retained(source) {
                        return Err(busy("Codex session changed while updating settings").into());
                    }
                    if !writer_ready(source) {
                        return Err(
                            busy("Codex thread became active while settling settings").into()
                        );
                    }
                    continue;
                }
                if self.is_retained(source) && writer_ready(source) && can_reuse(source, request) {
                    self.assert_thread_exited(&thread_id)?;
                    return self.reactivate(source, request);
                }
            }
            if path_resolved {
                break;
            }
            self.resolve_resume_path(request).await?;
            path_resolved = true;
        }
        if let Some(source) = &retained
            && is_terminal_session_status(source.status())
        {
            let shutdown = self.shutdown_client(&source.client);
            self.retire_source(source);
            shutdown.await;
        }

        let proxy = self.execution_proxy(&request.execution).await?;
        self.assert_thread_exited(&thread_id)?;
        if self.sources().active(&thread_id).is_some() {
            return Err(busy("Codex thread became active before opening the client").into());
        }
        let (client, events) = self.new_client(
            request.execution.env_overrides.as_ref(),
            request.execution.activation.codex_config.as_ref(),
            Some(&thread_id),
            proxy,
        )?;
        *opening = Some((client.clone(), events));
        let initialize = client.connect().await?;
        request.execution.assert_open()?;
        self.assert_thread_exited(&thread_id)?;
        if self.sources().active(&thread_id).is_some() {
            return Err(busy("Codex thread became active before resume").into());
        }
        let params = build_thread_resume_params(
            &request.execution.activation,
            &thread_id,
            request.native_path.as_deref(),
        );
        let resumed = client.request("thread/resume", Some(&params), None).await?;
        request.execution.assert_open()?;
        if action == ResumeAction::Compaction {
            request.execution.thinking_mode = None;
        }
        self.activate_session(
            &request.execution,
            client,
            &resumed,
            &initialize,
            request.native_path.as_deref(),
        )
    }

    fn reactivate(
        &self,
        source: &Rc<CodexSessionSource>,
        request: &CodexResumeRequest,
    ) -> ExecutorResult<Rc<CodexSessionSource>> {
        let now = self.timestamp()?;
        let execution = &request.execution;
        self.clean_attachments(source);
        source.reactivate(Reactivation {
            started_at: now,
            native_path: request.native_path.clone(),
            model: execution.activation.model.clone(),
            tier: codex_service_tier(execution.activation.speed),
            operation: execution.operation.clone(),
        });
        source.interrupt.clear();
        let retired = self.0.state.borrow_mut().sources.activate(source.clone());
        drop(retired);
        Ok(source.clone())
    }

    fn is_retained(&self, source: &Rc<CodexSessionSource>) -> bool {
        self.sources()
            .latest_for_chat(&source.chat_id)
            .is_some_and(|current| Rc::ptr_eq(&current, source))
    }

    async fn wait_for_terminal(
        &self,
        source: &Rc<CodexSessionSource>,
        execution: &CodexExecutionRequest,
    ) -> ExecutorResult<()> {
        if !self.is_retained(source) || is_terminal_session_status(source.status()) {
            return execution.assert_open();
        }
        wait_for_admission(execution, source.terminal.notified()).await
    }

    async fn resolve_resume_path(&self, request: &mut CodexResumeRequest) -> ExecutorResult<()> {
        let Some(path) = request
            .native_path
            .as_deref()
            .filter(|path| !path.is_empty())
        else {
            return Ok(());
        };
        let signal = request
            .execution
            .admission
            .as_ref()
            .map(|admission| admission.signal().clone())
            .unwrap_or_default();
        let thread_id = &request.agent_session_id;
        let resolved = resolve_codex_native_path(
            Some(thread_id),
            Some(path),
            || self.resolve_native_path(Some(thread_id)),
            self.0.logger.as_ref(),
            &signal,
        )
        .await;
        let resolved = resolved.map_err(|error| {
            restore_admission_abort(request.execution.admission.as_deref(), error)
        })?;
        request.execution.assert_open()?;
        let Some(resolved) = resolved else {
            self.0
                .utility
                .request_native_path_discovery_refresh(thread_id);
            return Err(AgentIntegrationError::new(
                Code::TRANSCRIPT_UNAVAILABLE,
                "Codex native transcript could not be resolved",
                true,
                None,
            )
            .into());
        };
        request.native_path = Some(resolved);
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResumeAction {
    Turn,
    Compaction,
}

fn can_reuse_settings(source: &CodexSessionSource, request: &CodexExecutionRequest) -> bool {
    let target = crate::app_server::request_builders::codex_thread_settings_target(
        &request.thread_configuration(),
    );
    !source.settings.is_fenced()
        && !source.settings.has_pending_confirmation()
        && codex_service_tier(request.activation.speed) == CodexServiceTier::Default
        && source.admitted_tier() == CodexServiceTier::Default
        && source.settings.confirmed().service_tier == "default"
        && source.settings.requested_access() == codex_sandbox_settings(target.permission_mode)
        && source.settings.access_matches_current_mode()
        && (source.settings.provider_owns_effort() || target.effort.is_some())
}

fn busy(message: &str) -> AgentIntegrationError {
    AgentIntegrationError::new(Code::SESSION_BUSY, message, true, None)
}

async fn wait_for_admission<T>(
    execution: &CodexExecutionRequest,
    wait: impl Future<Output = T>,
) -> ExecutorResult<T> {
    let admission = execution.admission.as_deref();
    wait_unless_aborted(
        async { Ok::<_, Box<dyn std::error::Error>>(wait.await) },
        admission.map(|admission| admission.signal()),
    )
    .await
    .map_err(|error| restore_admission_abort(admission, error))
}

async fn mark_resume_started(execution: &CodexExecutionRequest) -> ExecutorResult<()> {
    if execution.admission.is_none() {
        return Ok(());
    }
    execution.mark_started().await
}
