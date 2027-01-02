use super::*;
use garcon_contract::{
    preambles::{PreambleScope, PreambleSelectionChoice, split_preamble_selection},
    scheduled_prompts::ScheduledPromptTarget,
    script::{
        SCRIPT_MAX_VALUE_BYTES, ScriptCallResult as Answer, ScriptCheck, script_fits_encoded,
    },
    script_permissions::{SnippetApproval, SnippetAutomatic},
};
use garcon_stores::{
    error::StoreResult,
    preambles::{
        errors::preamble_refusal,
        preview_library,
        store::{SnippetChange, describe},
    },
};

const LARGE: &str = "This snippet is too large for a script. Change it in the browser.";

pub(super) fn check_script(source: &str) -> ScriptCheck {
    match preview_library(source) {
        Ok(library) => ScriptCheck::Valid {
            ok: true,
            bytes: source.len(),
            name: library.name,
            groups: library
                .groups
                .into_iter()
                .map(|(key, g)| (key, g.signatures))
                .collect(),
        },
        Err(error) => {
            let error = error.to_string();
            let line = error
                .strip_prefix("Line ")
                .and_then(|s| s.split_once(':'))
                .and_then(|(n, _)| n.parse().ok());
            ScriptCheck::Invalid {
                ok: false,
                error,
                line,
            }
        }
    }
}

pub(super) fn read(
    index: u32,
    answer: Answer,
    approvals: &Rc<ScriptApprovalBroker>,
    caller: &ScriptOrigin,
    signal: &tokio_util::sync::CancellationToken,
) -> Result<ScriptHostOutcome, ScriptResultError> {
    use garcon_contract::script::ScriptOutcome;
    let outcome = ScriptOutcome::Success(answer);
    let fits = script_fits_encoded(&outcome, SCRIPT_MAX_VALUE_BYTES);
    let answer = match outcome {
        ScriptOutcome::Success(answer) if fits => answer,
        ScriptOutcome::Success(Answer::CheckScript { .. }) => Answer::CheckScript {
            check: ScriptCheck::Invalid {
                ok: false,
                error: LARGE.into(),
                line: None,
            },
        },
        _ => return Err(error(index, "get_snippet", "SNIPPET_REFUSED", LARGE)),
    };
    let disclosure = if matches!(answer, Answer::GetSnippet { .. }) {
        let approvals = approvals.clone();
        let policy = approvals
            .snapshot(caller)
            .map_err(|cause| policy_error(index, "get_snippet", cause))?;
        let signal = signal.clone();
        Some(Rc::new(move || approvals.check(&policy, &signal).is_ok()) as ScriptDisclosureGuard)
    } else {
        None
    };
    Ok(ScriptHostOutcome {
        answer: Ok(answer),
        effect: None,
        disclosure,
        after_result: None,
    })
}

impl Operations {
    fn snippet_usage(&self, id: &str) -> (usize, usize) {
        let selected = |ids: &[String]| {
            ids.iter()
                .any(|item| split_preamble_selection(item).is_some_and(|(base, _)| base == id))
        };
        let snapshot = self.scope.chats.snapshot();
        let settings = self.scope.settings.snapshot();
        let archived = settings
            .archived_chat_ids
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        let chats = snapshot
            .iter()
            .filter(|(key, chat)| {
                !archived.contains(key.as_str())
                    && selected(&chat.preamble_selection.ordered_preamble_ids)
            })
            .count();
        let schedules = self.scheduled.count_schedules(|schedule| {
            if !schedule.enabled {
                return false;
            }
            match &schedule.target {
                ScheduledPromptTarget::ExistingChat(target) => {
                    snapshot.lookup(&target.chat_id).is_some_and(|(_, chat)| {
                        selected(&chat.preamble_selection.ordered_preamble_ids)
                    })
                }
                ScheduledPromptTarget::NewChat(target) => matches!(
                    &target.preamble_choice,
                    PreambleSelectionChoice::Explicit { ordered_preamble_ids }
                        if selected(ordered_preamble_ids)
                ),
                ScheduledPromptTarget::PublishedWorkflow(_) => false,
            }
        });
        (chats, schedules)
    }

    fn snippet_approval(&self, change: &SnippetChange) -> StoreResult<SnippetApproval> {
        let d = &change.entry().definition;
        let next = describe(change.entry())?;
        let previous = change.previous().map(describe).transpose()?;
        let (chats, schedules) = if previous.is_some() {
            self.snippet_usage(&next.receipt.id)
        } else {
            (0, 0)
        };
        Ok(SnippetApproval {
            kind: next.kind,
            title: next.receipt.title,
            alias: next.receipt.alias,
            source: next.content,
            default_arguments: next.default_arguments.filter(|_| previous.is_none()),
            automatic: match (&d.scope, d.enabled) {
                (_, false) => SnippetAutomatic::Off,
                (PreambleScope::Global, true) => SnippetAutomatic::AllProjects,
                _ => SnippetAutomatic::SelectedProjects,
            },
            filtered: !d.agent_ids.is_empty() || !d.tag_filter.tags.is_empty(),
            chats,
            schedules,
            removed_groups: previous
                .iter()
                .flat_map(|entry| entry.groups.keys())
                .filter(|name| !next.groups.contains_key(*name))
                .cloned()
                .collect(),
            previous_source: previous.map(|entry| entry.content),
        })
    }

    pub(super) async fn snippet(
        &self,
        request: &ScriptHostRequest<'_>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let fail = |message: &str| error(request.index, function, "SNIPPET_REFUSED", message);
        let refused = |cause: garcon_stores::error::StoreError| {
            let cause: Box<dyn std::error::Error> = cause.into();
            preamble_refusal(cause.as_ref()).map_or_else(
                || fail("Could not access the snippet."),
                |e| fail(e.message),
            )
        };
        let rules: Vec<_> = request.call.function().permission().into_iter().collect();
        let caller = self.preflight(request, &rules)?;
        let result = |answer| {
            read(
                request.index,
                answer,
                &self.approvals,
                &caller,
                request.signal,
            )
        };
        match &request.call {
            ScriptCall::CheckScript { source } => {
                return result(Answer::CheckScript {
                    check: check_script(source),
                });
            }
            ScriptCall::GetSnippet { reference } => {
                let entry = self
                    .scope
                    .preambles
                    .get_snippet(reference)
                    .map_err(refused)?;
                return result(Answer::GetSnippet {
                    entry: Box::new(entry),
                });
            }
            _ => {}
        }
        let change = self
            .preambles
            .plan_snippet(&request.call)
            .map_err(refused)?;
        let snippet = self.snippet_approval(&change).map_err(refused)?;
        let id = change.entry().id.clone();
        if request
            .invocation
            .origin
            .libraries
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|library| library.id == id && snippet.removed_groups.contains(&library.group))
        {
            return Err(fail(
                "This chat uses a group the update would remove. Update the snippet from another chat.",
            ));
        }
        let action = if change.previous().is_some() {
            "Update"
        } else {
            "Create"
        };
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(&caller.chat_id, &id, &request.call, &snippet))
                .map_err(|_| fail(LARGE))?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                summary: format!("{action} snippet '{}'?", snippet.title),
                details: vec![],
                workflow: None,
                snippet: Some(Box::new(snippet)),
            },
        };
        if !operation.bounded() {
            return Err(fail(LARGE));
        }
        let permit = self.ask(request, &caller, &operation).await?;
        let guard = self.recheck_approval(request, permit, &operation)?;
        self.check_request(request)?;
        let current = guard.clone();
        let prior = request.prior_disclosure.clone();
        let origin = request.invocation.origin.clone();
        let signal = request.signal.clone();
        let deadline = request.budget.deadline();
        let ops = self.clone();
        let result = self
            .preambles
            .save_snippet(change, move || {
                !signal.is_cancelled()
                    && Instant::now() < deadline
                    && current()
                    && prior()
                    && ops.scope.is_current(&origin)
            })
            .await;
        let (status, answer) = match result {
            Ok(receipt) => (
                ScriptEffectStatus::Accepted,
                Ok(match request.call {
                    ScriptCall::CreateTextSnippet { .. } => Answer::CreateTextSnippet(receipt),
                    ScriptCall::CreateScriptSnippet { .. } => Answer::CreateScriptSnippet(receipt),
                    _ => Answer::UpdateSnippet(receipt),
                }),
            ),
            Err(cause) if cause.snippet_save_unknown() => (
                ScriptEffectStatus::Unknown,
                Err(fail(
                    "The save outcome is unknown. Check the snippet before retrying.",
                )),
            ),
            Err(cause) => (ScriptEffectStatus::Rejected, Err(refused(cause))),
        };
        Ok(ScriptHostOutcome {
            answer,
            effect: Some(ScriptEffect::Workspace {
                target_id: Some(id),
                call_index: request.index,
                operation: request.call.function(),
                run_id: None,
                status,
            }),
            disclosure: Some(guard),
            after_result: None,
        })
    }
}
