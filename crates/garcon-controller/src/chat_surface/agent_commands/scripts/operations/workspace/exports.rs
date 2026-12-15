use garcon_chats::{
    transcript_export::TranscriptExportRequest, transcript_rendering::DocumentPageRequest,
};
use garcon_contract::{
    chat_export_contracts::{TranscriptExportFormat, canonical_transcript_export_categories},
    chat_handoff_artifact_contracts::ChatHandoffArtifactRequest,
    handoff_sizing::DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS,
    script::{SCRIPT_DOCUMENT_PAGE_BYTES, ScriptExportChat, ScriptExportHandoff},
};

use super::read_chat::TranscriptReadCustody;
use super::*;

enum Projection {
    Export(TranscriptExportRequest),
    Handoff(ChatHandoffArtifactRequest),
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn export_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptExportChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        if !input.is_valid() {
            return Err(read_error(request.index));
        }
        let chat_id = projection_chat(request, input.chat_id.as_ref())?;
        let projection = Projection::Export(TranscriptExportRequest {
            chat_id,
            format: input.format.unwrap_or(TranscriptExportFormat::Markdown),
            exclusions: canonical_transcript_export_categories(input.exclude.iter().copied()),
        });
        self.project_document(request, projection, input.cursor.clone(), input.limit_bytes)
            .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn export_handoff(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptExportHandoff,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        if !input.is_valid() {
            return Err(read_error(request.index));
        }
        let chat_id = projection_chat(request, input.chat_id.as_ref())?;
        let projection = Projection::Handoff(ChatHandoffArtifactRequest {
            chat_id,
            context_window_tokens: input
                .context_window_size
                .unwrap_or(DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS),
        });
        self.project_document(request, projection, input.cursor.clone(), input.limit_bytes)
            .await
    }

    async fn project_document(
        &self,
        request: &ScriptHostRequest<'_>,
        projection: Projection,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let scope = &self.scope;
        let origin = &request.invocation.origin;
        let key = ScriptPermissionKey::ExportChat;
        self.preflight(request, &[key])?;
        let (chat, summary) = match &projection {
            Projection::Export(input) => (&input.chat_id, "Export the selected chat transcript"),
            Projection::Handoff(input) => {
                (&input.chat_id, "Render a handoff from the selected chat")
            }
        };
        let deadline = request.budget.deadline();
        let allowed = || {
            !request.signal.is_cancelled()
                && Instant::now() < deadline
                && (request.prior_disclosure)()
                && scope.is_current(origin)
                && !scope.ownership.has_pending(chat)
        };
        let refused = || read_error(request.index);
        let target = tokio::select! {
            biased;
            () = request.signal.cancelled() => None,
            result = tokio::time::timeout_at(deadline, TranscriptReadCustody::capture(&scope.chats, &scope.store, chat, allowed)) => result.ok().flatten(),
        }.ok_or_else(refused)?;
        let binding = match &projection {
            Projection::Export(input) => {
                target.projection_binding(&("export", input.format, &input.exclusions))
            }
            Projection::Handoff(input) => {
                target.projection_binding(&("handoff", input.context_window_tokens))
            }
        }
        .map_err(|_| refused())?;
        let page = DocumentPageRequest {
            chat_id: chat.clone(),
            view_id: target.view.to_string(),
            binding,
            cursor,
            limit_bytes: limit.unwrap_or(SCRIPT_DOCUMENT_PAGE_BYTES),
        };
        let details = serde_json::to_string(&request.call).map_err(|_| refused())?;
        let approval = target
            .approval_digest(&scope.chats, &binding)
            .map_err(|_| refused())?;
        let authority = self
            .authorize_workspace(
                request,
                key,
                summary,
                vec![
                    format!("Chat: {chat}"),
                    format!("Transcript owner: {}", target.executor_id()),
                    details,
                ],
                approval,
            )
            .await?;
        let _pin = tokio::select! {
            biased;
            () = request.signal.cancelled() => None,
            result = tokio::time::timeout_at(deadline, target.pin(&scope.chats, &scope.store, &allowed)) => result.ok().flatten(),
        }.ok_or_else(refused)?;
        authority.admit().map_err(|_| refused())?;
        let current: ScriptDisclosureGuard = {
            let scope = scope.clone();
            let chat = chat.clone();
            Rc::new(move || {
                !scope.ownership.has_pending(&chat) && target.is_current(&scope.chats, &scope.store)
            })
        };
        let signal = request.signal.child_token();
        let _cancel = signal.clone().drop_guard();
        let signal = &signal;
        let read = authority.run_read(request.index, current, |disclose| async move {
            let extract = |page, bytes| async move {
                if !disclose() || signal.is_cancelled() {
                    return Err(LockAborted.into());
                }
                self.export_service.document_page(page, bytes, signal).await
            };
            match projection {
                Projection::Export(input) => {
                    let bytes = self
                        .export_service
                        .export_for_page(input, Some(&page), signal)
                        .await?;
                    extract(page, bytes).await.map(ScriptCallResult::ExportChat)
                }
                Projection::Handoff(input) => {
                    let bytes = self
                        .handoff_service
                        .create_for_page(input, Some(&page), signal)
                        .await?;
                    extract(page, bytes)
                        .await
                        .map(ScriptCallResult::ExportHandoff)
                }
            }
        });
        tokio::select! {
            biased;
            () = signal.cancelled() => Err(refused()),
            result = read => result,
        }
    }
}

fn projection_chat(
    request: &ScriptHostRequest<'_>,
    chat: Option<&ChatId>,
) -> Result<ChatId, ScriptResultError> {
    match chat {
        Some(id) => Ok(id.clone()),
        None => ChatId::parse_str(request.invocation.origin.ledger_key.chat_id())
            .map_err(|_| read_error(request.index)),
    }
}
