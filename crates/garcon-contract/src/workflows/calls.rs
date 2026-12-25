use crate::script_permissions::ScriptPermissionKey as Key;
use ruff_python_ast::{
    Expr,
    visitor::{self, Visitor},
};
use ruff_text_size::Ranged;

#[derive(Debug)]
pub struct WorkflowCall {
    pub method: String,
    pub line: u32,
    pub literal_chat: bool,
    pub dynamic_command: bool,
}

impl WorkflowCall {
    pub fn permission(&self) -> Option<Key> {
        match self.method.as_str() {
            "list_chats" | "search_transcripts" | "read_chat" => Some(Key::ReadChats),
            "tickets.list" | "tickets.read" | "tickets.history" => Some(Key::ReadTickets),
            "checkpoint" | "fork" => Some(Key::ForkChat),
            "schedule" => Some(Key::Schedules),
            m if m.starts_with("tickets.") => Some(Key::WriteTickets),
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
    }
    impl<'a> Visitor<'a> for Calls {
        fn visit_expr(&mut self, e: &'a Expr) {
            if let Expr::Call(call) = e
                && let Expr::Attribute(attr) = call.func.as_ref()
            {
                let method = if matches!(attr.value.as_ref(),Expr::Attribute(parent) if parent.attr.as_str()=="tickets")
                {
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
    };
    let parsed = ruff_python_parser::parse_module(source).map_err(|err| {
        (
            1 + calls
                .lines
                .partition_point(|n| *n < err.location.start().to_usize()) as u32,
            err.error.to_string(),
        )
    })?;
    calls.visit_body(&parsed.syntax().body);
    Ok(calls.items)
}
