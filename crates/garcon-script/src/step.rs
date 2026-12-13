use crate::{Interrupt, calls::parse_call};
use garcon_contract::garcon_workflow_signal::{
    WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
    is_signal_name,
};
use garcon_contract::script::{
    SCRIPT_MAX_CALLS, SCRIPT_MAX_EMITTED_BYTES, SCRIPT_MAX_PREFIX_BYTES, SCRIPT_MAX_SOURCE_BYTES,
    SCRIPT_MAX_STEP_BYTES, SCRIPT_MAX_VALUE_BYTES, SCRIPT_VERSION, ScriptAnswer, ScriptCall,
    ScriptCallResult, ScriptErrorCode as Code, ScriptFunction, ScriptObject, ScriptOutcome,
    ScriptProfile, ScriptReturn, ScriptSignal, ScriptStepReply, ScriptStepRequest,
    object_depth_is_valid, script_encoded_len, script_fits_encoded,
};
use garcon_eval_protocol::{
    Argument, Command, DiagnosticCode, EvaluatorPass, Event, HostValue, Method, PassFailure,
    PassInput, PassOutput, Profile,
};
use serde_json::{Value as Json, json};
use std::time::{Duration, Instant};
struct Failure {
    code: Code,
    line: Option<u32>,
    message: String,
}

impl Failure {
    fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            line: None,
            message: message.into(),
        }
    }

    fn located(mut self, line: Option<u32>) -> Self {
        self.line = line;
        self
    }
}
fn validate_request(request: &ScriptStepRequest) -> Result<(), Failure> {
    if request.version != SCRIPT_VERSION {
        return Err(Failure::new(
            Code::UnsupportedVersion,
            "Unknown script semantics version.",
        ));
    }
    if request.source.len() > SCRIPT_MAX_SOURCE_BYTES || request.answers.len() > SCRIPT_MAX_CALLS {
        return Err(Failure::new(
            Code::InvalidArgument,
            "Script source or answer count exceeds the limit.",
        ));
    }
    match &request.profile {
        ScriptProfile::Interactive { persist, args } => {
            for object in persist.iter().chain(args) {
                if !object_depth_is_valid(object)
                    || !script_fits_encoded(object, SCRIPT_MAX_VALUE_BYTES)
                {
                    return Err(Failure::new(
                        Code::InvalidArgument,
                        "Script state or arguments exceed the data limits.",
                    ));
                }
            }
        }
        ScriptProfile::EmitOnly if !request.answers.is_empty() => {
            return Err(Failure::new(
                Code::InvalidArgument,
                "Emit-only scripts cannot replay host answers.",
            ));
        }
        ScriptProfile::EmitOnly => {}
    }
    for (index, answer) in request.answers.iter().enumerate() {
        if usize::try_from(answer.index).ok() != Some(index)
            || answer.call_digest.len() != 64
            || !answer
                .call_digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::new(
                Code::HistoryMismatch,
                "Script answer prefix has an invalid index or digest.",
            ));
        }
        if !script_fits_encoded(&answer.outcome, SCRIPT_MAX_VALUE_BYTES) {
            return Err(Failure::new(
                Code::InvalidArgument,
                "Script answer exceeds the size limit.",
            ));
        }
    }
    if !script_fits_encoded(&request.answers, SCRIPT_MAX_PREFIX_BYTES)
        || !script_fits_encoded(request, SCRIPT_MAX_STEP_BYTES)
    {
        return Err(Failure::new(
            Code::InvalidArgument,
            "Script request exceeds the encoded size limit.",
        ));
    }
    Ok(())
}

fn stage_signal(
    count: usize,
    encoded_bytes: &mut usize,
    mut args: std::collections::VecDeque<Json>,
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
    if args.len() != 3 {
        return Err(invalid());
    }
    let Some(Json::String(name)) = args.pop_front() else {
        return Err(invalid());
    };
    let Some(Json::String(key)) = args.pop_front() else {
        return Err(invalid());
    };
    if !is_signal_name(&name) || !is_item_key(&key) {
        return Err(invalid());
    }
    let value = args.pop_front().ok_or_else(invalid)?;
    let data: ScriptObject = serde_json::from_value(value).map_err(|_| invalid())?;
    if !script_fits_encoded(&data, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES) {
        return Err(too_large());
    }
    let item = ScriptSignal {
        name: name.to_owned(),
        key: key.to_owned(),
        data,
    };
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
                if crate::results::plain_data(&v, 0)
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
    let run = || {
        validate_request(request)?;
        if interrupt.is_cancelled() {
            return Err(PassFailure::Cancelled.into());
        }
        let (profile, input) = match &request.profile {
            ScriptProfile::Interactive { args, persist } => (
                Profile::Interactive,
                PassInput::Interactive {
                    source: request.source.clone(),
                    args: args.as_ref().map_or_else(|| json!({}), |v| json!(v)),
                    persist: persist.as_ref().map(|v| json!(v)),
                },
            ),
            ScriptProfile::EmitOnly => (
                Profile::EmitOnly,
                PassInput::EmitOnly {
                    source: request.source.clone(),
                },
            ),
        };
        let mut pass = open(profile)?;
        let result = evaluate(request, interrupt, pass.as_mut(), input);
        if !matches!(result, Err(Fault::Service(_))) {
            pass.close()?;
        }
        if interrupt.is_cancelled() {
            return Err(PassFailure::Cancelled.into());
        }
        result
    };
    let failure = match run() {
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
        line: failure.line,
        message: failure.message,
    })
}

fn arguments(args: Vec<Argument>, update: bool) -> Option<std::collections::VecDeque<Json>> {
    args.into_iter()
        .map(|arg| match arg {
            Argument::Data { value }
                if crate::results::plain_data(&value, 0)
                    && script_fits_encoded(&value, SCRIPT_MAX_VALUE_BYTES) =>
            {
                Some(value)
            }
            Argument::Patch { mut value, clear }
                if update
                    && !clear.is_empty()
                    && crate::results::plain_data(&value, 0)
                    && script_fits_encoded(&value, SCRIPT_MAX_VALUE_BYTES) =>
            {
                let patch = value.get_mut("patch")?.as_object_mut()?;
                for key in clear {
                    if !matches!(key.as_str(), "assignee" | "parent_id")
                        || patch.insert(key, Json::Null).is_some()
                    {
                        return None;
                    }
                }
                Some(value)
            }
            _ => None,
        })
        .collect()
}

fn evaluate(
    request: &ScriptStepRequest,
    interrupt: &Interrupt,
    pass: &mut dyn EvaluatorPass,
    input: PassInput,
) -> Result<ScriptStepReply, Fault> {
    let lines = 1 + request.source.bytes().filter(|b| *b == b'\n').count();
    let original_line = |line: u32| (1..=lines).contains(&(line as usize)).then_some(line);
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
                    DiagnosticCode::InvalidPersist => Code::InvalidPersist,
                    DiagnosticCode::DataLimit => Code::ResultTooLarge,
                    DiagnosticCode::MemoryLimit => Code::MemoryLimit,
                    DiagnosticCode::DeadlineExceeded => Code::DeadlineExceeded,
                };
                let line = original_line(d.line);
                let message = match line {
                    Some(line) => {
                        format!("Python evaluation failed at main.py:{line}:{}.", d.column)
                    }
                    None => "Python evaluation failed in main.py.".into(),
                };
                return Err(Failure::new(code, message).located(line).into());
            }
            Event::Finished { output } => return finish(request, index, *output, items),
            Event::Call { request: proposal } => {
                let id = proposal.call;
                if proposal.receiver.is_some() || id as usize != index + items.len() + 1 {
                    return Err(PassFailure::Protocol.into());
                }
                let line = original_line(proposal.line);
                let invalid =
                    || Failure::new(Code::InvalidArgument, "Invalid script call.").located(line);
                let value = match (&request.profile, proposal.method) {
                    (ScriptProfile::Interactive { .. }, Method::Script { name }) => {
                        if index >= SCRIPT_MAX_CALLS {
                            return Err(invalid().into());
                        }
                        let function = ScriptFunction::all()
                            .find(|f| f.qualified_name() == name)
                            .ok_or_else(invalid)?;
                        let args = arguments(proposal.args, name == "tickets.update")
                            .ok_or_else(invalid)?;
                        let call = parse_call(function, args).ok_or_else(invalid)?;
                        let Some(answer) = request.answers.get(index) else {
                            return Ok(ScriptStepReply::Need {
                                index: index as u32,
                                call,
                            });
                        };
                        index += 1;
                        HostValue::Data {
                            value: replay(&call, answer).map_err(|e| e.located(line))?,
                        }
                    }
                    (ScriptProfile::EmitOnly, Method::Emit {}) => {
                        let args = arguments(proposal.args, false).ok_or_else(invalid)?;
                        items.push(
                            stage_signal(items.len(), &mut bytes, args)
                                .map_err(|e| e.located(line))?,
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
                persist: initial, ..
            },
            PassOutput::Interactive {
                silent,
                value,
                persist,
            },
        ) if initial.is_some() == persist.is_some() && (!silent || value.is_null()) => {
            let result = if silent {
                ScriptReturn::Silent
            } else if value.is_null() {
                ScriptReturn::Null
            } else {
                ScriptReturn::Value(
                    serde_json::from_value(value)
                        .map_err(|_| Failure::new(Code::InvalidResult, "Invalid script value."))?,
                )
            };
            let persist: Option<ScriptObject> = persist
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| Failure::new(Code::InvalidPersist, "Invalid persist dictionary."))?;
            if !script_fits_encoded(&result, SCRIPT_MAX_VALUE_BYTES) {
                return Err(
                    Failure::new(Code::ResultTooLarge, "Script result exceeds limit.").into(),
                );
            }
            if persist.as_ref().is_some_and(|v| {
                !object_depth_is_valid(v) || !script_fits_encoded(v, SCRIPT_MAX_VALUE_BYTES)
            }) {
                return Err(Failure::new(Code::InvalidPersist, "Persist exceeds limit.").into());
            }
            Ok(ScriptStepReply::Done { result, persist })
        }
        _ => Err(PassFailure::Protocol.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            },
        };
        let done = Event::Finished {
            output: Box::new(PassOutput::Interactive {
                silent: false,
                value: json!(true),
                persist: Some(json!({"saved":true})),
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
                    name: "chat_id".into(),
                },
                args: vec![],
            }),
        };
        let interactive = ScriptProfile::Interactive {
            args: None,
            persist: Some(Default::default()),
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
                code: DiagnosticCode::InvalidPersist,
                file: "main.py".into(),
                line: position,
                column: 1,
                message: "synthetic".into(),
            };
            let reply = run(
                ScriptProfile::Interactive {
                    args: None,
                    persist: Some(ScriptObject::new()),
                },
                vec![Ok(Event::Failed { diagnostic })],
                Ok(()),
            )
            .unwrap();
            assert!(
                matches!(reply,ScriptStepReply::Failed{code:Code::InvalidPersist,line,ref message} if line==expected && !message.contains("synthetic") && message.contains("main.py:")==expected.is_some())
            );
            let mut event = emit(1, json!([]));
            if let Event::Call { request } = &mut event {
                request.line = position
            }
            let reply = run(ScriptProfile::EmitOnly, vec![Ok(event)], Ok(())).unwrap();
            assert!(
                matches!(reply,ScriptStepReply::Failed{code:Code::InvalidArgument,line,..} if line==expected)
            );
        }
    }

    #[test]
    fn invalid_prefix_or_version_never_opens_an_evaluator() {
        let mut request = ScriptStepRequest {
            version: 1,
            profile: ScriptProfile::Interactive {
                args: None,
                persist: None,
            },
            answers: vec![],
            source: "return chat_id()".into(),
        };
        let run = |request: &ScriptStepRequest| {
            step_with(request, &Interrupt::new(), |_| {
                panic!("unexpected admission")
            })
        };
        assert!(matches!(
            run(&request),
            Ok(ScriptStepReply::Failed {
                code: Code::UnsupportedVersion,
                ..
            })
        ));
        request.version = SCRIPT_VERSION;
        request.answers.push(ScriptAnswer {
            index: 1,
            call_digest: ScriptCall::ChatId.digest().unwrap(),
            outcome: ScriptOutcome::Unknown {
                message: "synthetic".into(),
            },
        });
        assert!(matches!(
            run(&request),
            Ok(ScriptStepReply::Failed {
                code: Code::HistoryMismatch,
                ..
            })
        ));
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
        for (silent, value, persist) in
            [(true, json!(1), None), (true, Json::Null, Some(json!({})))]
        {
            assert_eq!(
                run(
                    ScriptProfile::Interactive {
                        args: None,
                        persist: None
                    },
                    vec![Ok(Event::Finished {
                        output: Box::new(PassOutput::Interactive {
                            silent,
                            value,
                            persist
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
            arguments(vec![patch(fields.clone(), vec!["parent_id"])], true).unwrap()[0],
            json!({"patch":{"parent_id":null}})
        );
        assert!(arguments(vec![patch(fields.clone(), vec!["assignee"])], false).is_none());
        assert!(arguments(vec![patch(fields.clone(), vec!["title"])], true).is_none());
        assert!(arguments(vec![patch(fields, vec!["parent_id", "parent_id"])], true).is_none());
        assert!(
            arguments(
                vec![Argument::Data {
                    value: json!({"patch":{"assignee":null}})
                }],
                true
            )
            .is_none()
        );
    }
}
