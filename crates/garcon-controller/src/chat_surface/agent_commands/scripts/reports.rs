use super::*;
use crate::chat_surface::StartedChatSurface;
use garcon_base::log::{Logger, create_logger};
use garcon_contract::{
    chat_id::ChatId, transcript_notice_details::TranscriptNoticeDetail,
    workflows::WorkflowRunOrigin,
};
use garcon_stores::workflows::{
    records::{RunDetail, RunStatus, RunTerminal, WorkflowChatRights},
    service::WorkflowJournal,
};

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
            .map(|scripts| scripts.ports.clone());
        if let (Some(ports), Some(runs)) = (&ports, runs) {
            let _ = ports.operations.workflows.set(runs);
        }
        async move {
            let Some(ports) = ports else { return };
            let ready = Rc::new(tokio::sync::Notify::new());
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
                        } else {
                            ready.notify_one();
                        }
                    }
                }
            }));
            while !stop.is_cancelled() {
                match journal.claim_report().await {
                    Ok(Some(id)) => {
                        let _chain = held.borrow_mut().remove(&id);
                        match journal.run(id).await {
                            Ok(Some(run)) => ports.send_report(run, &stop).await,
                            Ok(None) => {}
                            Err(error) => create_logger("workflows")
                                .warn(&format!("Cannot load claimed report: {error}")),
                        }
                    }
                    result => {
                        if let Err(error) = result {
                            create_logger("workflows")
                                .warn(&format!("Cannot claim workflow report: {error}"));
                            tokio::select! { _=stop.cancelled()=>break, _=tokio::time::sleep(std::time::Duration::from_secs(5))=>continue }
                        }
                        tokio::select! { _=stop.cancelled()=>break, _=ready.notified()=>{} }
                    }
                }
            }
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
    async fn send_report(&self, run: RunDetail, stop: &CancellationToken) {
        let (Ok(id), Some(rights)) = (ChatId::parse_str(&run.summary.id), run.snapshot.chat_rights)
        else {
            return;
        };
        let chat = rights.chat_id.clone();
        if !self.scope.receives(&id, &chat) {
            return;
        }
        let store = &self.scope.store;
        let Ok(key) = store.capture_chat_key(&chat) else {
            return;
        };
        let Ok(Some(pin)) = store.probe_existing_pinned(&key).await else {
            return;
        };
        let Ok(Some(view)) = store.current_view_for_pin(&key, &pin) else {
            return;
        };
        let Some(chain) = self.chains.acquire(&chat) else {
            return;
        };
        let status = match run.summary.status {
            RunStatus::Completed => "completed",
            RunStatus::Failed => "failed",
            RunStatus::Stopped => "stopped",
            RunStatus::Abandoned => "abandoned",
            _ => return,
        };
        let header = format!("Workflow {} ({id}) {status}.", run.summary.name);
        let body = report_text(&header, run.terminal);
        let scope = self.scope.clone();
        let guard = ScriptControlCheck::for_reply(ScriptTurnProfile::Unattended, false, chain, {
            let scope = scope.clone();
            let id = id.clone();
            let chat = chat.clone();
            move || scope.receives(&id, &chat)
        })
        .with_reply_refresh({
            let header = header.clone();
            move || {
                let show = scope.disclose(&rights);
                let scope = scope.clone();
                let rights = rights.clone();
                Some((
                    if show { body.clone() } else { header.clone() },
                    Rc::new(move || !show || scope.disclose(&rights)),
                ))
            }
        });
        let input = ServerControlInput {
            content: header.clone(),
            transcript_view_id: view.view_id.to_string(),
            created_at: run.summary.updated_at,
            receipt: Some(garcon_execution::control_state::StoredControlReceipt {
                title: "Workflow report".into(),
                content: header,
                detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
                    from_chat_id: None,
                    from_run_id: Some(id),
                    presentation: None,
                }),
            }),
        };
        let reason = || LockAborted.into();
        let signal = ControlInputSignal {
            token: stop,
            reason: &reason,
        };
        let turn = self.ledger.active_run_id(&chat).unwrap_or_default();
        if self
            .coordinator
            .deliver_script_control_input(&chat, &turn, input, guard, signal)
            .await
            .is_err()
        {
            create_logger("workflows").warn("Workflow report delivery failed.");
        }
    }
}

fn report_text(header: &str, terminal: Option<RunTerminal>) -> String {
    const MAX: usize = 4096;
    const HINT: &str = "…\nUse get_child_workflow for the full outcome.";
    let mut text = match terminal {
        Some(RunTerminal::Completed { result }) => format!("{header}\n{result}"),
        Some(RunTerminal::Failed { diagnostic }) => format!("{header}\n{}", diagnostic.message),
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
