use super::*;
use monty_types::ObjectRef;
use serde_json::Value as J;
pub(crate) fn initial_chat_data(value: J) -> Result<V, Code> {
    fn valid(value: &J, depth: u32) -> bool {
        if depth > 32 {
            return false;
        }
        match value {
            J::Null => false,
            J::Object(fields) => fields.values().all(|v| valid(v, depth + 1)),
            J::Array(items) => items.iter().all(|v| valid(v, depth + 1)),
            _ => true,
        }
    }
    if !value.is_object()
        || encode(&value, limit(Profile::Interactive)).is_err()
        || !valid(&value, 0)
    {
        return Err(Code::InvalidChatData);
    }
    input(value).map_err(|_| Code::InvalidChatData)
}
pub(crate) fn input(x: J) -> Result<V, Code> {
    Ok(match x {
        J::Null => V::none(),
        J::Bool(v) => V::bool(v),
        J::String(s) => V::string(s),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                V::int(i)
            } else if n.is_f64() {
                V::float(n.as_f64().ok_or(Code::InvalidArgument)?)
            } else {
                return Err(Code::InvalidArgument);
            }
        }
        J::Array(a) => V::list(a.into_iter().map(input).collect::<Result<Vec<_>, _>>()?),
        J::Object(o) => V::dict(
            o.into_iter()
                .map(|(k, v)| Ok((V::string(k), input(v)?)))
                .collect::<Result<Vec<_>, Code>>()?,
        ),
    })
}
pub(crate) fn answer(x: HostValue) -> Result<V, Code> {
    let keys = |ks: Vec<String>| V::list(ks.into_iter().map(V::string));
    let (tag, v, e) = match x {
        HostValue::Checkpoint {
            value,
            key,
            display,
        } => (
            "checkpoint",
            input(value.unwrap_or_default())?,
            V::list([V::string(key), V::string(display)]),
        ),
        HostValue::Data { value } => ("data", input(value)?, V::none()),
        HostValue::Ack {} => ("data", V::none(), V::none()),
        HostValue::Ref { key } => ("ref", V::string(key), V::none()),
        HostValue::Refs { keys: k } => ("refs", V::none(), keys(k)),
        HostValue::Delivery { value, keys: k } => ("delivery", input(value)?, keys(k)),
        HostValue::Result { value, checkpoint } => ("result", input(value)?, V::string(checkpoint)),
    };
    Ok(V::list([V::string(tag), v, e]))
}
fn read(v: ObjectRef<'_>, d: u32, left: &mut usize, tuples: bool) -> Result<J, Failure> {
    if d > 32 {
        return Err(Code::DataLimit.into());
    }
    *left = left.checked_sub(1).ok_or(Code::DataLimit)?;
    let bad = Code::InvalidArgument;
    Ok(match v.type_name() {
        "NoneType" => J::Null,
        "bool" => J::Bool(v.as_bool().ok_or(bad)?),
        "int" => v.as_int().ok_or(bad)?.into(),
        "float" => {
            let value = v.as_float().ok_or(bad)?;
            serde_json::Number::from_f64(value)
                .ok_or(Failure {
                    code: bad,
                    detail: Some(ScriptFailureDetail::NonFiniteNumber),
                })?
                .into()
        }
        "str" => {
            let s = v.as_str().ok_or(bad)?;
            *left = left.checked_sub(s.len()).ok_or(Code::DataLimit)?;
            s.into()
        }
        kind @ ("list" | "tuple") if tuples || kind == "list" => J::Array(
            v.items()
                .ok_or(bad)?
                .into_iter()
                .map(|x| read(x, d + 1, left, tuples))
                .collect::<Result<_, _>>()?,
        ),
        "dict" => {
            let mut obj = serde_json::Map::new();
            for (k, x) in v.pairs().ok_or(bad)? {
                let key = k.as_str().ok_or(bad)?;
                *left = left.checked_sub(key.len()).ok_or(Code::DataLimit)?;
                if obj
                    .insert(key.to_owned(), read(x, d + 1, left, tuples)?)
                    .is_some()
                {
                    return Err(bad.into());
                }
            }
            J::Object(obj)
        }
        _ => return Err(bad.into()),
    })
}
fn data(v: ObjectRef<'_>, limit: usize, tuples: bool) -> Result<J, Failure> {
    let x = read(v, 0, &mut { limit }, tuples)?;
    encode(&x, limit).map_err(|_| Code::DataLimit)?;
    Ok(x)
}
pub(crate) fn output(v: V, p: Profile) -> Result<PassOutput, Failure> {
    if p == Profile::Inspect {
        return Ok(PassOutput::Inspect {});
    }
    let a = v.as_ref().items().ok_or(Code::Runtime)?;
    let [flag, result, saved] = a.as_slice() else {
        return Err(Code::Runtime.into());
    };
    let silent = flag.as_bool().ok_or(Code::Runtime)?;
    let script = p != Profile::Workflow;
    let value = data(*result, limit(p), script).map_err(|failure| {
        let code = if failure.code == Code::InvalidArgument && script {
            Code::InvalidResult
        } else {
            failure.code
        };
        Failure {
            code,
            detail: failure.detail,
        }
    })?;
    Ok(match p {
        Profile::Interactive => {
            let x = data(*saved, limit(p), false).map_err(|failure| Failure {
                code: Code::InvalidChatData,
                detail: failure.detail,
            })?;
            PassOutput::Interactive {
                silent,
                value,
                chat_data: (!x.is_null()).then_some(x),
            }
        }
        Profile::EmitOnly if silent => PassOutput::EmitOnly {},
        Profile::Workflow => PassOutput::Workflow { value },
        _ => return Err(Code::InvalidArgument.into()),
    })
}
pub(crate) fn request(
    c: &monty::FunctionCall,
    p: Profile,
    call: u32,
    position: &Position,
    program_left: &mut usize,
) -> Result<ProposedCall, Failure> {
    let bad = Code::InvalidArgument;
    let a = &c.args;
    let string = |i| a.arg(i).and_then(|v| v.as_str()).ok_or(bad);
    if c.object_id.is_some()
        || a.args().len() != if p == Profile::Interactive { 7 } else { 6 }
        || a.kwargs().len() != 0
        || !matches!(c.function_name.as_str(), "_g_export" | "_g_wait")
    {
        return Err(bad.into());
    }
    let name = string(1)?.to_owned();
    let receiver = string(2).ok().map(str::to_owned);
    let method = match (p, string(0)?) {
        (Profile::Interactive, "script") => {
            let saved = data(a.arg(4).ok_or(bad)?, limit(p), false).map_err(|failure| Failure {
                code: Code::InvalidChatData,
                detail: failure.detail,
            })?;
            Method::Script {
                name,
                chat_data: (!saved.is_null()).then_some(saved),
            }
        }
        (Profile::EmitOnly, "emit") => Method::Emit {},
        (Profile::Workflow | Profile::Inspect, "declaration") => Method::Declaration { name },
        (Profile::Workflow, "operation") => Method::Operation { name },
        (Profile::Workflow, "group") => Method::Group { name },
        (Profile::Workflow, "delivery") => Method::Delivery {},
        (Profile::Workflow, "branchDone") => Method::BranchDone {},
        _ => return Err(bad.into()),
    };
    let declaration = matches!(&method, Method::Declaration { name } if name != "bundled_text");
    let cap = if declaration { *program_left } else { limit(p) };
    let mut args = vec![];
    for item in a.arg(3).and_then(|v| v.items()).ok_or(bad)? {
        let fields = item.items().ok_or(bad)?;
        args.push(match fields.as_slice() {
            [t, k] if t.as_str() == Some("ref") => Argument::Ref {
                key: k.as_str().ok_or(bad)?.to_owned(),
            },
            [_, x, clear] => {
                let value = data(*x, cap, false)?;
                let clear: Vec<String> =
                    serde_json::from_value(data(*clear, 128, false)?).map_err(|_| bad)?;
                if clear.is_empty() {
                    Argument::Data { value }
                } else {
                    Argument::Patch { value, clear }
                }
            }
            _ => return Err(bad.into()),
        });
    }
    if !valid_call(&method, receiver.is_some(), &args)
        || method.can_park() != (c.function_name == "_g_wait")
        || args
            .iter()
            .any(|arg| matches!(arg, Argument::Data { value: J::Null }))
    {
        return Err(bad.into());
    }
    let encoded =
        encode(&args, if declaration { cap } else { cap + 1024 }).map_err(|_| Code::DataLimit)?;
    if declaration {
        *program_left -= encoded.len()
    }
    Ok(ProposedCall {
        call,
        file: position.file.clone(),
        line: position.line,
        column: position.column,
        receiver,
        method,
        args,
    })
}

fn valid_call(method: &Method, has_receiver: bool, args: &[Argument]) -> bool {
    let arity = args.len();
    match method {
        Method::Script { name, .. } => {
            let fields = match args {
                [
                    Argument::Data {
                        value: J::Object(fields),
                    },
                ] => fields,
                [
                    Argument::Patch {
                        value: J::Object(fields),
                        ..
                    },
                ] if name == "tickets.update" => fields,
                _ => return false,
            };
            !has_receiver
                && ScriptFunction::from_qualified_name(name)
                    .is_some_and(|function| function.accepts_fields(fields))
        }
        Method::Emit {} => !has_receiver && arity == 3,
        Method::Declaration { .. } => !has_receiver && arity == 1,
        Method::Group { name } => match name.as_str() {
            "root" => !has_receiver && arity == 0,
            "parallel" => has_receiver && arity == 1,
            "each" => has_receiver && arity == 4,
            _ => false,
        },
        Method::Operation { .. } => has_receiver && (1..=3).contains(&arity),
        Method::Delivery {} | Method::BranchDone {} => has_receiver && arity == 0,
    }
}
