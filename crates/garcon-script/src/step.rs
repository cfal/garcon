use crate::{Interrupt, calls::parse_call};
use garcon_contract::garcon_workflow_signal::{
    WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
    is_signal_name,
};
use garcon_contract::script::{
    SCRIPT_MAX_CALLS, SCRIPT_MAX_EMITTED_BYTES, SCRIPT_MAX_STEP_BYTES, SCRIPT_MAX_VALUE_BYTES,
    ScriptAnswer, ScriptCall, ScriptCallResult, ScriptErrorCode as Code, ScriptFailureDetail,
    ScriptFunction, ScriptObject, ScriptOutcome, ScriptProfile, ScriptReturn, ScriptSignal,
    ScriptStepReply, ScriptStepRequest, object_is_valid, returned_value, script_encoded_len,
    script_fits_encoded,
};
use garcon_eval_protocol::{
    Argument, Command, DiagnosticCode, EvaluatorPass, Event, HostValue, Method, PassFailure,
    PassInput, PassOutput, Profile,
};
use serde_json::{Value as Json, json};
use std::time::{Duration, Instant};

struct Failure {
    code: Code,
    library_id: Option<String>,
    line: Option<u32>,
    message: String,
    detail: Option<ScriptFailureDetail>,
}

impl Failure {
    fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            library_id: None,
            line: None,
            message: message.into(),
            detail: None,
        }
    }

    fn located(mut self, library_id: Option<String>, line: Option<u32>) -> Self {
        self.library_id = library_id;
        self.line = line;
        self
    }
}

fn stage_signal(
    count: usize,
    encoded_bytes: &mut usize,
    args: Vec<Json>,
) -> Result<ScriptSignal, Failure> {
    let invalid = || {
        Failure::new(
            Code::InvalidArgument,
            "emit_signal requires a valid signal name, item key and record.",
        )
    };
    let too_large = || {
        Failure::new(
            Code::ResultTooLarge,
            "Emitted signals exceed the size or count limits.",
        )
    };
    if count >= WORKFLOW_SIGNALS_PER_MESSAGE_MAX {
        return Err(too_large());
    }
    let Ok([Json::String(name), Json::String(key), value]) = <[Json; 3]>::try_from(args) else {
        return Err(invalid());
    };
    if !is_signal_name(&name) || !is_item_key(&key) {
        return Err(invalid());
    }
    let data: ScriptObject = serde_json::from_value(value).map_err(|_| invalid())?;
    if !script_fits_encoded(&data, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES) {
        return Err(too_large());
    }
    let item = ScriptSignal { name, key, data };
    let separator = usize::from(count != 0);
    let current = *encoded_bytes + separator;
    let max_bytes = SCRIPT_MAX_EMITTED_BYTES.saturating_sub(current);
    *encoded_bytes = current + script_encoded_len(&item, max_bytes).ok_or_else(too_large)?;
    Ok(item)
}

fn replay(call: &ScriptCall, answer: &ScriptAnswer) -> Result<Json, Failure> {
    if call.digest().ok().as_deref() != Some(&answer.call_digest) {
        return Err(Failure::new(
            Code::HistoryMismatch,
            "Script call differs from the recorded answer.",
        ));
    }
    match (&answer.outcome, call) {
        (ScriptOutcome::Success(ScriptCallResult::ChatId { chat_id }), ScriptCall::ChatId)
            if !chat_id.is_empty()
                && chat_id.len() <= 256
                && !chat_id.chars().any(char::is_control) =>
        {
            Ok(Json::String(chat_id.clone()))
        }
        (ScriptOutcome::Success(result), call) => crate::results::answer_value(call, result)
            .and_then(|v| {
                if (matches!(
                    call,
                    ScriptCall::ReadChat(_)
                        | ScriptCall::GetChildWorkflow { .. }
                        | ScriptCall::GetSnippet { .. }
                        | ScriptCall::CheckScript { .. }
                        | ScriptCall::CreateTextSnippet { .. }
                        | ScriptCall::CreateScriptSnippet { .. }
                        | ScriptCall::UpdateSnippet { .. }
                        | ScriptCall::SetPreambleData { .. }
                        | ScriptCall::DeletePreambleData { .. }
                ) || crate::results::plain_data(&v, 0))
                    && script_fits_encoded(&v, SCRIPT_MAX_VALUE_BYTES)
                {
                    Ok(v)
                } else {
                    Err("invalid data")
                }
            })
            .map_err(|_| {
                Failure::new(
                    Code::HistoryMismatch,
                    "Script received an invalid host result.",
                )
            }),
        (ScriptOutcome::Refused { .. }, _) => {
            Err(Failure::new(Code::HostRefused, "Host operation refused."))
        }
        (ScriptOutcome::Unknown { .. }, _) => Err(Failure::new(
            Code::HostUnknown,
            "Host operation outcome unknown.",
        )),
    }
}

enum Fault {
    Program(Failure),
    Service(PassFailure),
}
impl From<Failure> for Fault {
    fn from(e: Failure) -> Self {
        Self::Program(e)
    }
}
impl From<PassFailure> for Fault {
    fn from(e: PassFailure) -> Self {
        Self::Service(e)
    }
}

pub fn step(
    request: &ScriptStepRequest,
    interrupt: &Interrupt,
) -> Result<ScriptStepReply, PassFailure> {
    let seconds = match request.profile {
        ScriptProfile::Interactive { .. } => 10,
        ScriptProfile::EmitOnly => 3,
    };
    let deadline = Instant::now() + Duration::from_secs(seconds);
    step_with(request, interrupt, |profile| {
        garcon_eval_client::open(profile, deadline, interrupt.flag())
    })
}

fn step_with(
    request: &ScriptStepRequest,
    interrupt: &Interrupt,
    open: impl FnOnce(Profile) -> Result<Box<dyn EvaluatorPass>, PassFailure>,
) -> Result<ScriptStepReply, PassFailure> {
    let failure = match run_pass(request, interrupt, open) {
        Ok(reply) if script_fits_encoded(&reply, SCRIPT_MAX_STEP_BYTES) => return Ok(reply),
        Ok(_) => Failure::new(
            Code::ResultTooLarge,
            "Script reply exceeds the encoded size limit.",
        ),
        Err(Fault::Program(e)) => e,
        Err(Fault::Service(e)) => Failure::new(
            match e {
                PassFailure::MemoryLimit => Code::MemoryLimit,
                PassFailure::DeadlineExceeded => Code::DeadlineExceeded,
                PassFailure::Cancelled => Code::Cancelled,
                other => return Err(other),
            },
            "Script evaluation stopped.",
        ),
    };
    Ok(ScriptStepReply::Failed {
        code: failure.code,
        library_id: failure.library_id,
        line: failure.line,
        message: failure.message,
        detail: failure.detail,
    })
}

fn run_pass(
    request: &ScriptStepRequest,
    interrupt: &Interrupt,
    open: impl FnOnce(Profile) -> Result<Box<dyn EvaluatorPass>, PassFailure>,
) -> Result<ScriptStepReply, Fault> {
    request
        .validate()
        .map_err(|(code, message)| Failure::new(code, message))?;
    if interrupt.is_cancelled() {
        return Err(PassFailure::Cancelled.into());
    }
    let input = match &request.profile {
        ScriptProfile::Interactive { args, chat_data } => PassInput::Interactive {
            answered: request.answers.len(),
            libraries: request.libraries.clone(),
            source: request.source.clone(),
            args: args.as_ref().map_or_else(|| json!({}), |v| json!(v)),
            chat_data: chat_data.as_ref().map(|v| json!(v)),
        },
        ScriptProfile::EmitOnly => PassInput::EmitOnly {
            source: request.source.clone(),
        },
    };
    let mut pass = open(input.profile())?;
    let result = evaluate(request, interrupt, pass.as_mut(), input);
    if !matches!(result, Err(Fault::Service(_))) {
        pass.close()?;
    }
    if interrupt.is_cancelled() {
        return Err(PassFailure::Cancelled.into());
    }
    result
}

fn argument(arg: Argument, update: bool) -> Option<Json> {
    let (mut value, clear) = match arg {
        Argument::Data { value } => (value, None),
        Argument::Patch { value, clear } if update && !clear.is_empty() => (value, Some(clear)),
        _ => return None,
    };
    if !crate::results::plain_data(&value, 0)
        || !script_fits_encoded(&value, SCRIPT_MAX_VALUE_BYTES)
    {
        return None;
    }
    if let Some(clear) = clear {
        let patch = value.get_mut("patch")?.as_object_mut()?;
        for key in clear {
            if !matches!(key.as_str(), "assignee" | "parent_id")
                || patch.insert(key, Json::Null).is_some()
            {
                return None;
            }
        }
    }
    Some(value)
}

fn evaluate(
    request: &ScriptStepRequest,
    interrupt: &Interrupt,
    pass: &mut dyn EvaluatorPass,
    input: PassInput,
) -> Result<ScriptStepReply, Fault> {
    let location = |file: &str, line: u32| {
        let id = match file {
            "main.py" => None,
            _ => Some(file.strip_suffix(".py")?),
        };
        request
            .accepts_diagnostic_location(id, Some(line))
            .then(|| (id.map(str::to_owned), Some(line)))
    };
    let mut command = Command::Begin {
        input: Box::new(input),
    };
    let mut items = Vec::new();
    let mut bytes = 2;
    let mut index = 0;
    loop {
        if interrupt.is_cancelled() {
            return Err(PassFailure::Cancelled.into());
        }
        let event = pass.advance(command)?;
        if interrupt.is_cancelled() {
            return Err(PassFailure::Cancelled.into());
        }
        match event {
            Event::Failed { diagnostic: d } => {
                let code = match d.code {
                    DiagnosticCode::Syntax => Code::Syntax,
                    DiagnosticCode::Runtime => Code::Runtime,
                    DiagnosticCode::InvalidArgument => Code::InvalidArgument,
                    DiagnosticCode::InvalidResult => Code::InvalidResult,
                    DiagnosticCode::InvalidChatData => Code::InvalidChatData,
                    DiagnosticCode::DataLimit => Code::ResultTooLarge,
                    DiagnosticCode::MemoryLimit => Code::MemoryLimit,
                    DiagnosticCode::DeadlineExceeded => Code::DeadlineExceeded,
                };
                let (library_id, line) = location(&d.file, d.line).unwrap_or_default();
                let message = match line {
                    Some(line) => {
                        format!(
                            "Python evaluation failed at {}:{line}:{}.",
                            d.file, d.column
                        )
                    }
                    None => "Python evaluation failed in main.py.".into(),
                };
                return Err(Failure {
                    detail: d.detail,
                    ..Failure::new(code, message).located(library_id, line)
                }
                .into());
            }
            Event::Finished { output } => return finish(request, index, *output, items),
            Event::Call { request: proposal } => {
                let id = proposal.call;
                if proposal.receiver.is_some() || id as usize != index + items.len() + 1 {
                    return Err(PassFailure::Protocol.into());
                }
                let (library_id, line) =
                    location(&proposal.file, proposal.line).unwrap_or_default();
                let locate = |mut failure: Failure| {
                    if proposal.file != "main.py"
                        && let Some(n) = line
                    {
                        failure.message = format!(
                            "{} at {}:{n}:{}",
                            failure.message, proposal.file, proposal.column
                        );
                    }
                    failure.located(library_id.clone(), line)
                };
                let invalid =
                    || locate(Failure::new(Code::InvalidArgument, "Invalid script call."));
                let value = match (&request.profile, proposal.method) {
                    (ScriptProfile::Interactive { .. }, Method::Script { name, chat_data }) => {
                        let refused = || {
                            let mut failure =
                                locate(Failure::new(Code::InvalidArgument, "Invalid script call."));
                            if let Some(function) = ScriptFunction::from_qualified_name(&name) {
                                failure.detail = Some(ScriptFailureDetail::Arguments {
                                    function: function.qualified_name().to_owned(),
                                });
                            }
                            failure
                        };
                        if index >= SCRIPT_MAX_CALLS {
                            let mut failure = invalid();
                            failure.detail = Some(ScriptFailureDetail::CallLimit);
                            return Err(failure.into());
                        }
                        let function =
                            ScriptFunction::from_qualified_name(&name).ok_or_else(invalid)?;
                        let [arg]: [Argument; 1] =
                            proposal.args.try_into().map_err(|_| refused())?;
                        let Some(Json::Object(fields)) = argument(arg, name == "tickets.update")
                        else {
                            return Err(refused().into());
                        };
                        let call = parse_call(function, fields, library_id.as_deref())
                            .ok_or_else(refused)?;
                        let Some(answer) = request.answers.get(index) else {
                            return Ok(ScriptStepReply::Need {
                                chat_data: decode_chat_data(chat_data)?,
                                index: index as u32,
                                call,
                            });
                        };
                        index += 1;
                        HostValue::Data {
                            value: replay(&call, answer).map_err(locate)?,
                        }
                    }
                    (ScriptProfile::EmitOnly, Method::Emit {}) => {
                        let args = proposal
                            .args
                            .into_iter()
                            .map(|arg| argument(arg, false))
                            .collect::<Option<_>>()
                            .ok_or_else(invalid)?;
                        items.push(
                            stage_signal(items.len(), &mut bytes, args)
                                .map_err(|e| e.located(None, line))?,
                        );
                        HostValue::Ack {}
                    }
                    _ => return Err(PassFailure::Protocol.into()),
                };
                command = Command::Reply { call: id, value };
            }
            _ => return Err(PassFailure::Protocol.into()),
        }
    }
}

fn decode_chat_data(data: Option<Json>) -> Result<Option<ScriptObject>, Failure> {
    let data = data
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Failure::new(Code::InvalidChatData, "Invalid chat_data dictionary."))?;
    if data.as_ref().is_some_and(|object| !object_is_valid(object)) {
        return Err(Failure::new(
            Code::InvalidChatData,
            "ChatData exceeds limit.",
        ));
    }
    Ok(data)
}

fn finish(
    request: &ScriptStepRequest,
    index: usize,
    output: PassOutput,
    items: Vec<ScriptSignal>,
) -> Result<ScriptStepReply, Fault> {
    if index != request.answers.len() {
        return Err(Failure::new(Code::HistoryMismatch, "Unused script answers.").into());
    }
    match (&request.profile, output) {
        (ScriptProfile::EmitOnly, PassOutput::EmitOnly {}) => {
            Ok(ScriptStepReply::Emitted { items })
        }
        (
            ScriptProfile::Interactive {
                chat_data: initial, ..
            },
            PassOutput::Interactive {
                silent,
                fallthrough,
                value,
                chat_data,
            },
        ) if initial.is_some() == chat_data.is_some()
            && (!(silent || fallthrough) || value.is_null())
            && !(silent && fallthrough) =>
        {
            let result = if silent {
                ScriptReturn::Silent
            } else if fallthrough {
                if request.answers.iter().all(|answer| {
                    matches!(
                        answer.outcome,
                        ScriptOutcome::Success(
                            ScriptCallResult::SendMessage { .. } | ScriptCallResult::ReplyParent(_)
                        )
                    )
                }) {
                    ScriptReturn::Silent
                } else {
                    ScriptReturn::Empty
                }
            } else if value.is_null() {
                ScriptReturn::Null
            } else {
                ScriptReturn::Value(
                    returned_value(value)
                        .map_err(|_| Failure::new(Code::InvalidResult, "Invalid script value."))?,
                )
            };
            let chat_data = decode_chat_data(chat_data)?;
            if !script_fits_encoded(&result, SCRIPT_MAX_VALUE_BYTES) {
                return Err(
                    Failure::new(Code::ResultTooLarge, "Script result exceeds limit.").into(),
                );
            }
            Ok(ScriptStepReply::Done { result, chat_data })
        }
        _ => Err(PassFailure::Protocol.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::script::SCRIPT_VERSION;
    use garcon_eval_protocol::ProposedCall;
    use std::collections::VecDeque;

    struct Stub {
        events: VecDeque<Result<Event, PassFailure>>,
        close: Result<(), PassFailure>,
    }
    impl EvaluatorPass for Stub {
        fn advance(&mut self, _: Command) -> Result<Event, PassFailure> {
            self.events.pop_front().expect("unexpected resume")
        }
        fn close(self: Box<Self>) -> Result<(), PassFailure> {
            self.close
        }
    }

    fn run(
        profile: ScriptProfile,
        events: Vec<Result<Event, PassFailure>>,
        close: Result<(), PassFailure>,
    ) -> Result<ScriptStepReply, PassFailure> {
        let request = ScriptStepRequest {
            libraries: vec![],
            version: SCRIPT_VERSION,
            profile,
            answers: vec![],
            source: "return".into(),
        };
        step_with(&request, &Interrupt::new(), |_| {
            Ok(Box::new(Stub {
                events: events.into(),
                close,
            }))
        })
    }

    fn emit(id: u32, data: Json) -> Event {
        Event::Call {
            request: Box::new(ProposedCall {
                call: id,
                file: "main.py".into(),
                line: 1,
                column: 1,
                receiver: None,
                method: Method::Emit {},
                args: [json!("finding"), json!("F1"), data]
                    .map(|value| Argument::Data { value })
                    .into(),
            }),
        }
    }

    #[test]
    fn bad_close_overrides_diagnostics_completed_state_and_host_requests() {
        let diagnostic = Event::Failed {
            diagnostic: garcon_eval_protocol::EvalDiagnostic {
                code: DiagnosticCode::Syntax,
                file: "main.py".into(),
                line: 1,
                column: 1,
                message: "synthetic".into(),
                detail: None,
            },
        };
        let done = Event::Finished {
            output: Box::new(PassOutput::Interactive {
                silent: false,
                fallthrough: false,
                value: json!(true),
                chat_data: Some(json!({"saved":true})),
            }),
        };
        let need = Event::Call {
            request: Box::new(ProposedCall {
                call: 1,
                file: "main.py".into(),
                line: 1,
                column: 1,
                receiver: None,
                method: Method::Script {
                    chat_data: None,
                    name: "chat_id".into(),
                },
                args: vec![Argument::Data { value: json!({}) }],
            }),
        };
        let interactive = ScriptProfile::Interactive {
            args: None,
            chat_data: Some(Default::default()),
        };
        for failure in [PassFailure::Crash, PassFailure::Protocol, PassFailure::Io] {
            for event in [&diagnostic, &done, &need] {
                assert_eq!(
                    run(interactive.clone(), vec![Ok(event.clone())], Err(failure)),
                    Err(failure)
                );
            }
            for last in [diagnostic.clone(), emit(2, json!([]))] {
                assert_eq!(
                    run(
                        ScriptProfile::EmitOnly,
                        vec![Ok(emit(1, json!({}))), Ok(last)],
                        Err(failure)
                    ),
                    Err(failure)
                );
            }
        }
    }

    #[test]
    fn generated_positions_do_not_escape_the_source() {
        for (position, expected) in [(0, None), (1, Some(1)), (2, None), (u32::MAX, None)] {
            let diagnostic = garcon_eval_protocol::EvalDiagnostic {
                code: DiagnosticCode::InvalidChatData,
                file: "main.py".into(),
                line: position,
                column: 1,
                message: "synthetic".into(),
                detail: None,
            };
            let reply = run(
                ScriptProfile::Interactive {
                    args: None,
                    chat_data: Some(ScriptObject::new()),
                },
                vec![Ok(Event::Failed { diagnostic })],
                Ok(()),
            )
            .unwrap();
            assert!(
                matches!(reply,ScriptStepReply::Failed{code:Code::InvalidChatData,detail:None,library_id:None,line,ref message} if line==expected && !message.contains("synthetic") && message.contains("main.py:")==expected.is_some())
            );
            let mut event = emit(1, json!([]));
            if let Event::Call { request } = &mut event {
                request.line = position
            }
            let reply = run(ScriptProfile::EmitOnly, vec![Ok(event)], Ok(())).unwrap();
            assert!(
                matches!(reply,ScriptStepReply::Failed{code:Code::InvalidArgument,detail:None,line,..} if line==expected)
            );
        }
    }

    #[test]
    fn every_diagnostic_code_and_detail_reaches_the_step_reply() {
        use garcon_contract::script::ScriptErrorCode;
        for (given, expected) in [
            (DiagnosticCode::Syntax, ScriptErrorCode::Syntax),
            (DiagnosticCode::Runtime, ScriptErrorCode::Runtime),
            (
                DiagnosticCode::InvalidArgument,
                ScriptErrorCode::InvalidArgument,
            ),
            (
                DiagnosticCode::InvalidResult,
                ScriptErrorCode::InvalidResult,
            ),
            (
                DiagnosticCode::InvalidChatData,
                ScriptErrorCode::InvalidChatData,
            ),
            (DiagnosticCode::DataLimit, ScriptErrorCode::ResultTooLarge),
            (DiagnosticCode::MemoryLimit, ScriptErrorCode::MemoryLimit),
            (
                DiagnosticCode::DeadlineExceeded,
                ScriptErrorCode::DeadlineExceeded,
            ),
        ] {
            let diagnostic = garcon_eval_protocol::EvalDiagnostic {
                code: given,
                file: "main.py".into(),
                line: 1,
                column: 1,
                message: "child text".into(),
                detail: Some(ScriptFailureDetail::ValueType {
                    name: "range".into(),
                    key: false,
                }),
            };
            let reply = run(
                ScriptProfile::Interactive {
                    args: None,
                    chat_data: Some(ScriptObject::new()),
                },
                vec![Ok(Event::Failed { diagnostic })],
                Ok(()),
            )
            .unwrap();
            assert_eq!(
                reply,
                ScriptStepReply::Failed {
                    code: expected,
                    library_id: None,
                    line: Some(1),
                    message: "Python evaluation failed at main.py:1:1.".into(),
                    detail: Some(ScriptFailureDetail::ValueType {
                        name: "range".into(),
                        key: false
                    }),
                }
            );
        }
    }

    #[test]
    fn invalid_prefix_or_version_never_opens_an_evaluator() {
        let mut request = ScriptStepRequest {
            libraries: vec![],
            version: 1,
            profile: ScriptProfile::Interactive {
                args: None,
                chat_data: None,
            },
            answers: vec![],
            source: "return chat_id()".into(),
        };
        let reject = |request: &ScriptStepRequest, code, message: &str| {
            let reply = step_with(request, &Interrupt::new(), |_| {
                panic!("unexpected admission")
            });
            assert_eq!(
                reply,
                Ok(ScriptStepReply::Failed {
                    code,
                    library_id: None,
                    line: None,
                    message: message.into(),
                    detail: None,
                })
            );
        };
        request.answers.push(ScriptAnswer {
            index: 1,
            call_digest: ScriptCall::ChatId.digest().unwrap(),
            outcome: ScriptOutcome::Unknown {
                message: "x".repeat(SCRIPT_MAX_VALUE_BYTES),
            },
        });
        reject(
            &request,
            Code::UnsupportedVersion,
            "Unknown script semantics version.",
        );
        request.version = SCRIPT_VERSION;
        reject(
            &request,
            Code::HistoryMismatch,
            "Script answer prefix has an invalid index or digest.",
        );
        request.profile = ScriptProfile::EmitOnly;
        reject(
            &request,
            Code::InvalidArgument,
            "Emit-only scripts cannot replay host answers.",
        );
    }

    #[test]
    fn staged_signals_never_survive_protocol_loss_or_invalid_content() {
        for failure in [
            PassFailure::Busy,
            PassFailure::Unavailable,
            PassFailure::Protocol,
            PassFailure::Io,
            PassFailure::Crash,
        ] {
            assert_eq!(
                run(
                    ScriptProfile::EmitOnly,
                    vec![Ok(emit(1, json!({}))), Err(failure)],
                    Ok(())
                ),
                Err(failure)
            );
            assert_eq!(
                run(
                    ScriptProfile::EmitOnly,
                    vec![
                        Ok(emit(1, json!({}))),
                        Ok(Event::Finished {
                            output: Box::new(PassOutput::EmitOnly {})
                        })
                    ],
                    Err(failure)
                ),
                Err(failure)
            );
        }
        assert!(matches!(
            run(
                ScriptProfile::EmitOnly,
                vec![Ok(emit(1, json!({}))), Ok(emit(2, json!([])))],
                Ok(())
            ),
            Ok(ScriptStepReply::Failed {
                code: Code::InvalidArgument,
                ..
            })
        ));
    }

    #[test]
    fn contradictory_return_or_unrequested_state_is_a_protocol_fault() {
        for (silent, value, chat_data) in
            [(true, json!(1), None), (true, Json::Null, Some(json!({})))]
        {
            assert_eq!(
                run(
                    ScriptProfile::Interactive {
                        args: None,
                        chat_data: None
                    },
                    vec![Ok(Event::Finished {
                        output: Box::new(PassOutput::Interactive {
                            silent,
                            fallthrough: false,
                            value,
                            chat_data
                        })
                    })],
                    Ok(())
                ),
                Err(PassFailure::Protocol)
            );
        }
    }

    #[test]
    fn only_explicit_ticket_clears_can_insert_null() {
        let patch = |value, clear: Vec<&str>| Argument::Patch {
            value,
            clear: clear.into_iter().map(str::to_owned).collect(),
        };
        let fields = json!({"patch":{}});
        assert_eq!(
            argument(patch(fields.clone(), vec!["parent_id"]), true).unwrap(),
            json!({"patch":{"parent_id":null}})
        );
        assert!(argument(patch(fields.clone(), vec!["assignee"]), false).is_none());
        assert!(argument(patch(fields.clone(), vec!["title"]), true).is_none());
        assert!(argument(patch(fields, vec!["parent_id", "parent_id"]), true).is_none());
        assert!(
            argument(
                Argument::Data {
                    value: json!({"patch":{"assignee":null}})
                },
                true
            )
            .is_none()
        );
    }
}
