use super::super::children::TurnBinding;
use super::*;
use garcon_contract::script::{
    ScriptFunction, ScriptGetTurn, ScriptWatchTurns, ScriptWatchTurnsResult,
};

fn refused_turn(request: &ScriptHostRequest<'_>) -> ScriptResultError {
    error(
        request.index,
        function_name(&request.call),
        "TURN_REFUSED",
        "The turn request is invalid, unavailable or no longer authorized.",
    )
}

impl Operations {
    async fn turn_authority<'a>(
        &self,
        request: &ScriptHostRequest<'_>,
        chats: impl Iterator<Item = &'a ChatId>,
    ) -> Result<(ScriptDisclosureGuard, Vec<TurnBinding>), ScriptResultError> {
        let refuse = || refused_turn(request);
        if !request.call.is_valid() {
            return Err(refuse());
        }
        let rules = request
            .call
            .function()
            .permission()
            .into_iter()
            .collect::<Vec<_>>();
        let source = self.preflight(request, &rules)?;
        let parent = matches!(
            request.call.function(),
            ScriptFunction::WatchChildTurns | ScriptFunction::GetChildTurn
        )
        .then_some(source.chat_id.as_str());
        let targets = chats
            .map(|chat| TurnBinding::capture(&self.scope, parent, chat))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(refuse)?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(&request.call, &targets)).map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                snippet: None,
                workflow: None,
                summary: "Read turn results".into(),
                details: vec![serde_json::to_string(&request.call).map_err(|_| refuse())?],
            },
        };
        let permit = self.ask(request, &source, &operation).await?;
        self.check_request(request)?;
        let disclosure = self.recheck_approval(request, permit, &operation)?;
        let scope = self.scope.clone();
        let origin = request.invocation.origin.clone();
        if !targets.iter().all(|binding| binding.is_current(&scope)) {
            return Err(refuse());
        }
        let current: ScriptDisclosureGuard =
            Rc::new(move || scope.is_current(&origin) && disclosure());
        current().then_some((current, targets)).ok_or_else(refuse)
    }

    pub(super) async fn watch_turns(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptWatchTurns,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (disclosure, targets) = self
            .turn_authority(request, input.turns.iter().map(|turn| &turn.chat_id))
            .await?;
        let members = targets
            .into_iter()
            .map(|binding| {
                let scope = self.scope.clone();
                let current: ScriptDisclosureGuard = Rc::new(move || binding.is_current(&scope));
                current
            })
            .collect();
        let watch_id = uuid::Uuid::new_v4().to_string();
        let after_result = self
            .children
            .collect_turns(
                request,
                input,
                watch_id.clone(),
                disclosure.clone(),
                members,
            )
            .ok_or_else(|| refused_turn(request))?;
        Ok(ScriptHostOutcome {
            answer: Ok(if request.call.function() == ScriptFunction::WatchTurns {
                ScriptCallResult::WatchTurns(ScriptWatchTurnsResult { watch_id })
            } else {
                ScriptCallResult::WatchChildTurns(ScriptWatchTurnsResult { watch_id })
            }),
            effect: Some(ScriptEffect::Workspace {
                run_id: None,
                call_index: request.index,
                status: ScriptEffectStatus::Accepted,
                operation: request.call.function(),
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
        let (origin, targets) = self
            .turn_authority(request, std::iter::once(&input.chat_id))
            .await?;
        let disclosure: ScriptDisclosureGuard = Rc::new({
            let scope = self.scope.clone();
            let replaced = request.replaced.clone();
            move || {
                origin()
                    && targets
                        .iter()
                        .all(|target| target.is_current_after(&scope, &replaced))
            }
        });
        let page = self.children.turns.script_turn_page(input).ok_or_else(|| {
            error(
                request.index,
                function_name(&request.call),
                "INVALID_PAGE",
                "Use a valid UTF-8 byte offset and a limit large enough for the next character.",
            )
        })?;
        self.check_request(request)?;
        if !disclosure() {
            return Err(refused_turn(request));
        }
        Ok(ScriptHostOutcome {
            answer: Ok(if request.call.function() == ScriptFunction::GetTurn {
                ScriptCallResult::GetTurn(page)
            } else {
                ScriptCallResult::GetChildTurn(page)
            }),
            effect: None,
            disclosure: Some(disclosure),
            after_result: None,
        })
    }
}
