use super::*;
use monty_types::ObjectRef;
use serde_json::Value as J;
pub(crate) fn initial_persist(value: J) -> Result<V, Code> {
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
        return Err(Code::InvalidPersist);
    }
    input(value).map_err(|_| Code::InvalidPersist)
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
fn read(v: ObjectRef<'_>, d: u32, left: &mut usize) -> Result<J, Code> {
    if d > 32 {
        return Err(Code::DataLimit);
    }
    *left = left.checked_sub(1).ok_or(Code::DataLimit)?;
    let bad = Code::InvalidArgument;
    Ok(match v.type_name() {
        "NoneType" if d == 0 => J::Null,
        "bool" => J::Bool(v.as_bool().ok_or(bad)?),
        "int" => v.as_int().ok_or(bad)?.into(),
        "float" => serde_json::Number::from_f64(v.as_float().ok_or(bad)?)
            .ok_or(bad)?
            .into(),
        "str" => {
            let s = v.as_str().ok_or(bad)?;
            *left = left.checked_sub(s.len()).ok_or(Code::DataLimit)?;
            s.into()
        }
        "list" => J::Array(
            v.items()
                .ok_or(bad)?
                .into_iter()
                .map(|x| read(x, d + 1, left))
                .collect::<Result<_, _>>()?,
        ),
        "dict" => {
            let mut obj = serde_json::Map::new();
            for (k, x) in v.pairs().ok_or(bad)? {
                let key = k.as_str().ok_or(bad)?;
                *left = left.checked_sub(key.len()).ok_or(Code::DataLimit)?;
                if obj.insert(key.to_owned(), read(x, d + 1, left)?).is_some() {
                    return Err(bad);
                }
            }
            J::Object(obj)
        }
        _ => return Err(bad),
    })
}
fn data(v: ObjectRef<'_>, limit: usize) -> Result<J, Code> {
    let x = read(v, 0, &mut { limit })?;
    encode(&x, limit).map_err(|_| Code::DataLimit)?;
    Ok(x)
}
pub(crate) fn output(v: V, p: Profile) -> Result<PassOutput, Code> {
    if p == Profile::Inspect {
        return Ok(PassOutput::Inspect {});
    }
    let a = v.as_ref().items().ok_or(Code::Runtime)?;
    let [flag, result, saved] = a.as_slice() else {
        return Err(Code::Runtime);
    };
    let silent = flag.as_bool().ok_or(Code::Runtime)?;
    let value = data(*result, limit(p))?;
    Ok(match p {
        Profile::Interactive => {
            let x = data(*saved, limit(p)).map_err(|_| Code::InvalidPersist)?;
            PassOutput::Interactive {
                silent,
                value,
                persist: (!x.is_null()).then_some(x),
            }
        }
        Profile::EmitOnly if silent => PassOutput::EmitOnly {},
        Profile::Workflow => PassOutput::Workflow { value },
        _ => return Err(Code::InvalidArgument),
    })
}
pub(crate) fn request(
    c: &monty::FunctionCall,
    p: Profile,
    call: u32,
    position: &Position,
    program_left: &mut usize,
) -> Result<ProposedCall, Code> {
    let bad = Code::InvalidArgument;
    let a = &c.args;
    let string = |i| a.arg(i).and_then(|v| v.as_str()).ok_or(bad);
    if c.object_id.is_some()
        || a.args().len() != 6
        || a.kwargs().len() != 0
        || !matches!(c.function_name.as_str(), "_g_export" | "_g_wait")
    {
        return Err(bad);
    }
    let name = string(1)?.to_owned();
    let receiver = string(2).ok().map(str::to_owned);
    let method = match (p, string(0)?) {
        (Profile::Interactive, "script") => Method::Script { name },
        (Profile::EmitOnly, "emit") => Method::Emit {},
        (Profile::Workflow | Profile::Inspect, "declaration") => Method::Declaration { name },
        (Profile::Workflow, "operation") => Method::Operation { name },
        (Profile::Workflow, "group") => Method::Group { name },
        (Profile::Workflow, "delivery") => Method::Delivery {},
        (Profile::Workflow, "branchDone") => Method::BranchDone {},
        _ => return Err(bad),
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
                let value = data(*x, cap)?;
                let clear: Vec<String> =
                    serde_json::from_value(data(*clear, 128)?).map_err(|_| bad)?;
                if clear.is_empty() {
                    Argument::Data { value }
                } else {
                    Argument::Patch { value, clear }
                }
            }
            _ => return Err(bad),
        });
    }
    if !valid_call(&method, receiver.is_some(), args.len())
        || method.can_park() != (c.function_name == "_g_wait")
        || args
            .iter()
            .any(|arg| matches!(arg, Argument::Data { value: J::Null }))
    {
        return Err(bad);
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

fn valid_call(method: &Method, has_receiver: bool, arity: usize) -> bool {
    match method {
        Method::Script { name } => !has_receiver && valid_script_arity(name, arity),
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

fn valid_script_arity(name: &str, arity: usize) -> bool {
    match name {
        "chat_id" => arity == 0,
        "send_message" => (2..=3).contains(&arity),
        "search_transcripts" | "read_chat" => (1..=2).contains(&arity),
        "list_chats" | "tickets.list" => arity <= 1,
        _ if name.starts_with("tickets.") => arity == 1,
        _ => workspace_arity(name).is_some_and(|range| range.contains(&arity)),
    }
}

pub(super) fn workspace_arity(name: &str) -> Option<std::ops::RangeInclusive<usize>> {
    match name {
        "resume_chat" | "get_turn" => Some(2..=3),
        "watch_turns" => Some(1..=2),
        "reply_parent" | "retire_child" => Some(1..=1),
        "list_children" | "chat_status" | "list_agents" | "archive_chat" | "unarchive_chat"
        | "pin_chat" | "unpin_chat" | "list_schedules" | "schedule_history" | "export_chat"
        | "export_handoff" => Some(0..=1),
        "start_chat" | "stop_chat" | "delete_chat" | "add_row" | "list_models" | "rename_chat"
        | "set_chat_tags" | "get_schedule" | "create_schedule" | "update_schedule"
        | "enable_schedule" | "disable_schedule" | "delete_schedule" | "fork_chat" => Some(1..=1),
        _ => None,
    }
}
