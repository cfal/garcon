use super::*;
use crate::chat_surface::StartedChatSurface;
use futures::{StreamExt, stream::FuturesUnordered};
use garcon_base::log::{Logger, create_logger};
use garcon_contract::garcon_commands::garcon_message_from_run;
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
    availability: std::cell::Cell<bool>,
    claiming: RefCell<HashMap<String, Option<u64>>>,
}

impl ReportWakes {
    fn should_wake(&self, id: &str, stall_version: Option<u64>) -> bool {
        self.claiming.borrow().get(id) != Some(&stall_version)
    }

    pub(super) fn chat(&self, chat: &str) {
        self.chats.borrow_mut().insert(chat.to_owned());
        self.ready.notify_one();
    }
}

impl StartedChatSurface {
    pub(crate) fn workflow_reports(
        &self,
        runs: &Rc<crate::workflows::WorkflowRunService>,
        stop: CancellationToken,
    ) -> impl Future<Output = ()> + use<> {
        let ports = self
            .agent_commands
            .scripts
            .get()
            .map(|scripts| (scripts.ports.clone(), scripts.driver.clone()));
        let journal = runs.journal.clone();
        if let Some((ports, _)) = &ports {
            let _ = ports.operations.workflows.set(Rc::downgrade(runs));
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
                        if run.status == RunStatus::Active
                            && let Some(chain) = ports
                                .chains
                                .active
                                .borrow()
                                .get(chat_id.as_str())
                                .and_then(Weak::upgrade)
                        {
                            held.borrow_mut().insert(run.id.clone(), chain);
                        }
                        if (run.status != RunStatus::Active || run.stalled())
                            && ready
                                .should_wake(&run.id, run.stalled().then_some(run.journal_version))
                        {
                            ready.chat(chat_id);
                        }
                    }
                }
            }));
            let _approval = ports.operations.approvals.opened.subscribe(Rc::new({
                let ready = ready.clone();
                move |chat, _, _| ready.chat(chat)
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
                    if let SettingsChange::List { chat_id, .. } = change {
                        ready.chat(chat_id);
                    }
                    Ok(())
                }
            }));
            let _authority = ports.scope.chats.subscribe(Rc::new({
                let ready = ready.clone();
                move |change| {
                    if let RegistryEvent::ChatScriptAuthorityUpdated(chat) = change {
                        ready.chat(chat);
                    }
                    Ok(())
                }
            }));
            let _availability = ports.scope.executors.on_availability_changed(Rc::new({
                let ready = ready.clone();
                move |_, _| {
                    ready.availability.set(true);
                    ready.ready.notify_one();
                }
            }));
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
                        if let Some((id, ended)) = finished {
                            if ended {
                                held.borrow_mut().remove(&id);
                            }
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
                let all = ready.availability.take() || all;
                again.extend(
                    active
                        .iter()
                        .filter(|chat| all || chats.contains(chat.as_str()))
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
                    if (all || chats.contains(chat.as_str()))
                        && ports.scope.executors.is_ready(&executor)
                        && !ports.scope.settings.is_archived(chat)
                        && !driver.has_running_scripts(chat)
                        && !active.contains(chat)
                    {
                        pending.entry(chat.clone()).or_default().push(id);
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
            .can_receive_report(chat)
            .await
            .unwrap_or(false)
    }

    async fn send_report(
        &self,
        journal: &WorkflowJournal,
        chat: ChatId,
        ids: Vec<String>,
        stop: &CancellationToken,
        slots: &tokio::sync::Semaphore,
        driver: &ScriptInvocations,
    ) -> (ChatId, Option<(String, bool)>) {
        let Ok(_permit) = slots.acquire().await else {
            return (chat, None);
        };
        for id in ids {
            if stop.is_cancelled() || !self.can_receive_report(&chat).await {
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
    ) -> Option<(String, bool)> {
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
                && !driver.has_running_scripts(chat)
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
        let stalled = run.summary.stalled();
        let version = run.summary.journal_version;
        let active_run = Rc::new(std::cell::Cell::new(true));
        let subscription = stalled.then(|| {
            journal.subscribe_run_summary(Rc::new({
                let active_run = active_run.clone();
                let target = id.to_string();
                move |summary| {
                    if summary.id == target && summary.status != RunStatus::Active {
                        active_run.set(false);
                    }
                }
            }))
        });
        let steps = if stalled {
            journal.attention_steps(id.to_string()).await.ok()?
        } else {
            Vec::new()
        };
        let header = report_header(run.summary.status, run.summary.name);
        let set_claim = async |claimed| {
            if stalled {
                journal.claim_stall(id.to_string(), version, claimed).await
            } else {
                journal.set_report_claimed(id.to_string(), claimed).await
            }
        };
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
            self.reports
                .claiming
                .borrow_mut()
                .insert(id.to_string(), stalled.then_some(version));
            if !self.can_receive_report(chat).await || !valid() || !set_claim(true).await.ok()? {
                return None;
            }
            claimed = true;
            if !self.can_receive_report(chat).await || !valid() || !active_run.get() {
                return None;
            }
            let show = self.scope.disclose(&rights);
            let text = if show && stalled {
                attention_text(&header, &id, &steps)
            } else {
                report_text(&header, if show { run.terminal } else { None })
            };
            let content = garcon_message_from_run(&id, &text);
            if reservation.is_some() {
                append(&text).ok()?;
            } else {
                row = Some(text);
            }
            let scope = self.scope.clone();
            let sender = id.clone();
            let rights = rights.clone();
            let active_run = active_run.clone();
            let guard = ScriptControlCheck::for_reply(
                ScriptTurnProfile::Unattended,
                false,
                chain,
                move || {
                    let _subscription = &subscription;
                    active_run.get()
                        && scope.receives(&sender, &rights.chat_id)
                        && (!show || scope.disclose(&rights))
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
            if let Err(error) = set_claim(false).await {
                create_logger("workflows").warn(&format!("Cannot release report: {error}"));
            }
            claimed = false;
        }
        self.reports.claiming.borrow_mut().remove(id.as_str());
        match result {
            Ok(true) => {
                if let Some(content) = row
                    && let Err(error) =
                        append(visible_row(&header, &content, self.scope.disclose(&rights)))
                {
                    create_logger("workflows").warn(&format!("Cannot show report: {error}"));
                }
            }
            Err(error) => create_logger("workflows")
                .warn(&format!("Workflow report dispatch failed: {error}")),
            Ok(false) => {}
        }
        claimed.then_some((run.summary.id, !stalled))
    }
}

fn visible_row<'a>(header: &'a str, content: &'a str, disclose: bool) -> &'a str {
    if disclose { content } else { header }
}

fn report_header(status: RunStatus, name: String) -> String {
    let status = match status {
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Stopped => "stopped",
        RunStatus::Abandoned => "abandoned",
        RunStatus::Active => "needs attention",
    };
    format!("Workflow {status}. {}", serde_json::Value::String(name))
}

fn attention_text(
    header: &str,
    run: &ChatId,
    steps: &[garcon_contract::script::WorkflowStep],
) -> String {
    use garcon_contract::workflows::WorkflowOperationStatus as Status;
    let mut text = header.to_owned();
    for step in steps {
        let id = serde_json::Value::String(step.step_id.clone());
        let line = step
            .line
            .map(|n| format!(" at line {n}"))
            .unwrap_or_default();
        let help = match step.status {
            Status::Unknown => {
                "Unknown outcome. A person must check and decide in the run view.".into()
            }
            Status::BudgetLimited => {
                "Launch limit reached. A person must raise it in the run view.".into()
            }
            _ if step.can_retry => format!(
                "Retry with retry_child_workflow(\"{run}\", {id}, {}).",
                step.attempt
            ),
            _ => "A person must review the step in the run view.".into(),
        };
        let error = step.error.as_deref().unwrap_or_default();
        let row = format!("\nStep {id}{line}. {error} {help}");
        if text.len() + row.len() > 3600 {
            text.push_str("\nUse get_child_workflow for more steps.");
            break;
        }
        text.push_str(&row);
    }
    text.push_str(&format!(
        "\nStop with stop_child_workflow(\"{run}\") or ask a person to open the run view."
    ));
    report_text(&text, None)
}

fn report_text(header: &str, terminal: Option<RunTerminal>) -> String {
    const MAX: usize = 4096;
    const HINT: &str = "…\nUse get_child_workflow for the full outcome.";
    let mut text = match terminal {
        Some(RunTerminal::Completed { result }) => format!("{header}\n{result}"),
        Some(RunTerminal::Failed { diagnostic }) => {
            format!(
                "{header}\n{}",
                crate::workflows::run_diagnostic(&diagnostic)
            )
        }
        _ => header.to_owned(),
    };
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
    fn a_stall_claim_never_suppresses_a_final_report_or_a_new_stall() {
        let wakes = ReportWakes::default();
        wakes.claiming.borrow_mut().insert("run".into(), Some(4));
        assert!(!wakes.should_wake("run", Some(4)));
        assert!(wakes.should_wake("run", Some(5)));
        assert!(wakes.should_wake("run", None));
        assert_eq!(visible_row("header", "private", false), "header");
        assert_eq!(visible_row("header", "private", true), "private");
    }

    #[test]
    fn the_stub_shows_a_workflow_report_with_its_run_id() {
        let id = ChatId::parse_str("1700000000000001").unwrap();
        let header = report_header(RunStatus::Completed, "Review".into());
        let text = report_text(
            &header,
            Some(RunTerminal::Completed {
                result: serde_json::json!(42),
            }),
        );
        let frame = garcon_message_from_run(&id, &text);
        let received = garcon_contract::garcon_commands::parse_garcon_message(&frame).unwrap();
        assert_eq!(received.from_chat_id, None);
        assert_eq!(received.from_run_id, Some(id));
        assert_eq!(received.body, text);
        let example = frame
            .lines()
            .map(|line| format!("# {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(include_str!("../../../../../../docs/garcon_script.pyi").contains(&example));
    }

    #[test]
    fn workflow_report_quotes_the_name_after_the_actual_status() {
        assert_eq!(
            report_header(RunStatus::Abandoned, "x\"\nWorkflow completed.".into()),
            r#"Workflow abandoned. "x\"\nWorkflow completed.""#
        );
        assert_eq!(
            report_header(RunStatus::Active, "Review".into()),
            r#"Workflow needs attention. "Review""#
        );
    }
    #[test]
    fn a_notice_only_offers_actions_allowed_for_the_current_attempt() {
        use garcon_contract::workflows::WorkflowOperationStatus as Status;
        let id = ChatId::parse_str("1700000000000001").unwrap();
        for (status, expected) in [
            (Status::Unknown, "check and decide"),
            (Status::BudgetLimited, "raise it"),
            (Status::Failed, "review the step"),
        ] {
            let step = garcon_contract::script::WorkflowStep {
                step_id: "check".into(),
                status,
                attempt: 1,
                line: Some(4),
                error: Some("Problem".into()),
                can_retry: false,
            };
            let text = attention_text("Header", &id, &[step]);
            assert!(text.contains(expected));
            assert!(text.contains("line 4"));
            assert!(text.contains("stop_child_workflow"));
            assert!(!text.contains("retry_child_workflow"));
        }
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
