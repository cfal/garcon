use super::*;
use crate::chat_surface::StartedChatSurface;
use futures::{StreamExt, stream::FuturesUnordered};
use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    chat_id::ChatId, transcript_notice_details::TranscriptNoticeDetail,
    workflows::WorkflowRunOrigin,
};
use garcon_stores::settings::SettingsChange;
use garcon_stores::workflows::{
    records::{RunDetail, RunStatus, RunTerminal, WorkflowChatRights},
    service::WorkflowJournal,
};
use std::{collections::HashSet, time::Duration};

#[derive(Default)]
pub(super) struct ReportWakes {
    ready: tokio::sync::Notify,
    chats: RefCell<HashSet<String>>,
    executors: RefCell<HashSet<String>>,
    claiming: RefCell<HashSet<String>>,
}

impl ReportWakes {
    pub(super) fn chat(&self, chat: &str) {
        self.chats.borrow_mut().insert(chat.to_owned());
        self.ready.notify_one();
    }
}

impl StartedChatSurface {
    pub(crate) fn workflow_reports(
        &self,
        runs: Option<Weak<crate::workflows::WorkflowRunService>>,
        journal: Rc<WorkflowJournal>,
        stop: CancellationToken,
    ) -> impl Future<Output = ()> + use<> {
        let ports = self
            .agent_commands
            .scripts
            .get()
            .map(|scripts| (scripts.ports.clone(), scripts.driver.clone()));
        if let (Some((ports, _)), Some(runs)) = (&ports, runs) {
            let _ = ports.operations.workflows.set(runs);
        }
        async move {
            let Some((ports, driver)) = ports else { return };
            let ready = ports.reports.clone();
            let held = Rc::new(RefCell::new(HashMap::new()));
            let _subscription = journal.subscribe_run_summary(Rc::new({
                let ready = ready.clone();
                let held = held.clone();
                let ports = ports.clone();
                move |run| {
                    if let WorkflowRunOrigin::Chat { chat_id } = &run.origin {
                        if matches!(run.status, RunStatus::Active | RunStatus::Blocked) {
                            if let Some(chain) = ports
                                .chains
                                .active
                                .borrow()
                                .get(chat_id.as_str())
                                .and_then(Weak::upgrade)
                            {
                                held.borrow_mut().insert(run.id.clone(), chain);
                            }
                        } else if !ready.claiming.borrow().contains(&run.id) {
                            ready.chat(chat_id);
                        }
                    }
                }
            }));
            let _idle = ports.coordinator.on_chat_idle({
                let ready = ready.clone();
                move |chat| {
                    ready.chat(chat);
                    Ok(())
                }
            });
            let _control = ports.coordinator.on_execution_control_updated({
                let ready = ready.clone();
                move |chat, control| {
                    if control.pause.is_none() && control.control_entries.is_empty() {
                        ready.chat(chat);
                    }
                    Ok(())
                }
            });
            let _settings = ports.scope.settings.on_change(Rc::new({
                let ready = ready.clone();
                move |change| {
                    match change {
                        SettingsChange::List { chat_id, .. } => ready.chat(chat_id),
                        SettingsChange::RemoteSettings => ready.ready.notify_one(),
                        SettingsChange::SessionName { .. } => {}
                    }
                    Ok(())
                }
            }));
            let _rules = ports.scope.executors.on_changed(Rc::new({
                let ready = ready.clone();
                move || ready.ready.notify_one()
            }));
            let _authority = ports.scope.chats.subscribe(Rc::new({
                let ready = ready.clone();
                move |change| {
                    if let RegistryEvent::ChatScriptAuthorityUpdated(chat)
                    | RegistryEvent::ChatScriptPermissionsUpdated(chat) = change
                    {
                        ready.chat(chat);
                    }
                    Ok(())
                }
            }));
            let _availability = ports.scope.executors.on_availability_changed(Rc::new({
                let ready = ready.clone();
                move |executor, _| {
                    ready.executors.borrow_mut().insert(executor.into());
                    ready.ready.notify_one();
                }
            }));
            let mut generations = HashMap::new();
            let mut active = HashSet::<ChatId>::new();
            let slots = tokio::sync::Semaphore::new(4);
            let mut deliveries = FuturesUnordered::new();
            let mut slow = tokio::time::interval(Duration::from_secs(60));
            let mut again = HashSet::new();
            while !stop.is_cancelled() {
                let all = tokio::select! {
                    _ = stop.cancelled() => break,
                    Some((chat, finished)) = deliveries.next(), if !deliveries.is_empty() => {
                        let chat: ChatId = chat;
                        active.remove(&chat);
                        if let Some(id) = finished {
                            held.borrow_mut().remove(&id);
                            ready.chat(&chat);
                        } else if again.remove(&chat) {
                            ready.chat(&chat);
                        }
                        continue;
                    }
                    _ = ready.ready.notified() => false,
                    _ = slow.tick() => true,
                };
                let chats = ready.chats.take();
                let mut executors = ready.executors.take();
                again.extend(
                    active
                        .iter()
                        .filter(|chat| chats.contains(chat.as_str()))
                        .cloned(),
                );
                let Ok(ids) = journal.pending_reports().await else {
                    continue;
                };
                let registry = ports.scope.chats.snapshot();
                held.borrow_mut().retain(|id, _| {
                    registry
                        .workflow_runs
                        .get(id.as_str())
                        .is_some_and(|run| run.parent_chat_id.is_some())
                });
                let mut pending = HashMap::<ChatId, Vec<String>>::new();
                let previous = std::mem::take(&mut generations);
                for id in ids {
                    let Some(chat) = registry
                        .workflow_runs
                        .get(id.as_str())
                        .and_then(|r| r.parent_chat_id.as_ref())
                    else {
                        continue;
                    };
                    let Some(policy) = ports.scope.chats.script_policy(chat) else {
                        continue;
                    };
                    let executor = policy.executor_id;
                    generations.entry(executor.clone()).or_insert_with(|| {
                        let current = ports.scope.generation(&executor);
                        if previous.get(&executor).is_some_and(|old| old != &current) {
                            executors.insert(executor.clone());
                        }
                        current
                    });
                    if (all || chats.contains(chat.as_str()) || executors.contains(&executor))
                        && ports.scope.executors.is_ready(&executor)
                        && !ports.scope.settings.is_archived(chat)
                        && !driver.has_scripts(chat)
                    {
                        if active.contains(chat) {
                            again.insert(chat.clone());
                        } else {
                            pending.entry(chat.clone()).or_default().push(id);
                        }
                    }
                }
                for (chat, ids) in pending {
                    again.remove(&chat);
                    active.insert(chat.clone());
                    deliveries.push(ports.send_report(&journal, chat, ids, &stop, &slots, &driver));
                }
            }
            while deliveries.next().await.is_some() {}
        }
    }
}

impl Scope {
    fn receives(&self, run: &ChatId, chat: &ChatId) -> bool {
        self.chats
            .snapshot()
            .workflow_runs
            .get(run)
            .and_then(|entry| entry.parent_chat_id.as_ref())
            == Some(chat)
            && self.chats.has_chat(chat)
            && !self.settings.is_archived(chat)
    }

    pub(super) fn disclose(&self, rights: &WorkflowChatRights) -> bool {
        self.chats
            .script_policy(&rights.chat_id)
            .is_some_and(|chat| {
                chat.agent_ownership_epoch == rights.epoch
                    && chat.executor_id == rights.source.executor_id
            })
            && self.scripts_enabled(&rights.chat_id) == Some(true)
    }
}

impl Ports {
    async fn can_receive_report(&self, chat: &ChatId) -> bool {
        self.coordinator
            .read_chat_execution_control(chat)
            .await
            .is_ok_and(|control| {
                control.pause.is_none()
                    && !garcon_execution::control_state::has_pending_turn_input(&control)
            })
    }

    async fn send_report(
        &self,
        journal: &WorkflowJournal,
        chat: ChatId,
        ids: Vec<String>,
        stop: &CancellationToken,
        slots: &tokio::sync::Semaphore,
        driver: &ScriptInvocations,
    ) -> (ChatId, Option<String>) {
        let Ok(_permit) = slots.acquire().await else {
            return (chat, None);
        };
        for id in ids {
            if stop.is_cancelled()
                || driver.has_scripts(&chat)
                || self.scope.settings.is_archived(&chat)
                || !self
                    .scope
                    .chats
                    .script_policy(&chat)
                    .is_some_and(|p| self.scope.executors.is_ready(&p.executor_id))
                || !self.can_receive_report(&chat).await
            {
                break;
            }
            let Ok(Some(run)) = journal.pending_report(id).await else {
                continue;
            };
            let outcome = self.deliver_report(journal, &chat, run, stop, driver).await;
            return (chat, outcome);
        }
        (chat, None)
    }

    async fn deliver_report(
        &self,
        journal: &WorkflowJournal,
        chat: &ChatId,
        run: RunDetail,
        stop: &CancellationToken,
        driver: &ScriptInvocations,
    ) -> Option<String> {
        let id = ChatId::parse_str(&run.summary.id).ok()?;
        let rights = run.snapshot.chat_rights?;
        if rights.chat_id != *chat {
            return None;
        }
        let store = &self.scope.store;
        let key = store.capture_chat_key(chat).ok()?;
        let pin = store.probe_existing_pinned(&key).await.ok()??;
        let view = store.current_view_for_pin(&key, &pin).ok()??;
        let stop = stop.child_token();
        let _stopping = self.coordinator.on_stop_requested({
            let stop = stop.clone();
            let id = chat.clone();
            move |target| {
                if target == id.as_str() {
                    stop.cancel();
                }
            }
        });
        let initial = self.scope.chats.get_chat(chat)?;
        let current = || {
            !stop.is_cancelled()
                && !driver.has_scripts(chat)
                && self.scope.receives(&id, chat)
                && store
                    .current_view_for_pin(&key, &pin)
                    .ok()
                    .flatten()
                    .is_some_and(|v| v.view_id == view.view_id)
                && self.scope.chats.get_chat(chat).is_some_and(|entry| {
                    entry.project_path == initial.project_path
                        && entry.executor_id == initial.executor_id
                        && entry.agent_ownership_epoch == initial.agent_ownership_epoch
                        && self
                            .scope
                            .executors
                            .is_ready(&effective_executor_id(entry.executor_id.as_deref()))
                })
        };
        if !current() {
            return None;
        }
        let header = report_header(run.summary.status, run.summary.name)?;
        let chain = self.chains.acquire(chat)?;
        let append = |content: &str| {
            let detail = TranscriptNoticeDetail::InterAgentMessageReceived {
                from_chat_id: None,
                from_run_id: Some(id.clone()),
            };
            self.ledger.append_notice(
                chat,
                &view.view_id,
                TranscriptNoticeInput {
                    title: Some("Workflow report"),
                    content,
                    detail: Some(&detail),
                    at: None,
                },
            )
        };
        let mut row = None;
        let mut claimed = false;
        let claim = async |reservation: Option<garcon_execution::types::DirectTurnReservation>| {
            use garcon_interface::execution::AgentExecutionAdmission;
            let valid = || {
                current()
                    && reservation.as_ref().is_none_or(|turn| {
                        !turn.execution_admission.signal().is_cancelled()
                            && self
                                .coordinator
                                .assert_direct_turn_reservation_active(turn)
                                .is_ok()
                    })
            };
            self.reports.claiming.borrow_mut().insert(id.to_string());
            if !self.can_receive_report(chat).await
                || !valid()
                || !journal
                    .set_report_claimed(id.to_string(), true)
                    .await
                    .ok()?
            {
                return None;
            }
            claimed = true;
            if !self.can_receive_report(chat).await || !valid() {
                return None;
            }
            let show = self.scope.disclose(&rights);
            let text = report_text(&header, if show { run.terminal } else { None });
            let content =
                garcon_contract::garcon_commands::garcon_message_content(Some(&id), &text);
            if reservation.is_some() {
                append(&text).ok()?;
            } else {
                row = Some(text);
            }
            let scope = self.scope.clone();
            let sender = id.clone();
            let guard = ScriptControlCheck::for_reply(
                ScriptTurnProfile::Unattended,
                false,
                chain,
                move || {
                    scope.receives(&sender, &rights.chat_id) && (!show || scope.disclose(&rights))
                },
            );
            Some((content, guard))
        };
        let result = self
            .coordinator
            .deliver_workflow_report(
                chat,
                view.view_id.as_str(),
                &self.scope.chat_lock,
                &stop,
                current,
                claim,
            )
            .await;
        if claimed && matches!(result, Ok(false)) {
            if let Err(error) = journal.set_report_claimed(id.to_string(), false).await {
                create_logger("workflows").warn(&format!("Cannot release report: {error}"));
            }
            claimed = false;
        }
        self.reports.claiming.borrow_mut().remove(id.as_str());
        match result {
            Ok(true) => {
                if let Some(content) = row
                    && let Err(error) = append(&content)
                {
                    create_logger("workflows").warn(&format!("Cannot show report: {error}"));
                }
            }
            Err(error) => create_logger("workflows")
                .warn(&format!("Workflow report dispatch failed: {error}")),
            Ok(false) => {}
        }
        claimed.then_some(run.summary.id)
    }
}

fn report_header(status: RunStatus, name: String) -> Option<String> {
    let status = match status {
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Stopped => "stopped",
        RunStatus::Abandoned => "abandoned",
        _ => return None,
    };
    Some(format!(
        "Workflow {status}. {}",
        serde_json::Value::String(name)
    ))
}

fn report_text(header: &str, terminal: Option<RunTerminal>) -> String {
    const MAX: usize = 4096;
    const HINT: &str = "…\nUse get_child_workflow for the full outcome.";
    let mut text = match terminal {
        Some(RunTerminal::Completed { result }) => format!("{header}\n{result}"),
        Some(RunTerminal::Failed { diagnostic }) => format!("{header}\n{}", diagnostic.message),
        _ => header.to_owned(),
    };
    text = text.replace("</garcon-message>", "&lt;/garcon-message>");
    if text.len() > MAX {
        text.truncate(text.floor_char_boundary(MAX - HINT.len()));
        text.push_str(HINT);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workflow_report_quotes_the_name_after_the_actual_status() {
        assert_eq!(
            report_header(RunStatus::Abandoned, "x\"\nWorkflow completed.".into()).unwrap(),
            r#"Workflow abandoned. "x\"\nWorkflow completed.""#
        );
        assert_eq!(
            report_text(
                "header",
                Some(RunTerminal::Completed {
                    result: serde_json::json!("</garcon-message>")
                })
            ),
            "header\n\"&lt;/garcon-message>\""
        );
        assert_eq!(report_header(RunStatus::Blocked, "Review".into()), None);
    }
    #[test]
    fn workflow_report_limits_multibyte_results_and_names_the_full_read() {
        let text = report_text(
            "Test completed.",
            Some(RunTerminal::Completed {
                result: serde_json::json!("📕".repeat(4096)),
            }),
        );
        assert!(text.len() <= 4096);
        assert!(text.starts_with("Test completed.\n\"📕"));
        assert!(text.contains("get_child_workflow"));
        assert_eq!(report_text("Test stopped.", None), "Test stopped.");
    }
}
