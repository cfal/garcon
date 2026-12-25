use crate::script_permissions::ScriptPermissionKey as Key;
use ruff_python_ast::{
    Expr, Stmt,
    visitor::{self, Visitor},
};
use ruff_text_size::Ranged;

#[derive(Debug)]
pub struct WorkflowCall {
    pub method: String,
    pub start: u32,
    pub data: bool,
    pub model_input: Option<String>,
    pub project_input: Option<String>,
    pub line: u32,
    pub literal_chat: bool,
    pub dynamic_command: bool,
}

impl WorkflowCall {
    pub fn capability(&self) -> Option<super::WorkflowControllerCapability> {
        use super::WorkflowControllerCapability as Capability;
        Some(match self.method.as_str() {
            "list_chats" => Capability::ListChats,
            "search_transcripts" => Capability::SearchTranscripts,
            "read_chat" => Capability::ReadChat,
            "checkpoint" => Capability::CaptureCheckpoint,
            "resume_chat" | "resume_chat_blocking" => Capability::ResumeAgent,
            "stop_chat" => Capability::StopAgent,
            "schedule" => Capability::SchedulePrompt,
            "tickets.list" | "tickets.read" | "tickets.history" => Capability::TicketRead,
            m if m.starts_with("tickets.") => Capability::TicketWrite,
            _ => return None,
        })
    }

    pub fn permission(&self) -> Option<Key> {
        use super::WorkflowControllerCapability::*;
        match self.capability() {
            Some(ListChats | SearchTranscripts | ReadChat) => Some(Key::ReadChats),
            Some(TicketRead) => Some(Key::ReadTickets),
            Some(TicketWrite) => Some(Key::WriteTickets),
            Some(SchedulePrompt) => Some(Key::Schedules),
            Some(CaptureCheckpoint) => Some(Key::ForkChat),
            _ if self.method == "fork" => Some(Key::ForkChat),
            _ => None,
        }
    }
    pub fn refusal(&self) -> Option<String> {
        let name = format!("wf.{}", self.method);
        if self.dynamic_command {
            return Some(format!(
                "{name} requires a literal command. Write the command out in the workflow."
            ));
        }
        if matches!(self.permission(), Some(Key::Schedules | Key::WriteTickets)) {
            return Some(format!(
                "{name} is not available in a workflow started by a chat."
            ));
        }
        if self.literal_chat {
            let verb = match self.method.as_str() {
                "resume_chat" | "resume_chat_blocking" => "continue",
                "stop_chat" => "stop",
                "checkpoint" => "take checkpoints of",
                _ => return None,
            };
            return Some(format!(
                "{name} can only {verb} chats that this workflow has started."
            ));
        }
        None
    }
}

pub fn inspect(source: &str) -> Result<Vec<WorkflowCall>, (u32, String)> {
    struct Calls {
        lines: Vec<usize>,
        items: Vec<WorkflowCall>,
        entry: Option<String>,
        receiver: Option<String>,
        inputs: Option<String>,
    }
    impl<'a> Visitor<'a> for Calls {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            let Stmt::FunctionDef(f) = stmt else {
                return visitor::walk_stmt(self, stmt);
            };
            let argument = |index| {
                f.parameters
                    .args
                    .get(index)
                    .map(|arg: &ruff_python_ast::ParameterWithDefault| {
                        arg.parameter.name.to_string()
                    })
            };
            let receiver = std::mem::replace(
                &mut self.receiver,
                if f.is_async { argument(0) } else { None },
            );
            let input = if self.entry.as_deref() == Some(f.name.as_str()) {
                argument(1)
            } else {
                None
            };
            let inputs = std::mem::replace(&mut self.inputs, input);
            self.visit_body(&f.body);
            self.receiver = receiver;
            self.inputs = inputs;
        }

        fn visit_expr(&mut self, e: &'a Expr) {
            if let Expr::Call(call) = e
                && let Expr::Attribute(attr) = call.func.as_ref()
            {
                let tickets = matches!(attr.value.as_ref(),Expr::Attribute(parent) if parent.attr.as_str()=="tickets");
                let base = match attr.value.as_ref() {
                    Expr::Attribute(parent) if tickets => parent.value.as_ref(),
                    value => value,
                };
                if !matches!(base, Expr::Name(name) if Some(name.id.as_str())==self.receiver.as_deref())
                {
                    return visitor::walk_expr(self, e);
                }
                let method = if tickets {
                    format!("tickets.{}", attr.attr)
                } else {
                    attr.attr.to_string()
                };
                let keyword = |key: &str| {
                    call.arguments
                        .keywords
                        .iter()
                        .find(|k| k.arg.as_deref() == Some(key))
                        .map(|k| &k.value)
                };
                let input = |key| {
                    let Expr::Subscript(index) = keyword(key)? else {
                        return None;
                    };
                    if !matches!(index.value.as_ref(),Expr::Name(name) if Some(name.id.as_str())==self.inputs.as_deref())
                    {
                        return None;
                    }
                    let Expr::StringLiteral(s) = index.slice.as_ref() else {
                        return None;
                    };
                    Some(s.value.to_str().to_owned())
                };
                let first = call.arguments.args.first();
                let shell = matches!(method.as_str(), "run_shell" | "run_shell_blocking")
                    || matches!(keyword("agent_id"),Some(Expr::StringLiteral(s)) if s.value.to_str()=="shell");
                let dynamic_command = shell
                    && !matches!(
                        first
                            .or_else(|| keyword("command"))
                            .or_else(|| keyword("prompt")),
                        Some(Expr::StringLiteral(_))
                    );
                let literal_chat = matches!(
                    first.or_else(|| keyword("chat_id")),
                    Some(Expr::StringLiteral(_))
                );
                let line = 1 + self.lines.partition_point(|n| *n < e.start().to_usize()) as u32;
                self.items.push(WorkflowCall {
                    method,
                    start: e.start().to_u32(),
                    data: keyword("data").is_some(),
                    model_input: input("model"),
                    project_input: input("project"),
                    line,
                    literal_chat,
                    dynamic_command,
                });
            }
            visitor::walk_expr(self, e);
        }
    }
    let mut calls = Calls {
        lines: source.match_indices('\n').map(|(n, _)| n).collect(),
        items: Vec::new(),
        entry: None,
        receiver: None,
        inputs: None,
    };
    let parsed = ruff_python_parser::parse_module(source).map_err(|err| {
        (
            1 + calls
                .lines
                .partition_point(|n| *n < err.location.start().to_usize()) as u32,
            err.error.to_string(),
        )
    })?;
    calls.entry = parsed.syntax().body.iter().find_map(|stmt| {
        let Stmt::Expr(stmt) = stmt else {
            return None;
        };
        let Expr::Call(call) = stmt.value.as_ref() else {
            return None;
        };
        if !matches!(call.func.as_ref(),Expr::Name(name) if name.id.as_str()=="workflow") {
            return None;
        }
        call.arguments.keywords.iter().find_map(|k| match &k.value {
            Expr::Name(n) if k.arg.as_ref().is_some_and(|arg| arg.as_str() == "run") => {
                Some(n.id.to_string())
            }
            _ => None,
        })
    });
    calls.visit_body(&parsed.syntax().body);
    Ok(calls.items)
}
