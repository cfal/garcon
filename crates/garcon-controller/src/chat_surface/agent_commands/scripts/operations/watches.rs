use super::super::children::TurnBinding;
use super::*;
use garcon_contract::script::{
    ScriptFunction, ScriptGetTurn, ScriptWatchTurns, ScriptWatchTurnsResult,
};
use garcon_contract::{error_codes::ErrorCode, script::ScriptGetTurnResult};
use garcon_interface::domain_error::DomainError;

fn refused_turn(request: &ScriptHostRequest<'_>) -> ScriptResultError {
    error(
        request.index,
        function_name(&request.call),
        "TURN_REFUSED",
        "The child turn request is invalid, unavailable or no longer authorized.",
    )
}

impl Operations {
    async fn turn_authority<'a>(
        &self,
        request: &ScriptHostRequest<'_>,
        chats: impl Iterator<Item = &'a ChatId>,
        archive: bool,
    ) -> Result<(ScriptDisclosureGuard, Vec<ScriptDisclosureGuard>), ScriptResultError> {
        let refuse = || refused_turn(request);
        if !request.call.is_valid() {
            return Err(refuse());
        }
        let mut rules = vec![ScriptPermissionKey::WatchTurns];
        if archive {
            rules.push(ScriptPermissionKey::RetireChild);
        }
        let source = self.preflight(request, &rules)?;
        let parent = source.chat_id.clone();
        let targets = chats
            .map(|chat| TurnBinding::capture(&self.scope, &parent, chat))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(refuse)?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(&request.call, &targets)).map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                summary: if archive {
                    "Watch child turns and retire settled children"
                } else {
                    "Read child turn results"
                }
                .into(),
                details: vec![serde_json::to_string(&request.call).map_err(|_| refuse())?],
            },
        };
        let permit = self.ask(request, &source, &operation).await?;
        self.check_request(request)?;
        let permit = self
            .approvals
            .recheck(permit, &operation)
            .map_err(|cause| policy_error(request.index, function_name(&request.call), cause))?;
        let approvals = self.approvals.clone();
        let scope = self.scope.clone();
        let origin = request.invocation.origin.clone();
        if !targets.iter().all(|binding| binding.is_current(&scope)) {
            return Err(refuse());
        }
        let members = targets
            .into_iter()
            .map(|binding| {
                let scope = scope.clone();
                let current: ScriptDisclosureGuard = Rc::new(move || binding.is_current(&scope));
                current
            })
            .collect();
        let current: ScriptDisclosureGuard = Rc::new(move || {
            scope.is_current(&origin) && approvals.recheck_disclosure(&permit).is_ok()
        });
        current().then_some((current, members)).ok_or_else(refuse)
    }

    pub(super) async fn watch_turns(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptWatchTurns,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (disclosure, members) = self
            .turn_authority(
                request,
                input.turns.iter().map(|turn| &turn.chat_id),
                input.archive,
            )
            .await?;
        let watch_id = uuid::Uuid::new_v4().to_string();
        let after_result = self
            .children
            .collect_turns(
                request,
                input,
                watch_id.clone(),
                disclosure.clone(),
                members,
                self.clone(),
            )
            .ok_or_else(|| refused_turn(request))?;
        Ok(ScriptHostOutcome {
            answer: Ok(ScriptCallResult::WatchTurns(ScriptWatchTurnsResult {
                watch_id,
            })),
            effect: Some(ScriptEffect::Workspace {
                call_index: request.index,
                status: ScriptEffectStatus::Accepted,
                operation: ScriptFunction::WatchTurns,
            }),
            disclosure: Some(disclosure),
            after_result: Some(after_result),
        })
    }

    pub(super) async fn get_turn(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptGetTurn,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (origin, members) = self
            .turn_authority(request, std::iter::once(&input.chat_id), false)
            .await?;
        let disclosure: ScriptDisclosureGuard =
            Rc::new(move || origin() && members.iter().all(|current| current()));
        let page = self.children.turns.script_turn_page(input).ok_or_else(|| {
            error(
                request.index,
                "get_turn",
                "INVALID_PAGE",
                "Use a valid UTF-8 byte offset and a limit large enough for the next character.",
            )
        })?;
        self.check_request(request)?;
        if !disclosure() {
            return Err(refused_turn(request));
        }
        Ok(ScriptHostOutcome {
            answer: Ok(ScriptCallResult::GetTurn(page)),
            effect: None,
            disclosure: Some(disclosure),
            after_result: None,
        })
    }
    pub(in crate::chat_surface::agent_commands::scripts) async fn archive_member(
        &self,
        result: &ScriptGetTurnResult,
        disclosure: ScriptDisclosureGuard,
    ) -> &'static str {
        if !matches!(
            result.status.as_str(),
            "completed" | "failed" | "interrupted"
        ) {
            return "skipped";
        }
        let owner = self.children.clone();
        let chat = result.chat_id.clone();
        let turn = result.turn_id.clone();
        let current = move || {
            !owner.is_stopping()
                && disclosure()
                && owner.turns.latest_public_terminal_is(&chat, &turn)
        };
        if !current() {
            return "skipped";
        }
        let guard = Rc::new(move || {
            if !current() {
                return Err(DomainError::new(
                    ErrorCode::STALE_TRANSCRIPT_VIEW,
                    "The watched turn is no longer current.",
                    409,
                    false,
                ));
            }
            Ok(())
        });
        match self.archive_settled(&result.chat_id, guard).await {
            Ok(()) => "archived",
            Err(cause) if cause.is::<garcon_base::keyed_lock::LockAborted>() => "skipped",
            Err(_) => "unconfirmed",
        }
    }
}
