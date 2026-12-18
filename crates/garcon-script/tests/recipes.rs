use garcon_contract::chat_types::AssistantMessage;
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
    expected: ScriptCall,
    python: &'static str,
    args: Value,
}

fn recipes() -> Vec<Recipe> {
    vec![
        Recipe { expected: ScriptCall::ChatId, python: "return chat_id()", args: json!({}) },
        Recipe {
            expected: serde_json::from_value(json!({"kind":"send_message","recipients":[CHAT],"body":"A & B < C","hide_sender":true})).unwrap(),
            python: "return send_message(args['recipients'], args['body'], hide_sender=args['hide_sender'])",
            args: json!({"recipients":[CHAT],"body":"A & B < C","hide_sender":true}),
        },
        Recipe {
            expected: serde_json::from_value(json!({"kind":"start_chat","prompt":"Check A & B.","ref":"start-1","notify":true,"copy_history":true,"agent_id":"claude","model":"synthetic"})).unwrap(),
            python: "return start_chat(args['prompt'], ref=args['ref'], notify=args['notify'], copy_history=args['copy_history'], agent_id=args['agent_id'], model=args['model'])",
            args: json!({"prompt":"Check A & B.","ref":"start-1","notify":true,"copy_history":true,"agent_id":"claude","model":"synthetic"}),
        },
        Recipe {
            expected: serde_json::from_value(json!({"kind":"resume_chat","chat_id":CHAT,"prompt":"Continue.","notify":false,"ref":"resume-1"})).unwrap(),
            python: "return resume_chat(args['chat_id'], args['prompt'], notify=args['notify'], ref=args['ref'])",
            args: json!({"chat_id":CHAT,"prompt":"Continue.","notify":false,"ref":"resume-1"}),
        },
        Recipe {
            expected: serde_json::from_value(json!({"kind":"delete_chat","chat_id":CHAT})).unwrap(),
            python: "return delete_chat(args['chat_id'])",
            args: json!({"chat_id":CHAT}),
        },
        Recipe {
            expected: serde_json::from_value(json!({"kind":"create_schedule","definition":{"first_run":{"type":"after","minutes":5},"interval_minutes":10,"end_at":"2035-01-01T00:00:00.000Z","busy":"skip","body":"Check again."}})).unwrap(),
            python: "return create_schedule(after=args['after'], every=args['every'], end_at=args['end_at'], busy=args['busy'], body=args['body'])",
            args: json!({"after":"5m","every":"10m","end_at":"2035-01-01T00:00:00Z","busy":"skip","body":"Check again."}),
        },
        ticket_write(
            "return tickets.create(**args)",
            json!({"title":"Synthetic ticket","labels":["sample"]}),
            json!({"action":"create","input":{"title":"Synthetic ticket","labels":["sample"]}}),
        ),
        ticket_write(
            "args['patch']['parent_id'] = tickets.clear\nreturn tickets.update(**args)",
            json!({"ticket_id":"G-1","expected_revision":3,"patch":{"title":"Updated"}}),
            json!({"action":"update","ticketId":"G-1","expectedRevision":3,"patch":{"title":"Updated","parentId":null}}),
        ),
        ticket_write(
            "return tickets.claim(**args)",
            json!({"ticket_id":"G-1","expected_revision":3}),
            json!({"action":"claim","ticketId":"G-1","expectedRevision":3}),
        ),
        ticket_write(
            "return tickets.release(**args)",
            json!({"ticket_id":"G-1","expected_revision":3}),
            json!({"action":"release","ticketId":"G-1","expectedRevision":3}),
        ),
        ticket_write(
            "return tickets.reopen(**args)",
            json!({"ticket_id":"G-1","expected_revision":3}),
            json!({"action":"reopen","ticketId":"G-1","expectedRevision":3}),
        ),
        ticket_write(
            "return tickets.close(**args)",
            json!({"ticket_id":"G-1","expected_revision":3,"resolution":"done","comment":"Synthetic resolution."}),
            json!({"action":"close","ticketId":"G-1","expectedRevision":3,"resolution":"done","comment":"Synthetic resolution."}),
        ),
        ticket_write(
            "return tickets.comment(**args)",
            json!({"ticket_id":"G-1","body":"Synthetic note."}),
            json!({"action":"comment","ticketId":"G-1","body":"Synthetic note."}),
        ),
        ticket_write(
            "return tickets.edit_comment(**args)",
            json!({"ticket_id":"G-1","comment_id":COMMENT,"expected_revision":3,"body":"Synthetic edit."}),
            json!({"action":"comment-edit","ticketId":"G-1","commentId":COMMENT,"expectedRevision":3,"body":"Synthetic edit."}),
        ),
        ticket_write(
            "return tickets.delete_comment(**args)",
            json!({"ticket_id":"G-1","comment_id":COMMENT,"expected_revision":3}),
            json!({"action":"comment-delete","ticketId":"G-1","commentId":COMMENT,"expectedRevision":3}),
        ),
        ticket_write(
            "return tickets.link(**args)",
            json!({"ticket_id":"G-1","expected_revision":3,"target_id":"G-2","target_revision":4,"kind":"related"}),
            json!({"action":"link","ticketId":"G-1","expectedRevision":3,"targetId":"G-2","targetRevision":4,"kind":"related"}),
        ),
        ticket_write(
            "return tickets.unlink(**args)",
            json!({"ticket_id":"G-1","expected_revision":3,"target_id":"G-2","target_revision":4,"kind":"related"}),
            json!({"action":"unlink","ticketId":"G-1","expectedRevision":3,"targetId":"G-2","targetRevision":4,"kind":"related"}),
        ),
        ticket_read(
            "return tickets.list(**args)",
            json!({"limit":5,"include_closed":false}),
            json!({"action":"list","query":{"limit":5,"includeClosed":false}}),
        ),
        ticket_read(
            "return tickets.read(**args)",
            json!({"ticket_id":"G-1","include_description":false,"comment_limit":0}),
            json!({"action":"read","query":{"ticketId":"G-1","includeDescription":false,"commentLimit":0}}),
        ),
        ticket_read(
            "return tickets.history(**args)",
            json!({"ticket_id":"G-1","limit":5}),
            json!({"action":"history","query":{"ticketId":"G-1","limit":5}}),
        ),
    ]
}

fn ticket_write(python: &'static str, args: Value, payload: Value) -> Recipe {
    ticket("ticket_write", python, args, payload)
}

fn ticket_read(python: &'static str, args: Value, payload: Value) -> Recipe {
    ticket("ticket_read", python, args, payload)
}

fn ticket(kind: &str, python: &'static str, mut args: Value, payload: Value) -> Recipe {
    const REFERENCE: &str = "synthetic-ref";
    args["ref"] = json!(REFERENCE);
    Recipe {
        expected: serde_json::from_value(json!({
            "kind": kind,
            "ref": REFERENCE,
            "payload": payload,
        }))
        .unwrap(),
        python,
        args,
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
    let metadata = |variant: fn(_) -> ScriptCallResult| {
        workspace_answer(variant, json!({"chat_id":CHAT,"success":true}))
    };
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
        ScriptCall::ResumeChat(request) if request.allow_steer => (
            ScriptCallResult::ResumeChat(ScriptChatTurn {
                chat_id: request.chat_id.clone(),
                delivery: Some("steered".into()),
                ..turn
            }),
            json!({"chat_id":request.chat_id,"turn_id":"synthetic-turn","delivery":"steered"}),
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
            json!({"chat_id":request.chat_id,"turn_id":request.turn_id,"status":"completed","text":"Review","next_offset":request.offset.unwrap_or_default()+6,"best_effort":true}),
        ),
        ScriptCall::RetireChild(request) => workspace_answer(
            ScriptCallResult::RetireChild,
            json!({"chat_id":request.chat_id}),
        ),
        ScriptCall::ResumeChat(_) => (
            ScriptCallResult::ResumeChat(turn),
            json!({"chat_id":CHAT,"turn_id":"synthetic-turn"}),
        ),
        ScriptCall::StopChat(_) => (
            ScriptCallResult::StopChat(ScriptChatReceipt {
                chat_id,
            }),
            json!({"chat_id":CHAT}),
        ),
        ScriptCall::DeleteChat(_) => (
            ScriptCallResult::DeleteChat(ScriptChatReceipt {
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
        ScriptCall::ListChildren { limit, offset } => {
            let page = page(*limit, *offset);
            (ScriptCallResult::ListChildren(serde_json::from_value(page.0).unwrap()), page.1)
        }
        ScriptCall::ListChats(request) => {
            let page = page(request.limit, request.offset);
            (ScriptCallResult::ListChats(serde_json::from_value(page.0).unwrap()), page.1)
        }
        ScriptCall::SearchTranscripts(request) => {
            let (mut wire_page, python_page) = page(request.limit, request.offset);
            wire_page["page"]["nextOffset"] = Value::Null;
            let wire = json!({
                "query":request.query,"mode":"page","snippetLimit":request.snippet_limit,
                "results":[],"page":wire_page["page"],
                "index":{"indexedChatCount":1,"pendingChatCount":0,"failedChatCount":0,
                    "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                    "failedChats":[],"failedChatsOmittedCount":0},
                "removedStaleResultCount":0
            });
            let python = json!({
                "query":request.query,"results":[],"page":python_page["page"],
                "index":{"indexed_chat_count":1,"pending_chat_count":0,"failed_chat_count":0,
                    "unindexed_chat_count":0,"unsupported_chat_count":0,"results_truncated":false,
                    "failed_chats":[],"failed_chats_omitted_count":0},
                "removed_stale_result_count":0
            });
            (ScriptCallResult::SearchTranscripts(Box::new(serde_json::from_value(wire).unwrap())), python)
        }
        ScriptCall::AddRow(row) => workspace_answer(
            ScriptCallResult::AddRow,
            json!({"chat_id":row.chat_id.as_ref().map_or(CHAT, |id| id.as_str()),"transcript_view_id":"synthetic-view","ordinal":1,"duplicate":false}),
        ),
        ScriptCall::ChatStatus(_) => workspace_answer(
            ScriptCallResult::ChatStatus,
            json!({"chat_id":CHAT,"executor_id":"local","agent_id":"codex","phase":"idle","queue_count":0,"queue_paused":false}),
        ),
        ScriptCall::ListAgents(_) => workspace_answer(
            ScriptCallResult::ListAgents,
            json!({"executor_id":"local","items":[{"agent_id":"codex","label":"Example"}]}),
        ),
        ScriptCall::ListModels(_) => workspace_answer(
            ScriptCallResult::ListModels,
            json!({"executor_id":"local","items":[{"model":"example","label":"Example"}]}),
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

fn page(limit: u32, offset: u64) -> (Value, Value) {
    (
        json!({"items":[],"page":{"limit":limit,"offset":offset,"total":0,"hasMore":false}}),
        json!({"items":[],"page":{"limit":limit,"offset":offset,"total":0,"has_more":false}}),
    )
}

fn run_recipe(recipe: Recipe) {
    let mut request = ScriptStepRequest {
        version: SCRIPT_VERSION,
        libraries: vec![],
        source: recipe.python.to_owned(),
        profile: ScriptProfile::Interactive {
            persist: None,
            args: Some(serde_json::from_value::<ScriptObject>(recipe.args).unwrap()),
        },
        answers: vec![],
    };
    let expected = recipe.expected;
    assert!(expected.is_valid(), "{}", recipe.python);
    let interrupt = Interrupt::new();
    let reply = step(&request, &interrupt);
    assert_eq!(
        reply,
        ScriptStepReply::Need {
            index: 0,
            call: expected.clone()
        },
        "{}",
        recipe.python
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
        persist: None,
    };
    assert_eq!(step(&request, &interrupt), done, "{}", recipe.python);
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
            recipe.python
        );
    }
}

#[test]
fn twenty_fixed_recipes_match_typed_calls_and_project_host_results() {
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
        expected: serde_json::from_value(json!({
            "kind":"send_message","recipients":[CHAT],"body":body,"hide_sender":false
        }))
        .unwrap(),
        python: "return send_message(args['recipients'], args['body'])",
        args: json!({"recipients":[CHAT],"body":body}),
    });
    let prompt = "p".repeat(garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES);
    run_recipe(Recipe {
        expected: serde_json::from_value(json!({
            "kind":"start_chat","ref":"long","prompt":prompt,"notify":true
        }))
        .unwrap(),
        python: "return start_chat(prompt=args['prompt'], ref=args['ref'], notify=args['notify'])",
        args: json!({"ref":"long","prompt":prompt,"notify":true}),
    });
}

#[test]
fn start_and_resume_validate_prompt_bytes_and_references() {
    let limit = garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES;
    let prompt = "é".repeat(limit / 2);
    for mut call in [
        json!({"kind":"start_chat","prompt":prompt,"ref":"sample"}),
        json!({"kind":"resume_chat","chat_id":CHAT,"prompt":prompt,"notify":false,"ref":"sample"}),
    ] {
        let valid = |value: &Value| {
            serde_json::from_value::<ScriptCall>(value.clone())
                .unwrap()
                .is_valid()
        };
        assert!(valid(&call));
        call["prompt"] = json!(format!("{prompt}x"));
        assert!(!valid(&call));
        call["prompt"] = json!("Continue.");
        call["ref"] = json!("_invalid");
        assert!(!valid(&call));
    }
}

#[test]
fn every_bundled_script_example_executes_against_a_typed_host() {
    use garcon_contract::script::{ScriptFunction, preamble::render_script_preamble};
    use garcon_contract::script_permissions::{
        EffectiveScriptRule, ScriptPermissionKey, ScriptPermissionValue, ScriptTurnProfile,
    };
    let policy = ScriptPermissionKey::ALL
        .into_iter()
        .map(|key| {
            (
                key,
                EffectiveScriptRule {
                    value: ScriptPermissionValue::Allow,
                    global_value: ScriptPermissionValue::Allow,
                    constraint: None,
                },
            )
        })
        .collect();
    let text = render_script_preamble(
        &policy,
        ScriptTurnProfile::Interactive,
        &ScriptPermissionKey::ALL,
    )
    .unwrap();
    let examples: Vec<_> = text
        .split("~~~python\n")
        .skip(1)
        .map(|fence| fence.split_once("\n~~~").unwrap().0)
        .collect();
    assert_eq!(ScriptFunction::all().count(), 49);
    assert_eq!(examples.len(), ScriptFunction::all().count() + 5);
    for function in ScriptFunction::all() {
        let prefix = format!("return {}(", function.qualified_name());
        assert!(
            examples.iter().any(|source| source.starts_with(&prefix)),
            "{prefix}"
        );
    }
    assert!(text.contains("include=['tool-calls']"));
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
                    persist: None,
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
fn read_chat_example_replays_without_detail_permission() {
    use garcon_contract::script::preamble::render_script_preamble;
    use garcon_contract::script_permissions::{
        ExecutorScriptLimits, ScriptDefaults, ScriptPermissionKey as Key,
        ScriptPermissionValue as Value, ScriptPermissions, ScriptTurnProfile,
        resolve_script_policy,
    };

    let profile = ScriptTurnProfile::Interactive;
    let supported = [Key::ReadChat, Key::ReadChatDetails];
    let render = |details| {
        let defaults = ScriptDefaults::try_from(std::collections::BTreeMap::from([
            (Key::ReadChat, Value::Allow),
            (Key::ReadChatDetails, details),
        ]))
        .unwrap();
        let policy = resolve_script_policy(
            true,
            &defaults,
            &ScriptPermissions::default(),
            ExecutorScriptLimits {
                allow_workspace_reads: true,
            },
            profile,
        );
        render_script_preamble(&policy, profile, &supported).unwrap()
    };
    let basic = render(Value::Deny);
    assert!(!basic.contains("include="));
    let source = basic
        .split_once("~~~python\n")
        .unwrap()
        .1
        .split_once("\n~~~")
        .unwrap()
        .0;
    assert!(source.starts_with("return read_chat("));
    run_examples([source]);
    let detailed = render(Value::Ask);
    assert!(detailed.contains(source));
    assert!(detailed.contains("include=['tool-calls']"));
    assert_eq!(detailed.matches("asks for approval first").count(), 1);
}

#[test]
fn companion_script_examples_cover_correlated_results_and_explicit_removal() {
    run_examples([
        "return chat_id()",
        "return send_message(['1700000000000001', '1700000000000002'], 'The sample check passed.')",
        "send_message('1700000000000001', 'The sample check passed.')",
        "return start_chat(prompt='Review the example changes.', notify=True, ref='sample-review')",
        "return resume_chat('1700000000000001', 'Continue the example review.', notify=True, ref='sample-follow-up')",
        "return stop_chat('1700000000000001')",
        "return delete_chat('1700000000000001')",
        "return create_schedule(after='15m', body='Check the sample build.')",
        "return create_schedule(every='1h', busy='skip')",
        "return create_schedule(at='2034-01-01T09:00:00Z', every='1d', end_at='2034-01-05T09:00:00Z', body='Check the sample status for {{chat_id}}.')",
        "return tickets.list(ready=True, limit=10)",
        "return tickets.create(title='Preserve example drafts', priority=1, ref='sample-create')",
        "return tickets.update(ticket_id='G-1', expected_revision=2, patch={'assignee': tickets.clear}, ref='sample-unassign')",
    ]);
}

#[test]
fn companion_checkout_examples_and_results_match_the_contract() {
    use garcon_contract::script_result::{
        ScriptResultEnvelope, ScriptResultStatus, parse_script_child_result_notice,
        parse_script_result_notice,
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
            assert!(extracted.remainder.is_empty());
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
    assert!(parse_script_result_notice(&notice).is_some());
    assert!(parse_script_result_notice(&format!("quoted {notice}")).is_none());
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

    let child = json_example(&task);
    let notice = format!("<garcon-child-result>\n{child}\n</garcon-child-result>");
    assert!(parse_script_child_result_notice(&notice).is_some());
    assert!(
        parse_script_child_result_notice(&notice.replace("\"callIndex\": 0", "\"callIndex\": 16"))
            .is_none()
    );
}

fn run_examples<'a>(examples: impl IntoIterator<Item = &'a str>) {
    for source in examples {
        let mut request = ScriptStepRequest {
            version: SCRIPT_VERSION,
            libraries: vec![],
            source: source.to_owned(),
            profile: ScriptProfile::Interactive {
                persist: Some(ScriptObject::new()),
                args: None,
            },
            answers: Vec::new(),
        };
        let interrupt = Interrupt::new();
        if source == "persist['checked'] = True" {
            assert_eq!(
                step(&request, &interrupt),
                ScriptStepReply::Done {
                    result: ScriptReturn::Silent,
                    persist: Some(ScriptObject::from([(
                        "checked".into(),
                        ScriptValue::Bool(true)
                    )])),
                }
            );
            continue;
        }
        let first = step(&request, &interrupt);
        let ScriptStepReply::Need { index: 0, call } = first else {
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
                ScriptReturn::Value(serde_json::from_value(value).unwrap())
            } else {
                ScriptReturn::Silent
            },
            persist: Some(ScriptObject::new()),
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
