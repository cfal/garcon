use std::rc::Rc;

use garcon_base::errors::abort_error;
use garcon_chats::{
    agent_command_composition::AgentTicketCommands,
    agent_command_replies::{
        AgentCommandContext, AgentCommandReplies, AgentCommandSource, ReplyAttempt, ReplySource,
        ServerControlInput,
    },
    store::ChatRegistry,
};
use garcon_contract::{
    error_codes::ErrorCode,
    executors::effective_executor_id,
    garcon_ticket_command::GarconTicketCommand,
    garcon_ticket_result::{
        GarconTicketResult, garcon_ticket_result_content, parse_ticket_command_outcome,
        parse_ticket_command_result, ticket_command_context, ticket_command_outcome,
        ticket_mutation_receipt,
    },
    ticket_command_notice::ticket_command_notice_text,
    ticket_commands::{TicketMutationPayload, parse_ticket_mutation_payload},
    ticket_validation::ticket_string,
    tickets::{TicketSource, TicketWriteResult},
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    abort_signal::AbortSignal,
    ticket_error::{TicketDomainError, validate_ticket_input},
};
use garcon_js::clock::to_iso_string;
use garcon_ledger::service::{TranscriptLedgerService, TranscriptNoticeInput};
use garcon_remote_client::executor_manager::ExecutorManager;
use garcon_stores::tickets::{
    contracts::{TicketAuthority, markup_ticket_context},
    errors::ticket_error,
    service::TicketService,
    setup::TicketRuntime,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::ticket_project::resolve_ticket_project;

#[derive(Clone)]
pub struct TicketCommandController {
    context: AgentCommandContext,
    replies: AgentCommandReplies,
    chats: Rc<ChatRegistry>,
    ledger: Rc<TranscriptLedgerService>,
    tickets: Rc<TicketRuntime>,
    executors: Rc<ExecutorManager>,
}

impl TicketCommandController {
    pub fn new(
        context: AgentCommandContext,
        chats: Rc<ChatRegistry>,
        ledger: Rc<TranscriptLedgerService>,
        tickets: Rc<TicketRuntime>,
        executors: Rc<ExecutorManager>,
    ) -> Self {
        Self {
            replies: AgentCommandReplies::new(context.replies.clone()),
            context,
            chats,
            ledger,
            tickets,
            executors,
        }
    }

    async fn execute(
        &self,
        source: &AgentCommandSource,
        address: &ReplySource,
        command: &GarconTicketCommand,
        identity: &Value,
        store_id: String,
        signal: &ReplyAttempt,
    ) -> ExecutorResult<Value> {
        let command = match command {
            GarconTicketCommand::Mutation(command) => command,
            GarconTicketCommand::Read(command) => {
                return self
                    .locked(
                        source,
                        address,
                        &store_id,
                        signal,
                        async |service, check| {
                            let data = service
                                .reader(signal, check)
                                .await?
                                .read_command(
                                    command.payload.clone(),
                                    TicketAuthority::Chat {
                                        chat_id: source.chat_id.clone(),
                                    },
                                    identity.clone(),
                                )
                                .await?;
                            Ok(success(identity, serde_json::to_value(data)?))
                        },
                    )
                    .await;
            }
        };

        let context = markup_ticket_context(
            store_id.clone(),
            TicketSource {
                chat_id: source.chat_id.clone(),
                transcript_view_id: source.view_id.as_str().into(),
                ordinal: source.request_ordinal,
            },
            &command.reference,
            &command.payload,
        )?;
        let resolve = matches!(&command.payload, TicketMutationPayload::Create { input } if input.project.project.is_none());
        if !resolve {
            return self
                .locked(
                    source,
                    address,
                    &store_id,
                    signal,
                    async |service, check| {
                        let parse = || {
                            let payload = serde_json::to_value(&command.payload)?;
                            validate_ticket_input(|| parse_ticket_mutation_payload(&payload))
                        };
                        mutation_success(
                            identity,
                            &service
                                .write_or_replay(parse, context, signal, check)
                                .await?,
                        )
                    },
                )
                .await;
        }
        let prepared = self
            .locked(
                source,
                address,
                &store_id,
                signal,
                async |service, check| {
                    if let Some(previous) =
                        service.lookup_operation(&context, signal, check).await?
                    {
                        return Ok(PreparedCreate::Complete(mutation_success(
                            identity, &previous,
                        )?));
                    }
                    let chat = self
                        .chats
                        .get_chat(&source.chat_id)
                        .ok_or_else(source_unavailable)?;
                    Ok(PreparedCreate::Resolve {
                        directory: chat.project_path,
                        executor: effective_executor_id(chat.executor_id.as_deref()),
                    })
                },
            )
            .await?;
        let (directory, executor) = match prepared {
            PreparedCreate::Complete(result) => return Ok(result),
            PreparedCreate::Resolve {
                directory,
                executor,
            } => (directory, executor),
        };
        let project = self.resolve_project(&directory, &executor, signal).await;
        self.locked(
            source,
            address,
            &store_id,
            signal,
            async |service, check| {
                let prepare = || {
                    let chat = self
                        .chats
                        .get_chat(&source.chat_id)
                        .ok_or_else(source_unavailable)?;
                    if chat.project_path != directory
                        || effective_executor_id(chat.executor_id.as_deref()) != executor
                    {
                        return Err(source_unavailable());
                    }
                    let mut payload = serde_json::to_value(&command.payload)?;
                    payload["input"]["project"] = json!(project?);
                    validate_ticket_input(|| parse_ticket_mutation_payload(&payload))
                };
                mutation_success(
                    identity,
                    &service
                        .write_or_replay(prepare, context, signal, check)
                        .await?,
                )
            },
        )
        .await
    }

    async fn resolve_project(
        &self,
        directory: &str,
        executor: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<String> {
        let value = json!(directory);
        validate_ticket_input(|| ticket_string(&value, "directory"))?;
        let signal = AbortSignal::from_token(signal.clone());
        Ok(
            resolve_ticket_project(&self.executors, executor, directory, &signal)
                .await?
                .project,
        )
    }

    async fn locked<T>(
        &self,
        source: &AgentCommandSource,
        address: &ReplySource,
        store_id: &str,
        signal: &ReplyAttempt,
        operation: impl AsyncFnOnce(
            &TicketService,
            &dyn Fn() -> ExecutorResult<()>,
        ) -> ExecutorResult<T>,
    ) -> ExecutorResult<T> {
        self.context
            .replies
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{}", source.chat_id),
                || async {
                    let check = || {
                        if signal.is_cancelled() {
                            return Err(abort_error());
                        }
                        if !self.replies.current(address, signal)? {
                            return Err(source_unavailable());
                        }
                        if !(self.context.is_enabled)() {
                            return Err(ticket_error(
                                ErrorCode::TICKET_COMMANDS_DISABLED,
                                "Agent ticket commands are disabled.",
                            )
                            .into());
                        }
                        Ok(())
                    };
                    check()?;
                    let service = self.tickets.service()?;
                    if service.store_id() != store_id {
                        return Err(ticket_error(
                            ErrorCode::TICKET_STORE_CHANGED,
                            "Ticket storage changed before this command completed.",
                        )
                        .into());
                    }
                    operation(service, &check).await
                },
                None,
            )
            .await?
    }

    async fn reply(
        &self,
        source: &AgentCommandSource,
        address: &ReplySource,
        result: Value,
        signal: &ReplyAttempt,
    ) -> ExecutorResult<()> {
        let result = serde_json::to_value(parse_ticket_command_result(&result)?)?;
        let content = garcon_ticket_result_content(&result);
        let deliver = self
            .context
            .replies
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{}", source.chat_id),
                || async {
                    let Some(_pin) = self.replies.pin_current(address, signal).await? else {
                        return Ok(false);
                    };
                    let outcome = ticket_command_outcome(&result);
                    let detail = parse_ticket_command_outcome(outcome.as_value())
                        .ok_or("Invalid ticket outcome")?;
                    let text = ticket_command_notice_text(&detail);
                    let at = to_iso_string(self.context.replies.clock.now_ms())?;
                    if let Err(error) = self.ledger.append_notice(
                        &source.chat_id,
                        &source.view_id,
                        TranscriptNoticeInput {
                            title: None,
                            content: &text,
                            detail: Some(&TranscriptNoticeDetail::TicketCommandOutcome(detail)),
                            at: Some(&at),
                        },
                    ) {
                        self.replies
                            .report(address, "ticket-outcome", error.as_ref(), None);
                    }
                    Ok::<_, Box<dyn std::error::Error>>(true)
                },
                None,
            )
            .await??;
        if deliver && self.replies.can_deliver(address, signal)? {
            let input = ServerControlInput {
                content,
                transcript_view_id: source.view_id.clone(),
                created_at: to_iso_string(self.context.replies.clock.now_ms())?,
                receipt: None,
                inter_agent_message: None,
            };
            if let Err(error) = self
                .context
                .replies
                .execution
                .queue_server_control_input(&source.chat_id, input, signal)
                .await
                && !signal.is_cancelled()
            {
                self.replies
                    .report(address, "ticket-result-delivery", error.as_ref(), None);
            }
        }
        Ok(())
    }
}

impl AgentTicketCommands for TicketCommandController {
    fn request(
        &self,
        source: AgentCommandSource,
        command: GarconTicketCommand,
    ) -> ExecutorResult<()> {
        let store_id = self
            .tickets
            .service()
            .map(|service| service.store_id().to_owned());
        let controller = self.clone();
        let address = ReplySource::Request(source.clone());
        self.replies.launch(address.clone(), move |signal| async move {
            let identity = ticket_result_identity(source.view_id.as_str(), source.request_ordinal, &command)?;
            let result = match async {
                controller.execute(&source, &address, &command, &identity, store_id?, &signal).await
            }.await {
                Ok(result) => result,
                Err(_) if signal.is_cancelled() => return Ok(()),
                Err(error) => {
                    let failure = if error.is::<TicketDomainError>() { error } else {
                        ticket_error(
                            ErrorCode::TICKET_INTERNAL_ERROR,
                            "The ticket command could not complete. Retry with the same ref to confirm its outcome.",
                        )
                        .into()
                    };
                    let Some(domain) = failure.downcast_ref::<TicketDomainError>() else {
                        return Err(failure);
                    };
                    controller.replies.report(&address, "ticket-command", domain, None);
                    let mut result = identity;
                    result["status"] = json!("error");
                    result["errorCode"] = json!(ErrorCode::from(domain.code).as_str());
                    result["message"] = json!(domain.message);
                    result
                }
            };
            controller.reply(&source, &address, result, &signal).await
        });
        Ok(())
    }

    fn discard_source(&self, chat_id: &str) {
        self.replies.discard_source(chat_id);
    }

    fn shutdown(&self) {
        self.replies.shutdown();
    }
}

enum PreparedCreate {
    Complete(Value),
    Resolve { directory: String, executor: String },
}

pub fn ticket_result_identity(
    view_id: &str,
    ordinal: u64,
    command: &impl serde::Serialize,
) -> ExecutorResult<Value> {
    let command = serde_json::to_value(command)?;
    let payload = &command["payload"];
    let mut value = json!({"command": payload["action"]});
    if let Some(reference) = command.get("ref") {
        value["ref"] = reference.clone();
    }
    if let Some(context) = ticket_command_context(&command)? {
        value["context"] = context.as_value().clone();
    }
    if let Some(ticket_id) = payload
        .get("ticketId")
        .or_else(|| payload["query"].get("ticketId"))
    {
        value["ticketId"] = ticket_id.clone();
    }
    value["requestViewId"] = json!(view_id);
    value["requestOrdinal"] = json!(ordinal);
    Ok(value)
}

pub fn project_script_ticket_outcome(
    source: &AgentCommandSource,
    command: &GarconTicketCommand,
    outcome: Result<garcon_contract::script::ScriptCallResult, (ErrorCode, &str)>,
) -> ExecutorResult<GarconTicketResult> {
    use garcon_contract::script::ScriptCallResult;

    let mut result =
        ticket_result_identity(source.view_id.as_str(), source.request_ordinal, command)?;
    match outcome {
        Ok(ScriptCallResult::TicketWrite(receipt)) => {
            result["ticketId"] = json!(receipt.ticket_id);
            result = success(&result, serde_json::to_value(receipt)?);
        }
        Ok(ScriptCallResult::TicketList(page)) => {
            result = success(&result, serde_json::to_value(page)?);
        }
        Ok(ScriptCallResult::TicketRead(detail)) => {
            result = success(&result, serde_json::to_value(detail)?);
        }
        Ok(ScriptCallResult::TicketHistory(page)) => {
            result = success(&result, serde_json::to_value(page)?);
        }
        Err((code, message)) => {
            result["status"] = json!("error");
            result["errorCode"] = json!(code.as_str());
            result["message"] = json!(message);
        }
        _ => return Err("Unexpected script ticket result".into()),
    }
    Ok(parse_ticket_command_result(&result)?)
}

fn success(identity: &Value, data: Value) -> Value {
    let mut result = identity.clone();
    result["status"] = json!("ok");
    result["data"] = data;
    result
}

fn mutation_success(identity: &Value, write: &TicketWriteResult) -> ExecutorResult<Value> {
    let mut result = success(
        identity,
        serde_json::to_value(ticket_mutation_receipt(write))?,
    );
    result["ticketId"] = json!(write.ticket.id);
    Ok(result)
}

fn source_unavailable() -> Box<dyn std::error::Error> {
    ticket_error(
        ErrorCode::TICKET_SOURCE_UNAVAILABLE,
        "The source chat, transcript view, or captured project context is no longer available.",
    )
    .into()
}
