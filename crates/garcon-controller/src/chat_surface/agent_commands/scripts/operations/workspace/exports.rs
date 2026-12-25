use garcon_chats::{
    transcript_export::TranscriptExportRequest, transcript_rendering::DocumentPageRequest,
};
use garcon_contract::{
    chat_export_contracts::{TranscriptExportFormat, canonical_transcript_export_categories},
    chat_handoff_artifact_contracts::ChatHandoffArtifactRequest,
    handoff_sizing::DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS,
    script::{SCRIPT_DOCUMENT_PAGE_BYTES, ScriptExportChat, ScriptExportHandoff},
};

use super::read_chat::TranscriptTarget;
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
        self.project_document(
            request,
            projection,
            input.cursor.clone(),
            input.limit_bytes,
            input.to_file,
        )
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
        self.project_document(
            request,
            projection,
            input.cursor.clone(),
            input.limit_bytes,
            input.to_file,
        )
        .await
    }

    async fn project_document(
        &self,
        request: &ScriptHostRequest<'_>,
        projection: Projection,
        cursor: Option<String>,
        limit: Option<u32>,
        to_file: bool,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        if to_file && (cursor.is_some() || limit.is_some()) {
            return Err(workspace_error(
                request.index,
                "INVALID_ARGUMENT",
                "to_file writes the entire document, so cursor and limit_bytes cannot be used with it.",
            ));
        }
        let scope = &self.scope;
        let key = ScriptPermissionKey::ReadChats;
        self.preflight(request, &[key])?;
        let (chat, summary) = match &projection {
            Projection::Export(input) => (&input.chat_id, "Export the selected chat transcript"),
            Projection::Handoff(input) => {
                (&input.chat_id, "Render a handoff from the selected chat")
            }
        };
        let refused = || read_error(request.index);
        let target = TranscriptTarget::for_request(scope, request, chat)
            .await
            .ok_or_else(refused)?;
        let binding = match &projection {
            Projection::Export(input) => {
                target.binding(&("export", input.format, &input.exclusions, to_file))
            }
            Projection::Handoff(input) => {
                target.binding(&("handoff", input.context_window_tokens, to_file))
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
        let _pin = target
            .pin_authorized(
                &scope.chats,
                &scope.store,
                &authority,
                || !scope.ownership.has_pending(chat),
                request.signal,
            )
            .await
            .ok_or_else(refused)?;
        let current = target.into_guard(scope.clone(), request.replaced.clone());
        let signal = request.signal.child_token();
        let _cancel = signal.clone().drop_guard();
        let signal = &signal;
        if to_file {
            use garcon_contract::script::{SCRIPT_EXPORT_MAX_BYTES, ScriptExportFile};
            use garcon_interface::errors::AgentDeliveryOutcome;
            let index = request.index;
            let chat_id = chat.clone();
            let (function, extension) = match &projection {
                Projection::Export(input) => (
                    ScriptFunction::ExportChat,
                    match input.format {
                        TranscriptExportFormat::Markdown => "md",
                        TranscriptExportFormat::Xml => "xml",
                    },
                ),
                Projection::Handoff(_) => (ScriptFunction::ExportHandoff, "md"),
            };
            let render = authority.read_checked(index, current, |_| async move {
                match projection {
                    Projection::Export(input) => {
                        self.export_service.export_for_file(input, signal).await
                    }
                    Projection::Handoff(input) => {
                        self.handoff_service.create_for_file(input, signal).await
                    }
                }
            });
            let (document, disclosure) = tokio::select! {
                () = signal.cancelled() => return Err(refused()),
                result = render => result?,
            };
            let document = document.map_err(|_| refused())?;
            let total_bytes = document.len() as u64;
            if total_bytes > SCRIPT_EXPORT_MAX_BYTES {
                return Err(workspace_error(
                    index,
                    "EXPORT_TOO_LARGE",
                    &format!(
                        "Export contains {total_bytes} bytes. The maximum is {SCRIPT_EXPORT_MAX_BYTES} bytes."
                    ),
                ));
            }
            let origin = &request.invocation.origin.scope;
            let executor = scope
                .executors
                .require_executor(&origin.executor_id)
                .map_err(|_| refused())?;
            let name = format!("{chat_id}-{}.{extension}", uuid::Uuid::new_v4());
            let check = disclosure.clone();
            let prior = authority.prior_disclosure.clone();
            let deadline = authority.deadline;
            let valid = Rc::new(move || Instant::now() < deadline && check() && prior());
            let mut transfer = executor.write_script_export(
                &origin.instance_id,
                &name,
                document,
                valid,
                signal.clone(),
            );
            let result = tokio::select! {
                result = &mut transfer => result,
                () = tokio::time::sleep_until(deadline) => {
                    signal.cancel();
                    transfer.await
                }
            };
            let mut after_result: Option<Box<dyn FnOnce()>> = None;
            let (answer, status) = match result {
                Ok(receipt) => {
                    let allowed = disclosure.clone();
                    let prior = authority.prior_disclosure.clone();
                    let stopped = request.signal.clone();
                    after_result = Some(Box::new(move || {
                        if !stopped.is_cancelled() && allowed() && prior() {
                            (receipt.confirm)();
                        }
                    }));
                    (
                        Ok(ScriptCallResult::ExportFile(ScriptExportFile {
                            chat_id,
                            path: receipt.path,
                            total_bytes,
                            expires_at: receipt.expires_at,
                        })),
                        ScriptEffectStatus::Accepted,
                    )
                }
                Err(AgentDeliveryOutcome::Unknown) => (
                    Err(workspace_error(
                        index,
                        "EXPORT_FILE_UNKNOWN",
                        "The executor may have written the export file. Its final state could not be confirmed.",
                    )),
                    ScriptEffectStatus::Unknown,
                ),
                Err(_) => (Err(refused()), ScriptEffectStatus::Rejected),
            };
            return Ok(ScriptHostOutcome {
                answer,
                disclosure: Some(disclosure),
                after_result,
                effect: Some(workspace_effect(index, function, status)),
            });
        }
        let read = authority.run_read(request.index, current, |disclose| async move {
            let result = match projection {
                Projection::Export(input) => self
                    .export_service
                    .export_for_page(input, &page, signal)
                    .await
                    .map(ScriptCallResult::ExportChat),
                Projection::Handoff(input) => self
                    .handoff_service
                    .create_for_page(input, &page, signal)
                    .await
                    .map(ScriptCallResult::ExportHandoff),
            };
            if !disclose() || signal.is_cancelled() {
                return Err(LockAborted.into());
            }
            result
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
