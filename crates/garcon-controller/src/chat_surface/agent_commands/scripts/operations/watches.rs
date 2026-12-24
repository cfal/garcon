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
        "The child turn request is invalid, unavailable or no longer authorized.",
    )
}

impl Operations {
    async fn turn_authority<'a>(
        &self,
        request: &ScriptHostRequest<'_>,
        chats: impl Iterator<Item = &'a ChatId>,
    ) -> Result<(ScriptDisclosureGuard, Vec<ScriptDisclosureGuard>), ScriptResultError> {
        let refuse = || refused_turn(request);
        if !request.call.is_valid() {
            return Err(refuse());
        }
        let rules = Vec::new();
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
                summary: "Read child turn results".into(),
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
        let members = targets
            .into_iter()
            .map(|binding| {
                let scope = scope.clone();
                let current: ScriptDisclosureGuard = Rc::new(move || binding.is_current(&scope));
                current
            })
            .collect();
        let current: ScriptDisclosureGuard =
            Rc::new(move || scope.is_current(&origin) && disclosure());
        current().then_some((current, members)).ok_or_else(refuse)
    }

    pub(super) async fn watch_child_turns(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptWatchTurns,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (disclosure, members) = self
            .turn_authority(request, input.turns.iter().map(|turn| &turn.chat_id))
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
            )
            .ok_or_else(|| refused_turn(request))?;
        Ok(ScriptHostOutcome {
            answer: Ok(ScriptCallResult::WatchChildTurns(ScriptWatchTurnsResult {
                watch_id,
            })),
            effect: Some(ScriptEffect::Workspace {
                call_index: request.index,
                status: ScriptEffectStatus::Accepted,
                operation: ScriptFunction::WatchChildTurns,
            }),
            disclosure: Some(disclosure),
            after_result: Some(after_result),
        })
    }

    pub(super) async fn get_child_turn(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptGetTurn,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (origin, members) = self
            .turn_authority(request, std::iter::once(&input.chat_id))
            .await?;
        let disclosure: ScriptDisclosureGuard =
            Rc::new(move || origin() && members.iter().all(|current| current()));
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
            answer: Ok(ScriptCallResult::GetChildTurn(page)),
            effect: None,
            disclosure: Some(disclosure),
            after_result: None,
        })
    }
}
