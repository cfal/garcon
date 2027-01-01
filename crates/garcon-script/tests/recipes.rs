#[path = "recipes/bundled_examples.rs"]
mod bundled_examples;

use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_contract::garcon_commands::{GarconEdgeCommand, extract_garcon_commands};
use garcon_contract::garcon_ticket_command::GarconTicketCommand;
use garcon_contract::script::{
    SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode, ScriptObject,
    ScriptOutcome, ScriptProfile, ScriptReturn, ScriptStepReply, ScriptStepRequest, ScriptValue,
};
use garcon_contract::script_frame::extract_script;
use garcon_script::Interrupt;
use serde_json::{Value, json};

fn step(request: &ScriptStepRequest, interrupt: &Interrupt) -> ScriptStepReply {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    garcon_script::step(request, interrupt).expect("script evaluator")
}

const CHAT: &str = "1700000000000001";
const COMMENT: &str = "00000000-0000-4000-8000-000000000001";

struct Recipe {
    xml: String,
    python: &'static str,
    args: Value,
}

fn recipes() -> Vec<Recipe> {
    vec![
        Recipe { xml: "<garcon-get-chat-id />".into(), python: "return chat_id()", args: json!({}) },
        Recipe {
            xml: format!("<garcon-send-message to=\"{CHAT}\" hide-sender=\"true\">\nA & B < C\n</garcon-send-message>"),
            python: "return send_message(args['recipients'], args['body'], hide_sender=args['hide_sender'])",
            args: json!({"recipients":[CHAT],"body":"A & B < C","hide_sender":true}),
        },
        Recipe {
            xml: r#"<garcon-start-agent ref="start-1" fork="true" agent="claude" model="synthetic">Check A & B.</garcon-start-agent>"#.into(),
            python: "return start_child_chat(args['prompt'], ref=args['ref'], copy_history=args['copy_history'], agent_id=args['agent_id'], model=args['model'])",
            args: json!({"prompt":"Check A & B.","ref":"start-1","copy_history":true,"agent_id":"claude","model":"synthetic"}),
        },
        Recipe {
            xml: format!(r#"<garcon-resume-agent ref="resume-1" async="true" chat-id="{CHAT}">Continue.</garcon-resume-agent>"#),
            python: "return resume_child_chat(args['chat_id'], args['prompt'])",
            args: json!({"chat_id":CHAT,"prompt":"Continue."}),
        },
        Recipe {
            xml: format!(r#"<garcon-stop-agent chat-id="{CHAT}" remove="true" />"#),
            python: "return delete_child_chat(args['chat_id'])",
            args: json!({"chat_id":CHAT}),
        },
        Recipe {
            xml: r#"<garcon-schedule in="5m" every="10m" until="2035-01-01T00:00:00Z" busy="skip">Check again.</garcon-schedule>"#.into(),
            python: "return create_schedule(after=args['after'], every=args['every'], end_at=args['end_at'], busy=args['busy'], body=args['body'])",
            args: json!({"after":"5m","every":"10m","end_at":"2035-01-01T00:00:00Z","busy":"skip","body":"Check again."}),
        },
        ticket("create", "return tickets.create(**args)", "", r#"{"title":"Synthetic ticket","labels":["sample"]}"#, json!({"title":"Synthetic ticket","labels":["sample"]})),
        ticket("update", "args['patch']['parent_id'] = tickets.clear\nreturn tickets.update(**args)", r#" ticket-id="G-1" expected-revision="3""#, r#"{"title":"Updated","parentId":null}"#, json!({"ticket_id":"G-1","expected_revision":3,"patch":{"title":"Updated"}})),
        ticket("claim", "return tickets.claim(**args)", r#" ticket-id="G-1" expected-revision="3""#, "", json!({"ticket_id":"G-1","expected_revision":3})),
        ticket("release", "return tickets.release(**args)", r#" ticket-id="G-1" expected-revision="3""#, "", json!({"ticket_id":"G-1","expected_revision":3})),
        ticket("reopen", "return tickets.reopen(**args)", r#" ticket-id="G-1" expected-revision="3""#, "", json!({"ticket_id":"G-1","expected_revision":3})),
        ticket("close", "return tickets.close(**args)", r#" ticket-id="G-1" expected-revision="3""#, r#"{"resolution":"done","comment":"Synthetic resolution."}"#, json!({"ticket_id":"G-1","expected_revision":3,"resolution":"done","comment":"Synthetic resolution."})),
        ticket("comment", "return tickets.comment(**args)", r#" ticket-id="G-1""#, "Synthetic note.", json!({"ticket_id":"G-1","body":"Synthetic note."})),
        ticket("comment-edit", "return tickets.edit_comment(**args)", &format!(r#" ticket-id="G-1" comment-id="{COMMENT}" expected-revision="3""#), "Synthetic edit.", json!({"ticket_id":"G-1","comment_id":COMMENT,"expected_revision":3,"body":"Synthetic edit."})),
        ticket("comment-delete", "return tickets.delete_comment(**args)", &format!(r#" ticket-id="G-1" comment-id="{COMMENT}" expected-revision="3""#), "", json!({"ticket_id":"G-1","comment_id":COMMENT,"expected_revision":3})),
        ticket("link", "return tickets.link(**args)", r#" ticket-id="G-1" expected-revision="3""#, r#"{"targetId":"G-2","targetRevision":4,"kind":"related"}"#, json!({"ticket_id":"G-1","expected_revision":3,"target_id":"G-2","target_revision":4,"kind":"related"})),
        ticket("unlink", "return tickets.unlink(**args)", r#" ticket-id="G-1" expected-revision="3""#, r#"{"targetId":"G-2","targetRevision":4,"kind":"related"}"#, json!({"ticket_id":"G-1","expected_revision":3,"target_id":"G-2","target_revision":4,"kind":"related"})),
        ticket("list", "return tickets.list(**args)", "", r#"{"limit":5,"includeClosed":false}"#, json!({"limit":5,"include_closed":false})),
        ticket("read", "return tickets.read(**args)", r#" ticket-id="G-1""#, r#"{"includeDescription":false,"commentLimit":0}"#, json!({"ticket_id":"G-1","include_description":false,"comment_limit":0})),
        ticket("history", "return tickets.history(**args)", r#" ticket-id="G-1""#, r#"{"limit":5}"#, json!({"ticket_id":"G-1","limit":5})),
    ]
}

fn ticket(
    verb: &str,
    python: &'static str,
    attributes: &str,
    body: &str,
    mut args: Value,
) -> Recipe {
    if !matches!(verb, "list" | "read" | "history") {
        args["idempotency_key"] = json!("synthetic-ref");
    }
    let open = format!("<garcon-ticket-{verb} ref=\"synthetic-ref\"{attributes}");
    Recipe {
        xml: if body.is_empty() {
            format!("{open} />")
        } else {
            format!("{open}>{body}</garcon-ticket-{verb}>")
        },
        python,
        args,
    }
}

fn legacy(xml: &str) -> GarconEdgeCommand {
    let result = extract_garcon_commands(&ChatMessage::Assistant(AssistantMessage {
        timestamp: String::new(),
        content: xml.to_owned(),
        questions: None,
    }))
    .unwrap();
    assert_eq!(result.commands.len(), 1, "{xml}: {:?}", result.issues);
    result.commands.into_iter().next().unwrap()
}

fn expected_call(command: GarconEdgeCommand) -> ScriptCall {
    use garcon_contract::script::{
        ScriptChildTarget, ScriptCreateSchedule, ScriptResumeChat, ScriptSchedule,
        ScriptSendMessage, ScriptStartChat,
    };
    match command {
        GarconEdgeCommand::GetChatId => ScriptCall::ChatId,
        GarconEdgeCommand::SendMessage {
            recipients,
            hide_sender,
            body,
        } => ScriptCall::SendMessage(ScriptSendMessage {
            recipients,
            hide_sender,
            body,
        }),
        GarconEdgeCommand::StartAgent(c) => ScriptCall::StartChildChat(Box::new(ScriptStartChat {
            project_path: None,
            style: Default::default(),
            prompt: c.prompt,
            title: c.title,
            copy_history: c.fork,
            preambles: None,
            tags: vec![],
            endpoint_id: None,
            agent_id: c.agent_id,
            executor_id: c.executor_id,
            provider_id: c.provider_id,
            model: c.model,
            reasoning_effort: c.reasoning_effort,
            permission_mode: None,
            script_permissions: None,
            reference: Some(c.request.reference),
        })),
        GarconEdgeCommand::ResumeAgent(c) => ScriptCall::ResumeChildChat(ScriptResumeChat {
            settings: Default::default(),
            style: Default::default(),
            allow_steer: false,
            chat_id: c.chat_id,
            prompt: c.prompt,
        }),
        GarconEdgeCommand::StopAgent(c) => {
            let target = ScriptChildTarget { chat_id: c.chat_id };
            if c.remove {
                ScriptCall::DeleteChildChat(target)
            } else {
                ScriptCall::StopChildChat(target)
            }
        }
        GarconEdgeCommand::Schedule(c) => ScriptCall::CreateSchedule(ScriptCreateSchedule {
            expected_revision: None,
            definition: ScriptSchedule {
                first_run: c.first_run,
                interval_minutes: c.interval_minutes,
                end_at: c.end_at_utc,
                busy: c.busy_behavior,
                body: c.body,
            },
        }),
        GarconEdgeCommand::Ticket(c) => match *c {
            GarconTicketCommand::Mutation(c) => ScriptCall::TicketWrite {
                idempotency_key: Some(c.reference),
                payload: c.payload,
            },
            GarconTicketCommand::Read(c) => ScriptCall::TicketRead { payload: c.payload },
        },
    }
}

fn fake_host(call: &ScriptCall) -> (ScriptCallResult, Value) {
    use garcon_contract::script::{
        ScriptChatReceipt, ScriptChatTurn, ScriptMessageReceipt, ScriptMessageStatus,
    };
    use garcon_contract::ticket_commands::TicketReadPayload;
    use garcon_contract::tickets::{TicketCollectionVersion, TicketPage, TicketSequencePage};
    let chat_id = garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap();
    let turn = ScriptChatTurn {
        chat_id: chat_id.clone(),
        turn_id: "synthetic-turn".into(),
        delivery: None,
    };
    let version = TicketCollectionVersion {
        store_id: "synthetic-store".into(),
        collection_revision: 8,
    };
    let version_json = json!({"store_id":"synthetic-store","collection_revision":8,"items":[]});
    let metadata =
        |variant: fn(_) -> ScriptCallResult| workspace_answer(variant, json!({"chat_id":CHAT}));
    let schedule_write = |variant: fn(_) -> ScriptCallResult| {
        workspace_answer(variant, json!({"revision":2,"schedule_id":"schedule-1"}))
    };
    let document = |variant: fn(_) -> ScriptCallResult| {
        workspace_answer(
            variant,
            json!({"chat_id":CHAT,"document":"Example","total_bytes":7}),
        )
    };
    match call {
        ScriptCall::SetPreambleData { .. } | ScriptCall::DeletePreambleData { .. } => unreachable!(),
        ScriptCall::ChatId => (
            ScriptCallResult::ChatId {
                chat_id: CHAT.into(),
            },
            json!(CHAT),
        ),
        ScriptCall::StartChat(_) => (
            ScriptCallResult::StartChat(turn),
            json!({"chat_id":CHAT,"turn_id":"synthetic-turn"}),
        ),
        ScriptCall::StartChildChat(_) => (
            ScriptCallResult::StartChildChat(turn),
            json!({"chat_id":CHAT,"turn_id":"synthetic-turn"}),
        ),
        ScriptCall::ReplyParent(_) => workspace_answer(
            ScriptCallResult::ReplyParent,
            json!({"turn_id":"parent-turn","delivery":"started"}),
        ),
        ScriptCall::WatchTurns(_) => workspace_answer(
            ScriptCallResult::WatchTurns,
            json!({"watch_id":"sample-watch"}),
        ),
        ScriptCall::GetTurn(request) => workspace_answer(
            ScriptCallResult::GetTurn,
            json!({"chat_id":request.chat_id,"turn_id":request.turn_id,"status":"completed","text":"Review","next_offset":request.offset.unwrap_or_default()+6,"incomplete":true}),
        ),
        ScriptCall::WatchChildTurns(_) => workspace_answer(
            ScriptCallResult::WatchChildTurns,
            json!({"watch_id":"sample-watch"}),
        ),
        ScriptCall::GetChildTurn(request) => workspace_answer(
            ScriptCallResult::GetChildTurn,
            json!({"chat_id":request.chat_id,"turn_id":request.turn_id,"status":"completed","text":"Review","next_offset":request.offset.unwrap_or_default()+6,"incomplete":true}),
        ),
        ScriptCall::ArchiveChildChat(request) => workspace_answer(
            ScriptCallResult::ArchiveChildChat,
            json!({"chat_id":request.chat_id}),
        ),
        ScriptCall::ResumeChat(request) => workspace_answer(
            ScriptCallResult::ResumeChat,
            json!({"chat_id":request.chat_id,"turn_id":"synthetic-turn","delivery": (if request.allow_steer { "steered" } else { "started" })}),
        ),
        ScriptCall::StopChat(_) => (
            ScriptCallResult::StopChat(ScriptChatReceipt {
                chat_id,
            }),
            json!({"chat_id":CHAT}),
        ),
        ScriptCall::ResumeChildChat(request) => workspace_answer(
            ScriptCallResult::ResumeChildChat,
            json!({"chat_id":request.chat_id,"turn_id":"synthetic-turn","delivery": (if request.allow_steer { "steered" } else { "started" })}),
        ),
        ScriptCall::StopChildChat(_) => (
            ScriptCallResult::StopChildChat(ScriptChatReceipt {
                chat_id,
            }),
            json!({"chat_id":CHAT}),
        ),
        ScriptCall::DeleteChildChat(_) => (
            ScriptCallResult::DeleteChildChat(ScriptChatReceipt {
                chat_id,
            }),
            json!({"chat_id":CHAT}),
        ),
        ScriptCall::SendMessage(request) => (
            ScriptCallResult::SendMessage {
                recipients: request
                    .recipients
                    .iter()
                    .map(|chat_id| ScriptMessageReceipt {
                        chat_id: chat_id.clone(),
                        status: ScriptMessageStatus::Queued,
                    })
                    .collect(),
            },
            Value::Array(request.recipients.iter().map(|chat_id| {
                json!({"chat_id":chat_id,"status":"queued"})
            }).collect()),
        ),
        ScriptCall::TicketWrite { .. } => {
            let receipt = serde_json::from_value(json!({
                "storeId":"synthetic-store","collectionRevision":8,"ticketId":"G-1","revision":4,"status":"open"
            })).unwrap();
            (
                ScriptCallResult::TicketWrite(receipt),
                json!({
                    "store_id":"synthetic-store","collection_revision":8,"ticket_id":"G-1","revision":4,"status":"open"
                }),
            )
        }
        ScriptCall::TicketRead {
            payload: TicketReadPayload::List { .. },
            ..
        } => (
            ScriptCallResult::TicketList(TicketPage {
                version,
                items: vec![],
                next_before_number: None,
            }),
            version_json,
        ),
        ScriptCall::TicketRead {
            payload: TicketReadPayload::History { .. },
            ..
        } => (
            ScriptCallResult::TicketHistory(TicketSequencePage {
                version,
                items: vec![],
                next_before_sequence: None,
            }),
            version_json,
        ),
        ScriptCall::TicketRead {
            payload: TicketReadPayload::Read { .. },
            ..
        } => {
            let detail = serde_json::from_value(json!({
                "storeId":"synthetic-store","collectionRevision":8,
                "ticket":{"id":"G-1","number":1,"revision":4,"title":"Synthetic ticket","project":"Project","status":"open",
                          "priority":2,"labels":[],"createdAt":"2034-01-01T00:00:00Z","updatedAt":"2034-01-01T00:00:00Z",
                          "createdBy":{"kind":"chat","chatId":CHAT,"provenance":"observed"}},
                "links":[],"comments":{"storeId":"synthetic-store","collectionRevision":8,"items":[]}
            })).unwrap();
            (
                ScriptCallResult::TicketRead(Box::new(detail)),
                json!({
                    "store_id":"synthetic-store","collection_revision":8,
                    "ticket":{"id":"G-1","number":1,"revision":4,"title":"Synthetic ticket","project":"Project","status":"open",
                              "priority":2,"labels":[],"created_at":"2034-01-01T00:00:00Z","updated_at":"2034-01-01T00:00:00Z",
                          "created_by":{"kind":"chat","chat_id":CHAT,"provenance":"observed"}},
                    "links":[],"comments":version_json
                }),
            )
        }
        ScriptCall::GetSnippet { .. } => workspace_answer(
            |entry| ScriptCallResult::GetSnippet { entry },
            json!({"kind":"text","id":"id","title":"Review","revision":"rev","alias":null,"content":"Notes","groups":{},"default_arguments":null,"error":null,"automatic":false,"built_in":false}),
        ),
        ScriptCall::CheckScript { source } => workspace_answer(
            |check| ScriptCallResult::CheckScript { check },
            json!({"ok":true,"bytes":source.len(),"name":"Review","groups":{}}),
        ),
        ScriptCall::CreateTextSnippet { .. } => workspace_answer(ScriptCallResult::CreateTextSnippet,json!({"id":"id","title":"Review","alias":null,"revision":"rev"})),
        ScriptCall::CreateScriptSnippet { .. } => workspace_answer(ScriptCallResult::CreateScriptSnippet,json!({"id":"id","title":"Review","alias":null,"revision":"rev"})),
        ScriptCall::UpdateSnippet { .. } => workspace_answer(ScriptCallResult::UpdateSnippet,json!({"id":"id","title":"Review","alias":null,"revision":"rev"})),
        ScriptCall::GetSavedWorkflow(r)=>workspace_answer(ScriptCallResult::GetSavedWorkflow,json!({"workflow_id":r.workflow_id,"name":"Review","inputs":{},"revision":1,"source":"text"})),
        ScriptCall::CreateSavedWorkflow(_)=>workspace_answer(ScriptCallResult::CreateSavedWorkflow,json!({"workflow_id":"id","name":"Review","inputs":{},"revision":1})),
        ScriptCall::UpdateSavedWorkflow(r)=>workspace_answer(ScriptCallResult::UpdateSavedWorkflow,json!({"workflow_id":r.workflow_id,"name":"Review","inputs":{},"revision":1})),
        ScriptCall::DeleteSavedWorkflow(r)=>workspace_answer(ScriptCallResult::DeleteSavedWorkflow,json!({"workflow_id":r.workflow_id,"name":"Review","inputs":{},"revision":1})),
        ScriptCall::ListSavedWorkflows{..}=>workspace_answer(ScriptCallResult::ListSavedWorkflows,json!({"items":[],"total":0})),
        ScriptCall::ListChildWorkflows{..}=>workspace_answer(ScriptCallResult::ListChildWorkflows,json!({"items":[],"total":0})),
        ScriptCall::StartChildWorkflow(_)=>workspace_answer(ScriptCallResult::StartChildWorkflow,json!({"run_id":CHAT})),
        ScriptCall::AnswerChildWorkflow{run_id,..}=>workspace_answer(ScriptCallResult::AnswerChildWorkflow,json!({"run_id":run_id})),
        ScriptCall::RetryChildWorkflow{run_id,..}=>workspace_answer(ScriptCallResult::RetryChildWorkflow,json!({"run_id":run_id})),
        ScriptCall::StopChildWorkflow{run_id}=>workspace_answer(ScriptCallResult::StopChildWorkflow,json!({"run_id":run_id})),
        ScriptCall::GetChildWorkflow{run_id,..}=>workspace_answer(ScriptCallResult::GetChildWorkflow,json!({"run_id":run_id,"name":"Review","status":"running","archived":false,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","questions":[],"steps":[],"chat_ids":[],"total_chats":0,"launches":0,"max_launches":100})),
        ScriptCall::ListChildChats { .. } => workspace_answer(
            ScriptCallResult::ListChildChats,
            json!({"items":[],"total":0}),
        ),
        ScriptCall::ListChats(_) => workspace_answer(
            ScriptCallResult::ListChats,
            json!({"items":[],"total":0}),
        ),
        ScriptCall::SearchTranscripts(request) => {
            let wire = json!({
                "query":request.query,"mode":"page","snippetLimit":request.snippet_limit,
                "results":[],"page":{"offset":request.offset,"limit":request.limit,"total":0,"hasMore":false,"nextOffset":null},
                "index":{"indexedChatCount":1,"pendingChatCount":0,"failedChatCount":0,
                    "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                    "failedChats":[],"failedChatsOmittedCount":0},
                "removedStaleResultCount":0
            });
            let python = json!({
                "query":request.query,"items":[],"total":0,
                "index":{"indexed_chat_count":1,"pending_chat_count":0,"failed_chat_count":0,
                    "unindexed_chat_count":0,"unsupported_chat_count":0,"results_truncated":false,
                    "failed_chats":[],"failed_chats_omitted_count":0},
                "removed_stale_result_count":0
            });
            (ScriptCallResult::SearchTranscripts(Box::new(serde_json::from_value(wire).unwrap())), python)
        }
        ScriptCall::AddRow(row) => workspace_answer(
            ScriptCallResult::AddRow,
            json!({"chat_id":CHAT,"transcript_view_id":"synthetic-view","ordinal":1,"duplicate":row.idempotency_key.is_some()}),
        ),
        ScriptCall::AddChatRow(row) => workspace_answer(
            ScriptCallResult::AddChatRow,
            json!({"chat_id":row.chat_id,"transcript_view_id":"synthetic-view","ordinal":1,"duplicate":row.idempotency_key.is_some()}),
        ),
        ScriptCall::ChatStatus(request) => workspace_answer(
            ScriptCallResult::ChatStatus,
            json!({"chat_id":request.chat_id.as_ref().unwrap_or(&chat_id),"executor_id":"local","agent_id":"codex","phase":"idle","queue_count":0,"queue_paused":false,"pending_requests":[]}),
        ),
        ScriptCall::ListAgents(_) => workspace_answer(
            ScriptCallResult::ListAgents,
            json!({"executor_id":"local","items":[{"agent_id":"codex","label":"Example","permission_modes":["default"],"reasoning_efforts":["none"],"default_model":"example","supports_steering":true,"supports_fork":true}],"total":1}),
        ),
        ScriptCall::ListModels(_) => workspace_answer(
            ScriptCallResult::ListModels,
            json!({"executor_id":"local","items":[{"model":"example","label":"Example","provider_name":"Example provider"}],"total":1}),
        ),
        ScriptCall::ListPreambles(_) => workspace_answer(
            ScriptCallResult::ListPreambles,
            json!({"items":[{"id":"11111111-1111-4111-8111-111111111111","title":"Example","scope":{"type":"global"},"kind":"text","is_default":true}],"total":1}),
        ),
        ScriptCall::ListSchedules(_) => workspace_answer(
            ScriptCallResult::ListSchedules,
            json!({"revision":1,"items":[],"total":0}),
        ),
        ScriptCall::GetSchedule(_) => workspace_answer(
            ScriptCallResult::GetSchedule,
            json!({"revision":1,"schedule_id":"schedule-1","enabled":true,"next_run_at":"2030-01-01T09:00:00.000Z","busy":"skip","body":"Check progress","interval_minutes":60,"end_at":"2030-01-02T09:00:00.000Z"}),
        ),
        ScriptCall::ScheduleHistory(_) => workspace_answer(
            ScriptCallResult::ScheduleHistory,
            json!({"items":[]}),
        ),
        ScriptCall::ForkChat(_) => workspace_answer(
            ScriptCallResult::ForkChat,
            json!({"chat_id":"1700000000000002"}),
        ),
        ScriptCall::AnswerPermission(_) => workspace_answer(ScriptCallResult::AnswerPermission, json!({"chat_id":CHAT})),
        ScriptCall::AnswerQuestion(_) => workspace_answer(ScriptCallResult::AnswerQuestion, json!({"chat_id":CHAT})),
        ScriptCall::RenameChat(_) => metadata(ScriptCallResult::RenameChat),
        ScriptCall::ArchiveChat(_) => metadata(ScriptCallResult::ArchiveChat),
        ScriptCall::UnarchiveChat(_) => metadata(ScriptCallResult::UnarchiveChat),
        ScriptCall::PinChat(_) => metadata(ScriptCallResult::PinChat),
        ScriptCall::UnpinChat(_) => metadata(ScriptCallResult::UnpinChat),
        ScriptCall::SetChatTags(_) => metadata(ScriptCallResult::SetChatTags),
        ScriptCall::CreateSchedule(_) => workspace_answer(ScriptCallResult::CreateSchedule, json!({"schedule_id":"schedule-1","revision":2,"next_run_at":"2034-01-01T00:05:00.000Z"})),
        ScriptCall::UpdateSchedule(_) => schedule_write(ScriptCallResult::UpdateSchedule),
        ScriptCall::EnableSchedule(_) => schedule_write(ScriptCallResult::EnableSchedule),
        ScriptCall::DisableSchedule(_) => schedule_write(ScriptCallResult::DisableSchedule),
        ScriptCall::DeleteSchedule(_) => schedule_write(ScriptCallResult::DeleteSchedule),
        ScriptCall::ExportChat(_) => document(ScriptCallResult::ExportChat),
        ScriptCall::ExportHandoff(_) => document(ScriptCallResult::ExportHandoff),
        ScriptCall::ReadChat(request) => (
            ScriptCallResult::ReadChat(serde_json::from_value(json!({
                "chatId":request.chat_id,"transcriptViewId":"synthetic-view","messages":[],"truncated":false
            })).unwrap()),
            json!({"chat_id":request.chat_id,"transcript_view_id":"synthetic-view","messages":[],"truncated":false}),
        ),
    }
}

fn workspace_answer<T: serde::de::DeserializeOwned>(
    result: fn(T) -> ScriptCallResult,
    value: Value,
) -> (ScriptCallResult, Value) {
    (
        result(serde_json::from_value(value.clone()).unwrap()),
        value,
    )
}

fn python_examples(text: &str) -> impl Iterator<Item = &str> {
    text.split("~~~python\n")
        .skip(1)
        .map(|fence| fence.split_once("\n~~~").expect("closed example fence").0)
}

fn run_recipe(recipe: Recipe) {
    let mut request = ScriptStepRequest {
        version: SCRIPT_VERSION,
        libraries: vec![],
        source: recipe.python.to_owned(),
        profile: ScriptProfile::Interactive {
            chat_data: None,
            args: Some(serde_json::from_value::<ScriptObject>(recipe.args).unwrap()),
        },
        answers: vec![],
    };
    let expected = expected_call(legacy(&recipe.xml));
    assert!(expected.is_valid(), "{}", recipe.xml);
    let interrupt = Interrupt::new();
    let reply = step(&request, &interrupt);
    assert_eq!(
        reply,
        ScriptStepReply::Need {
            chat_data: None,
            index: 0,
            call: expected.clone()
        },
        "{}",
        recipe.xml
    );
    let wire = serde_json::to_vec(&reply).unwrap();
    assert_eq!(
        garcon_js::json::from_slice::<ScriptStepReply>(&wire).unwrap(),
        reply
    );
    let (answer, result) = fake_host(&expected);
    request.answers.push(ScriptAnswer {
        index: 0,
        call_digest: expected.digest().unwrap(),
        outcome: ScriptOutcome::Success(answer),
    });
    let wire = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        garcon_js::json::from_slice::<ScriptStepRequest>(&wire).unwrap(),
        request
    );
    let done = ScriptStepReply::Done {
        result: ScriptReturn::Value(serde_json::from_value::<ScriptValue>(result).unwrap()),
        chat_data: None,
    };
    assert_eq!(step(&request, &interrupt), done, "{}", recipe.xml);
    assert_eq!(step(&request, &interrupt), done);
    for (outcome, code) in [
        (
            ScriptOutcome::Refused {
                message: "Synthetic refusal".into(),
            },
            ScriptErrorCode::HostRefused,
        ),
        (
            ScriptOutcome::Unknown {
                message: "Synthetic uncertainty".into(),
            },
            ScriptErrorCode::HostUnknown,
        ),
    ] {
        request.answers[0].outcome = outcome;
        assert!(
            matches!(step(&request, &interrupt), ScriptStepReply::Failed { code: received, .. } if received == code),
            "{}",
            recipe.xml
        );
    }
}

#[test]
fn twenty_fixed_recipes_match_legacy_typed_calls_and_project_host_results() {
    let recipes = recipes();
    assert_eq!(recipes.len(), 20);
    for recipe in recipes {
        run_recipe(recipe);
    }
}

#[test]
fn max_plain_text_payloads_are_bound_as_data_not_python() {
    let body = "x".repeat(garcon_contract::garcon_commands::GARCON_MESSAGE_BODY_MAX_BYTES);
    run_recipe(Recipe {
        xml: format!(
            "<garcon-send-message to=\"{CHAT}\" hide-sender=\"false\">\n{body}\n</garcon-send-message>"
        ),
        python: "return send_message(args['recipients'], args['body'])",
        args: json!({"recipients":[CHAT],"body":body}),
    });
    let prompt = "p".repeat(garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES);
    run_recipe(Recipe {
        xml: format!("<garcon-start-agent ref=\"long\">{prompt}</garcon-start-agent>"),
        python: "return start_child_chat(prompt=args['prompt'], ref=args['ref'])",
        args: json!({"ref":"long","prompt":prompt}),
    });
}

#[test]
fn every_bundled_script_example_executes_against_a_typed_host() {
    use garcon_contract::script::{ScriptFunction, preamble::render_script_preamble};
    use garcon_contract::script_permissions::{
        ExecutorScriptRules, ScriptPermissions, resolve_script_policy,
    };
    let policy = resolve_script_policy(
        &ExecutorScriptRules::default(),
        &ScriptPermissions::default(),
    );
    let text = render_script_preamble(
        &policy,
        garcon_contract::script::preamble::ScriptAvailability {
            transcript_search: true,
            tickets: true,
        },
    )
    .unwrap();
    let examples: Vec<_> = python_examples(&text).collect();
    let ordinary = || ScriptFunction::all().filter(|function| !function.preamble_only());
    assert_eq!(ordinary().count(), 74);
    assert_eq!(examples.len(), ordinary().count() + 2);
    for function in ordinary() {
        let prefix = format!("return {}(", function.qualified_name());
        assert!(
            examples.iter().any(|source| source.starts_with(&prefix)),
            "{prefix}"
        );
    }
    assert!(text.contains("pending_requests"));
    run_examples(examples);
}

#[test]
fn tickets_list_defaults_match_an_empty_keyword_expansion() {
    let first = |source: &str| {
        step(
            &ScriptStepRequest {
                version: SCRIPT_VERSION,
                libraries: vec![],
                source: source.to_owned(),
                profile: ScriptProfile::Interactive {
                    chat_data: None,
                    args: None,
                },
                answers: vec![],
            },
            &Interrupt::new(),
        )
    };
    let implicit = first("return tickets.list()");
    assert!(matches!(
        implicit,
        ScriptStepReply::Need {
            call: ScriptCall::TicketRead { .. },
            ..
        }
    ));
    assert_eq!(implicit, first("return tickets.list(**{})"));
    run_examples(["return tickets.list()"]);
}

#[test]
fn companion_script_examples_cover_correlated_results_and_explicit_removal() {
    run_examples([
        "return chat_id()",
        "return send_message(['1700000000000001', '1700000000000002'], 'The sample check passed.')",
        "send_message('1700000000000001', 'The sample check passed.')",
        "return start_child_chat(prompt='Review the example changes.', ref='sample-review')",
        "return resume_child_chat('1700000000000001', 'Continue the example review.')",
        "return stop_child_chat('1700000000000001')",
        "return archive_child_chat('1700000000000001')",
        "return delete_child_chat('1700000000000001')",
        "return watch_child_turns([{'chat_id': '1700000000000001', 'turn_id': 'sample-turn'}], ref='sample-watch', type='info', title='Results', collapsible=True)",
        "return get_child_turn({'chat_id': '1700000000000001', 'turn_id': 'sample-turn'}, offset=0)",
        "return add_chat_row('1700000000000002', 'Example progress note', type='info', idempotency_key='sample-note')",
        "return create_schedule(after='15m', body='Check the sample build.')",
        "return create_schedule(every='1h', busy='skip')",
        "return create_schedule(at='2034-01-01T09:00:00Z', every='1d', end_at='2034-01-05T09:00:00Z', body='Check the sample status for {{chat_id}}.')",
        "return tickets.list(ready=True, limit=10)",
        "return tickets.create(title='Preserve example drafts', priority=1, idempotency_key='sample-create')",
        "return tickets.update(ticket_id='G-1', expected_revision=2, patch={'assignee': tickets.clear}, idempotency_key='sample-unassign')",
        "return tickets.history('G-1', limit=5)",
    ]);
}

#[test]
fn companion_checkout_examples_and_results_match_the_contract() {
    use garcon_contract::script_result::{
        ScriptResultEnvelope, ScriptResultStatus, parse_script_result_control,
    };

    let Some(root) = std::env::var_os("GARCON_COMPANION_SKILLS_FIXTURES") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let read = |name| std::fs::read_to_string(root.join(name)).unwrap();
    let protocol = read("script-protocol.md");
    let task = read("garcon-task/SKILL.md");
    let sources = [
        protocol.as_str(),
        &read("garcon-message/SKILL.md"),
        task.as_str(),
        &read("garcon-schedule/SKILL.md"),
        &read("garcon-ticket/SKILL.md"),
    ];
    let examples = sources
        .iter()
        .flat_map(|doc| doc.split("```python\n").skip(1))
        .map(|doc| doc.split_once("\n```").unwrap().0)
        .map(|frame| {
            let message = AssistantMessage {
                timestamp: String::new(),
                content: frame.to_owned(),
                questions: None,
            };
            let extracted = extract_script(&message).unwrap();
            assert!(extracted.before.is_empty());
            assert!(extracted.after.is_empty());
            extracted.source.unwrap().to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(examples.len(), 13);
    run_examples(examples.iter().map(String::as_str));

    let json_example = |doc: &str| {
        let body = doc.split_once("```json\n").unwrap().1;
        body.split_once("\n```").unwrap().0.to_owned()
    };
    let result = json_example(&protocol);
    let notice = format!("<garcon-script-result>\n{result}\n</garcon-script-result>");
    assert!(parse_script_result_control(&notice).is_some());
    assert!(parse_script_result_control(&format!("quoted {notice}")).is_none());
    let parsed = garcon_js::json::from_str::<ScriptResultEnvelope>(&result).unwrap();
    assert_eq!(parsed.status, ScriptResultStatus::Ok);
    assert_eq!(
        parsed.value,
        ScriptReturn::Value(ScriptValue::String(CHAT.into()))
    );
    assert_eq!(
        parsed.to_control_input().unwrap(),
        format!(
            "<garcon-script-result>\n{}\n</garcon-script-result>",
            serde_json::to_string(&parsed).unwrap(),
        )
    );
}

fn run_examples<'a>(examples: impl IntoIterator<Item = &'a str>) {
    for source in examples {
        let mut request = ScriptStepRequest {
            version: SCRIPT_VERSION,
            libraries: vec![],
            source: source.to_owned(),
            profile: ScriptProfile::Interactive {
                chat_data: Some(ScriptObject::new()),
                args: None,
            },
            answers: Vec::new(),
        };
        let interrupt = Interrupt::new();
        if source == "chat_data['checked'] = True" {
            assert_eq!(
                step(&request, &interrupt),
                ScriptStepReply::Done {
                    result: ScriptReturn::Silent,
                    chat_data: Some(ScriptObject::from([(
                        "checked".into(),
                        ScriptValue::Bool(true)
                    )])),
                }
            );
            continue;
        }
        let first = step(&request, &interrupt);
        let ScriptStepReply::Need {
            chat_data: _,
            index: 0,
            call,
        } = first
        else {
            panic!("{source}: {first:?}")
        };
        assert!(call.is_valid(), "{source}: {call:?}");
        let (answer, value) = fake_host(&call);
        request.answers.push(ScriptAnswer {
            index: 0,
            call_digest: call.digest().unwrap(),
            outcome: ScriptOutcome::Success(answer),
        });
        let expected = ScriptStepReply::Done {
            result: if source.starts_with("return ") {
                ScriptReturn::Value(garcon_contract::script::returned_value(value).unwrap())
            } else {
                ScriptReturn::Silent
            },
            chat_data: Some(ScriptObject::new()),
        };
        assert_eq!(step(&request, &interrupt), expected, "{source}");
        assert_eq!(step(&request, &interrupt), expected, "{source}");
        request.answers[0].call_digest = "0".repeat(64);
        assert!(matches!(
            step(&request, &interrupt),
            ScriptStepReply::Failed {
                code: ScriptErrorCode::HistoryMismatch,
                ..
            }
        ));
    }
}
