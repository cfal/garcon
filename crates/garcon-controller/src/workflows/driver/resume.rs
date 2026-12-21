use super::super::launch::{resume_bypass_allowed, resume_settings};
use super::{
    WorkflowDriver,
    attempt::{LiveAttempt, drain_deadline},
    observe::{Watched, failed, unknown},
    pass::{Candidate, RunContext},
    workspace::ResumeRequest,
};
use garcon_base::interactive_deadline::interactive_deadline;
use garcon_contract::{
    chat_id::ChatId,
    workflows::{WorkflowData, WorkflowDelivery, WorkflowSettings, WorkflowTurnKind},
};
use garcon_execution::{
    managed_operation::{ManagedDispatchError, ManagedTurnKey},
    workflow_control::{WorkflowControlFence, WorkflowControlIdentity},
};
use garcon_stores::workflows::records::{AttemptRecord, AttemptRef, AttemptReservation};
use serde_json::Value;
use std::rc::Rc;

#[cfg(test)]
mod tests;

fn resume_prompt(data: &WorkflowData) -> Option<String> {
    let mut prompt = data.get("prompt")?.as_str()?.to_owned();
    super::command::append_workflow_input(&mut prompt, data);
    Some(prompt)
}

fn retry_allowed(original: &WorkflowSettings, current: &WorkflowSettings) -> bool {
    let mut ceiling = original.clone();
    if let (Some(limit), Some(request)) =
        (&original.script_permissions, &current.script_permissions)
    {
        let requested = request.intersect(request);
        if limit.intersect(&requested) != requested {
            return false;
        }
        ceiling.script_permissions = Some(request.clone());
    }
    &ceiling == current
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ResumePolicy {
    idle_only: bool,
    provider_revision: Option<i64>,
}

impl ResumePolicy {
    fn accepts_resolution(&self, original: &WorkflowSettings, resolved: &WorkflowSettings) -> bool {
        let mut expected = original.clone();
        expected.provider_revision = self.provider_revision.or(resolved.provider_revision);
        &expected == resolved
    }
}

fn retry_policy(
    attempt: &AttemptRef,
    settings: &WorkflowSettings,
    history: &[AttemptRecord],
) -> Option<ResumePolicy> {
    let (claimed, prior) = history.split_last()?;
    if claimed.number != attempt.number
        || history.len() != attempt.number as usize
        || claimed.reservation.as_ref() != Some(&attempt.reservation)
    {
        return None;
    }
    let mut policy = ResumePolicy::default();
    let mut original = None;
    for previous in prior {
        let reservation = previous.reservation.as_ref()?;
        if reservation.chat_id != attempt.reservation.chat_id
            || reservation.executor_id != attempt.reservation.executor_id
        {
            return None;
        }
        if let Some(saved) = &previous.resolved_settings {
            original.get_or_insert(saved);
            policy.provider_revision = policy.provider_revision.or(saved.provider_revision);
        }
        if let Some(receipt) = &previous.receipt {
            if previous.resolved_settings.is_none()
                || receipt.delivery != WorkflowDelivery::Started
                || Some(&receipt.chat_id) != attempt.reservation.chat_id.as_ref()
            {
                return None;
            }
            policy.idle_only = true;
        }
    }
    if let Some(saved) = original {
        let mut captured = settings.clone();
        captured.provider_revision = saved.provider_revision;
        if !retry_allowed(saved, &captured) {
            return None;
        }
    }
    Some(policy)
}

impl WorkflowDriver {
    async fn resume_policy(
        &self,
        attempt: &AttemptRef,
        settings: &WorkflowSettings,
    ) -> Option<ResumePolicy> {
        if attempt.number == 1 {
            return Some(ResumePolicy::default());
        }
        let operation = self
            .deps
            .journal
            .operation(attempt.run_id.clone(), attempt.operation_id.clone())
            .await
            .ok()??;
        retry_policy(attempt, settings, &operation.attempts)
    }

    pub(super) async fn resume_turn(
        &self,
        run: Rc<RunContext>,
        candidate: Candidate,
        live: &Rc<LiveAttempt>,
    ) {
        let data = &candidate.data;
        let Some(chat_id) = data
            .get("chat_id")
            .and_then(Value::as_str)
            .and_then(|id| ChatId::parse_str(id).ok())
        else {
            self.block(
                &run.run_id,
                run.version,
                super::blocked("The resume target is invalid."),
            )
            .await;
            return;
        };
        let chat = self.deps.workspace.resume_chat(&chat_id);
        let executor = chat
            .as_ref()
            .and_then(|c| resume_settings(c).executor_id)
            .unwrap_or_else(|| "unavailable".into());
        let new = &self.deps.new_id;
        let turn_id = new();
        let Some(attempt) = self
            .claim(
                &run.run_id,
                &candidate.operation_id,
                AttemptReservation {
                    chat_id: Some(chat_id.to_string()),
                    executor_id: executor.clone(),
                    request_id: new(),
                    turn_id: turn_id.clone(),
                    client_message_id: new(),
                },
            )
            .await
        else {
            return;
        };
        live.number.set(Some(attempt.number));
        let mut watched = Watched {
            run_id: run.run_id.clone(),
            operation_id: candidate.operation_id,
            number: attempt.number,
            executor_id: executor,
            kind: candidate.kind,
            turn: ManagedTurnKey {
                chat_id: chat_id.clone(),
                turn_id: turn_id.clone(),
            },
            intake: None,
            live: live.clone(),
            script_executor: None,
        };
        let reject = |reason: &str| self.settle(&watched, failed(reason));
        if !crate::workflows::preview::approved_controller_actions(run.snapshot.snapshot_version)
            .is_some_and(|approved| {
                approved.scope == garcon_contract::workflows::WorkflowControllerScope::Workspace
                    && approved.capabilities.contains(
                        &garcon_contract::workflows::WorkflowControllerCapability::ResumeAgent,
                    )
            })
        {
            reject("The preview does not authorize resuming chats.").await;
            return;
        }
        let Some(chat) = chat else {
            reject("The requested chat no longer exists.").await;
            return;
        };
        let Some(prompt) = resume_prompt(data) else {
            reject("The resume prompt is missing.").await;
            return;
        };
        let generation = self.deps.admission.generation();
        let original = resume_settings(&chat);
        let Some(policy) = self.resume_policy(&attempt, &original).await else {
            reject("The original resume destination or permissions could not be verified. Choose the target again in a new run.").await;
            return;
        };
        if let Err(error) = self
            .deps
            .journal
            .save_settings(attempt.clone(), original.clone())
            .await
        {
            reject(&error.message).await;
            return;
        }
        let settings = match self.deps.admission.resolve_resume(&chat).await {
            Ok(settings) if policy.accepts_resolution(&original, &settings) => settings,
            Ok(_) => {
                reject("The resume destination changed. Choose the target again in a new run.")
                    .await;
                return;
            }
            Err(error) => {
                reject(&error.message).await;
                return;
            }
        };
        if settings.provider_revision.is_some()
            && let Err(error) = self
                .deps
                .journal
                .save_settings(attempt.clone(), settings.clone())
                .await
        {
            reject(&error.message).await;
            return;
        }
        let approved_bypass = settings
            .permission_mode
            .is_some_and(|mode| mode.is_bypass());
        if approved_bypass {
            let owned = self
                .deps
                .journal
                .owned_settings(run.run_id.clone(), chat_id.to_string())
                .await
                .ok()
                .flatten();
            if !resume_bypass_allowed(run.scheduled, owned.as_ref(), &settings) {
                reject("The run has no bypass approval for this chat and destination.").await;
                return;
            }
        }
        if let Err(error) = self.deps.journal.reserve_turn(attempt.clone()).await {
            reject(&error.message).await;
            return;
        }
        if !self.wait_unfenced(&run.run_id).await || self.dispatch_barrier(&watched).is_some() {
            reject("The run stopped before resume.").await;
            return;
        }
        let is_current = Rc::new({
            let driver = self.this.clone();
            let chat_id = chat_id.clone();
            let run_id = run.run_id.clone();
            let epoch = chat.agent_ownership_epoch;
            move || {
                driver.upgrade().is_some_and(|driver| {
                    !driver.sealed()
                        && !driver.is_fenced(&run_id)
                        && driver.deps.admission.generation() == generation
                        && driver
                            .deps
                            .workspace
                            .resume_chat(&chat_id)
                            .is_some_and(|chat| {
                                chat.agent_ownership_epoch == epoch
                                    && resume_settings(&chat) == original
                            })
                })
            }
        });
        if !is_current() {
            reject("The selected chat changed before resume.").await;
            return;
        }
        let allow_steer = !policy.idle_only && data.get("allow_steer") == Some(&Value::Bool(true));
        let request = ResumeRequest {
            chat_id: chat_id.clone(),
            turn_id: turn_id.clone(),
            prompt,
            allow_steer,
            approved_bypass,
            identity: WorkflowControlIdentity {
                run_id: run.run_id.clone(),
                operation_id: watched.operation_id.clone(),
                attempt: attempt.number,
                approved_by: run.snapshot.consent.confirmed_by.clone(),
            },
            fence: WorkflowControlFence {
                deadline: interactive_deadline(),
                signal: live.cancelling.clone(),
                is_current,
            },
        };
        let result = tokio::select! {
            result=self.deps.workspace.resume(request)=>result,
            ()=drain_deadline(&self.cancel)=>return,
        };
        let accepted = match result {
            Ok(accepted)
                if accepted.turn.chat_id == chat_id
                    && !accepted.turn.turn_id.is_empty()
                    && (if accepted.steered {
                        allow_steer && !accepted.uncertain_start
                    } else {
                        accepted.turn.turn_id == turn_id
                    }) =>
            {
                accepted
            }
            Err(ManagedDispatchError::Refused(error)) => {
                reject(&error.to_string()).await;
                return;
            }
            _ => {
                self.settle(
                    &watched,
                    unknown("The exact resume delivery could not be confirmed."),
                )
                .await;
                return;
            }
        };
        watched.turn = accepted.turn;
        let delivery = if accepted.uncertain_start {
            self.settle(
                &watched,
                unknown("The resume dispatch outcome is uncertain."),
            )
            .await;
            None
        } else if accepted.steered {
            Some(WorkflowDelivery::Steered)
        } else {
            live.dispatched_turn.replace(Some(watched.turn.clone()));
            Some(WorkflowDelivery::Started)
        };
        self.submit_receipt(
            &watched,
            super::turn::SubmissionWatch {
                attempt,
                delivery,
                kind: WorkflowTurnKind::Chat,
                events: accepted.events,
                blocking: data.get("blocking") == Some(&Value::Bool(true)),
                check: data.get("check") != Some(&Value::Bool(false)),
            },
        )
        .await;
    }
}
