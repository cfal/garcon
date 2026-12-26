use super::policy::{Call, Decision};
use super::*;
use garcon_agents_common::execution::runtime_events::RuntimePermissionResponse;
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_interface::producer::{
    AgentProviderPermissionLifecycle as Lifecycle, AgentRequestedPermission,
    AgentTerminalPermission,
};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Weak;
use tempfile::TempDir;

pub(super) const MAX_DIALOGS: usize = 16;
const SOURCE: &str = include_str!("../permissions.mjs");
pub(super) const MARK: &str = "GARCON_PI_PERMISSION_MARK";

pub(super) struct ExtensionDirectory(Option<TempDir>);
impl Drop for ExtensionDirectory {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            tokio::task::spawn_blocking(move || drop(dir));
        }
    }
}

pub(super) async fn install() -> ExecutorResult<(ExtensionDirectory, PathBuf)> {
    Ok(tokio::task::spawn_blocking(|| -> std::io::Result<_> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let directory = builder.prefix("garcon-pi-").tempdir()?;
        let mut hash = DefaultHasher::new();
        SOURCE.hash(&mut hash);
        let path = directory
            .path()
            .join(format!("garcon-permissions-{:016x}.mjs", hash.finish()));
        let mut file = tempfile::NamedTempFile::new_in(directory.path())?;
        std::io::Write::write_all(&mut file, SOURCE.as_bytes())?;
        file.persist(&path)?;
        Ok((ExtensionDirectory(Some(directory)), path))
    })
    .await??)
}

impl PiRpcRuntime {
    pub(super) fn extension_event(&self, session: &Session, event: &Value) -> ExecutorResult<()> {
        let method = event["method"].as_str().unwrap_or_default();
        if method == "setStatus" && event["statusKey"] == session.borrow().mark {
            self.extension_status(session, event["statusText"] == "ready");
            return Ok(());
        }
        if !matches!(method, "confirm" | "input" | "editor" | "select") {
            return Ok(());
        }
        let Some(id) = event["id"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let current = session.borrow();
        let Some(client) = current.client.clone() else {
            return Ok(());
        };
        if current.state == SessionState::Starting {
            client.dispose("A Pi extension requested a dialog during startup. Disable that extension before starting Pi.");
            return Ok(());
        }
        let Some(turn) = current.turn.clone() else {
            self.send_dialog(session, id, false);
            return Ok(());
        };
        if turn.borrow().dialogs.contains_key(id) {
            return Ok(());
        }
        if method != "confirm" || event["title"] != current.mark {
            self.send_dialog(session, id, false);
            drop(current);
            if turn.borrow_mut().notices.insert(method.to_owned()) {
                self.notice(
                    session,
                    &turn,
                    format!("Cancelled an unsupported Pi extension dialog ({method})."),
                );
            }
            return Ok(());
        }
        let Some(call) = event["message"]
            .as_str()
            .filter(|s| s.len() <= 1048576)
            .and_then(|s| garcon_js::json::from_str::<Call>(s).ok())
            .filter(Call::valid)
        else {
            self.send_dialog(session, id, false);
            return Ok(());
        };
        if !current.ready || turn.borrow().stop_requested {
            self.send_dialog(session, id, false);
            return Ok(());
        }
        let project = current.project.clone();
        let runtime = self.clone();
        let session = session.clone();
        let id = id.to_owned();
        turn.borrow_mut().dialogs.insert(id.clone(), None);
        let revision = current.revision;
        let timestamp = to_iso_string(self.now())?;
        tokio::task::spawn_local(async move {
            let decision = loop {
                let mode = session.borrow().mode;
                let decision = call.decide(mode, project.clone(), &runtime.0.config).await;
                let current = session.borrow();
                if current.state == SessionState::Retiring
                    || current.revision != revision
                    || !turn.borrow().dialogs.contains_key(&id)
                {
                    return;
                }
                if current.mode == mode {
                    break decision;
                }
            };
            let decision = if decision == Decision::Ask
                && turn.borrow().dialogs.values().flatten().count() >= MAX_DIALOGS
            {
                Decision::Deny(
                    "Pi denied this call because 16 approvals are already pending. Resolve an open request before trying again.",
                )
            } else {
                decision
            };
            match decision {
                Decision::Ask => {
                    runtime.request_permission(&session, &turn, id, call, &timestamp);
                }
                other => {
                    turn.borrow_mut().dialogs.remove(&id);
                    if let Decision::Deny(reason) = other {
                        runtime.notice(&session, &turn, reason.to_owned());
                    }
                    runtime.send_dialog(&session, &id, other == Decision::Allow);
                }
            }
        });
        Ok(())
    }

    fn send_dialog(
        &self,
        session: &Session,
        id: &str,
        allow: bool,
    ) -> tokio::task::JoinHandle<ExecutorResult<()>> {
        let receipt = session
            .borrow()
            .client
            .as_ref()
            .ok_or_else(|| PiRpcTransportError::new("Pi process has ended", false).into())
            .and_then(|client| client.answer_dialog(id, allow));
        let runtime = self.clone();
        let session = session.clone();
        tokio::task::spawn_local(async move {
            let result = match receipt {
                Ok(delivery) => delivery.await,
                Err(error) => Err(error),
            };
            if let Err(error) = &result
                && session.borrow().state != SessionState::Retiring
            {
                runtime.retire_in_background(
                    &session,
                    "Pi dialog response failed",
                    PiRetireOptions {
                        turn_outcome: Some(Completion::Failed),
                        failure_message: Some(format!(
                            "Pi could not deliver a dialog response. {error}"
                        )),
                    },
                );
            }
            result
        })
    }

    fn extension_status(&self, session: &Session, ready: bool) {
        let revision = {
            let mut current = session.borrow_mut();
            if current.ready == ready {
                return;
            }
            current.ready = ready;
            current.revision += 1;
            current.revision
        };
        if !ready {
            if let Some(turn) = session.borrow().turn.clone() {
                self.cancel_dialogs(session, &turn);
            }
            let runtime = self.clone();
            let session = Rc::downgrade(session);
            tokio::task::spawn_local(async move {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                if let Some(session) = session.upgrade()
                    && session.borrow().revision == revision
                    && session.borrow().state != SessionState::Retiring
                {
                    runtime.retire_in_background(
                        &session,
                        "Pi permission extension did not reload",
                        PiRetireOptions {
                            turn_outcome: Some(Completion::Failed),
                            failure_message: Some("Pi permission extension did not reload".into()),
                        },
                    );
                }
            });
        }
    }

    fn request_permission(
        &self,
        session: &Session,
        turn: &Turn,
        id: String,
        call: Call,
        timestamp: &str,
    ) {
        let occurrence = uuid::Uuid::new_v4().to_string();
        let input = call.input.map(Opaque::from_value);
        let tool = crate::tool_use_converter::permission_tool(
            timestamp,
            &call.call_id,
            &call.name,
            call.builtin,
            input.as_ref(),
        );
        let mut notes = Vec::new();
        if let Some(id) = call.parent_call_id {
            notes.push(format!("Called by Pi tool call {id}."));
        }
        if call.cut {
            notes.push(
                "Pi truncated the displayed tool input. Review the call before allowing it."
                    .to_owned(),
            );
        }
        let reason = (!notes.is_empty()).then(|| notes.join(" "));
        turn.borrow_mut()
            .dialogs
            .insert(id.clone(), Some(occurrence.clone()));
        let response = Response {
            runtime: Rc::downgrade(&self.0),
            occurrence: occurrence.clone(),
            id,
            session: Rc::downgrade(session),
            turn: Rc::downgrade(turn),
        };
        let run_id = turn.borrow().operation.run_id.clone();
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::Permission {
                run_id,
                lifecycle: Lifecycle::Requested(AgentRequestedPermission::Requested {
                    permission_occurrence_id: occurrence,
                    requested_tool: Box::new(tool),
                    options: Vec::new(),
                    reason,
                }),
                decision: Some(Rc::new(response)),
            },
        );
    }

    fn notice(&self, session: &Session, turn: &Turn, content: String) {
        let run_id = turn.borrow().operation.run_id.clone();
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::Notice {
                run_id,
                title: None,
                content,
            },
        );
    }

    pub(super) fn cancel_dialogs(&self, session: &Session, turn: &Turn) {
        let dialogs = std::mem::take(&mut turn.borrow_mut().dialogs);
        let run_id = turn.borrow().operation.run_id.clone();
        for (id, occurrence) in dialogs {
            if session.borrow().state != SessionState::Retiring {
                self.send_dialog(session, &id, false);
            }
            if let Some(permission_occurrence_id) = occurrence {
                self.publish(
                    session,
                    turn,
                    AgentRuntimeEvent::Permission {
                        run_id: run_id.clone(),
                        lifecycle: Lifecycle::Terminal(AgentTerminalPermission::Cancelled {
                            permission_occurrence_id,
                            reason: None,
                        }),
                        decision: None,
                    },
                );
            }
        }
    }
}

struct Response {
    runtime: Weak<Runtime>,
    occurrence: String,
    id: String,
    turn: Weak<RefCell<PiActiveTurn>>,
    session: Weak<RefCell<PiRpcSession>>,
}
#[async_trait(?Send)]
impl RuntimePermissionResponse for Response {
    fn permission_occurrence_id(&self) -> &str {
        &self.occurrence
    }
    async fn respond(&self, decision: PermissionDecisionPayload) -> ExecutorResult<()> {
        const STALE: &str = "Pi permission occurrence is no longer pending";
        let session = self.session.upgrade().ok_or(STALE)?;
        let turn = self.turn.upgrade().ok_or(STALE)?;
        let runtime = PiRpcRuntime(self.runtime.upgrade().ok_or(STALE)?);
        {
            let current = session.borrow();
            if !current.ready
                || current.state == SessionState::Retiring
                || !current
                    .turn
                    .as_ref()
                    .is_some_and(|active| Rc::ptr_eq(active, &turn))
                || turn.borrow().dialogs.get(&self.id).and_then(Option::as_ref)
                    != Some(&self.occurrence)
            {
                return Err(STALE.into());
            }
        }
        turn.borrow_mut().dialogs.remove(&self.id);
        runtime
            .send_dialog(&session, &self.id, decision.allow)
            .await?
    }
}
