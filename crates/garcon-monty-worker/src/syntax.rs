use super::ScriptSyntaxConstruct as Construct;
use super::*;
use ruff_python_ast::{
    Arguments, Expr, ExprCall, ExprContext, Parameter, Stmt,
    visitor::{self, Visitor},
};
use ruff_text_size::Ranged;
use std::collections::BTreeSet;
const SCRIPT: &str = "chat_id send_message list_chats search_transcripts read_chat";
const WORKFLOW_TICKETS: &str = "list read history create update claim release close reopen comment link unlink comment_edit comment_delete";
const DECLARE: &str = "workflow bundled_text";
const SPEC: &str = "create_model_spec create_project_spec executor_of";
const DIRECT: &str = "start_chat start_chat_blocking run_shell run_shell_blocking resume_chat resume_chat_blocking get_turn fork ask each each_signal collect_signals";
const OPS: &str =
    "stop_chat checkpoint list_chats search_transcripts read_chat schedule sleep_until parallel";
fn workflow_keywords(name: &str, args: &Arguments) -> bool {
    let method = name.split_once('.').map_or(name, |(_, method)| method);
    let mut keys = BTreeSet::new();
    for keyword in &args.keywords {
        let Some(key) = keyword.arg.as_deref() else {
            return false;
        };
        if !keys.insert(key) {
            return false;
        }
    }
    if method == "schedule" {
        return keys
            .iter()
            .all(|key| has("chat_id options at after busy body", key));
    }
    if !has("list_chats read_chat search_transcripts", method) && !method.starts_with("tickets.") {
        return true;
    }
    let script_name = match method {
        "tickets.comment_edit" => "tickets.edit_comment",
        "tickets.comment_delete" => "tickets.delete_comment",
        _ => method,
    };
    let Some(function) = ScriptFunction::from_qualified_name(script_name) else {
        return false;
    };
    keys.iter().all(|key| match *key {
        "options" => true,
        "include" | "sort" | "hide_sender" | "ref" => false,
        _ => {
            function.required_parameters().contains(key)
                || function.optional_parameters().contains(key)
        }
    })
}

fn last_argument<'a>(args: &'a Arguments, parameters: &[&str]) -> Option<&'a Expr> {
    let remaining = parameters.get(args.args.len()..)?;
    if remaining.len() != args.keywords.len() {
        return None;
    }
    if remaining.is_empty() {
        return args.args.last();
    }
    let mut seen = BTreeSet::new();
    let mut result = None;
    for keyword in &*args.keywords {
        let name = keyword.arg.as_ref()?.as_str();
        if !remaining.contains(&name) || !seen.insert(name) {
            return None;
        }
        if name == *remaining.last()? {
            result = Some(&keyword.value)
        }
    }
    result
}
fn has(set: &str, x: &str) -> bool {
    set.split_whitespace().any(|s| s == x)
}
fn unsafe_name(x: &str) -> bool {
    x.starts_with('_')
        || has(
            "type eval exec hash id repr str print format open getattr setattr globals locals asyncio object super vars dir input bytes set frozenset",
            x,
        )
}
fn pinned(x: &str) -> bool {
    unsafe_name(x)
        || is_script_builtin(x)
        || has(SCRIPT, x)
        || has(DECLARE, x)
        || has("chat_data tickets emit_signal args", x)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Symbol {
    Export,
    Variable,
    Receiver,
    Function,
    Coroutine(usize),
    Module,
    Imported,
}
#[derive(Default)]
struct Scope {
    symbols: BTreeMap<String, Symbol>,
    receiver: Option<String>,
    specs: BTreeMap<String, String>,
}
struct ColumnEdit {
    line: u32,
    generated_start: u32,
    generated_end: u32,
    original_start: u32,
    original_end: u32,
}

#[derive(Default)]
pub(super) struct Columns(Vec<ColumnEdit>);

impl Columns {
    pub(super) fn original(&self, line: u32, column: u32) -> u32 {
        let end = self
            .0
            .partition_point(|edit| (edit.line, edit.generated_start) <= (line, column));
        let Some(edit) = self.0[..end].last().filter(|edit| edit.line == line) else {
            return column;
        };
        if column < edit.generated_end {
            edit.original_start
        } else {
            edit.original_end + (column - edit.generated_end)
        }
    }
}

struct Gate<'a> {
    entry: Option<String>,
    source: &'a str,
    lines: Vec<usize>,
    profile: Profile,
    helper: bool,
    library_offset: Option<u32>,
    bundle: &'a Bundle,
    scope: Scope,
    outer: Vec<Scope>,
    callback_sites: BTreeSet<usize>,
    imports: BTreeSet<String>,
    depth: usize,
    awaited: Option<usize>,
    sites: Vec<String>,
    edits: Vec<(usize, usize, String)>,
    error: Option<(usize, Option<ScriptFailureDetail>)>,
    code: Code,
    chat_data: bool,
    definitions: BTreeSet<String>,
}
trait Refused {
    fn construct(&self) -> (Construct, Option<String>);
}
fn word(name: &str) -> Option<String> {
    Some(name.to_owned())
}
fn callee(function: &Expr) -> Option<String> {
    match function {
        Expr::Name(name) => word(name.id.as_str()),
        Expr::Attribute(attribute) => match &*attribute.value {
            Expr::Name(base) => Some(format!("{}.{}", base.id, attribute.attr)),
            _ => word(attribute.attr.as_str()),
        },
        _ => None,
    }
}
fn keyword(statement: &Stmt) -> Option<&'static str> {
    Some(match statement {
        Stmt::FunctionDef(_) => "def",
        Stmt::ClassDef(_) => "class",
        Stmt::Return(_) => "return",
        Stmt::Delete(_) => "del",
        Stmt::Assign(_) => "assign",
        Stmt::AugAssign(_) => "augassign",
        Stmt::AnnAssign(_) => "annotated",
        Stmt::For(_) => "for",
        Stmt::While(_) => "while",
        Stmt::If(_) => "if",
        Stmt::With(_) => "with",
        Stmt::Match(_) => "match",
        Stmt::Raise(_) => "raise",
        Stmt::Try(_) => "try",
        Stmt::Assert(_) => "assert",
        Stmt::Global(_) => "global",
        Stmt::Nonlocal(_) => "nonlocal",
        Stmt::Import(_) | Stmt::ImportFrom(_) => "import",
        _ => return None,
    })
}
impl Refused for Stmt {
    fn construct(&self) -> (Construct, Option<String>) {
        match self {
            Stmt::FunctionDef(function) => (Construct::Function, word(function.name.as_str())),
            Stmt::Return(_)
            | Stmt::For(_)
            | Stmt::While(_)
            | Stmt::If(_)
            | Stmt::Break(_)
            | Stmt::Continue(_) => (Construct::Statement, keyword(self).map(str::to_owned)),
            Stmt::AnnAssign(_) => (Construct::Annotation, None),
            _ => (Construct::Statement, keyword(self).map(str::to_owned)),
        }
    }
}
impl Refused for Expr {
    fn construct(&self) -> (Construct, Option<String>) {
        match self {
            Expr::Call(call) => (Construct::Call, callee(&call.func)),
            Expr::Name(name) => (
                if name.ctx == ExprContext::Load {
                    Construct::Name
                } else {
                    Construct::Assign
                },
                word(name.id.as_str()),
            ),
            Expr::Attribute(attribute) => (
                Construct::Attribute,
                match &*attribute.value {
                    Expr::Name(base) => Some(format!("{}.{}", base.id, attribute.attr)),
                    _ => word(attribute.attr.as_str()),
                },
            ),
            Expr::FString(_) => (Construct::FString, None),
            Expr::Generator(_) => (Construct::Generator, None),
            Expr::Lambda(_) => (Construct::Lambda, None),
            Expr::Await(_) => (Construct::Await, None),
            Expr::Starred(_) => (Construct::Expansion, None),
            Expr::Set(_) | Expr::SetComp(_) => (Construct::Set, None),
            Expr::Named(_) => (Construct::Expression, None),
            Expr::Yield(_) | Expr::YieldFrom(_) => (Construct::Statement, word("yield")),
            _ => (Construct::Expression, None),
        }
    }
}
impl Refused for ExprCall {
    fn construct(&self) -> (Construct, Option<String>) {
        (Construct::Call, callee(&self.func))
    }
}
impl<'src> Gate<'src> {
    fn line(&self, pos: usize) -> usize {
        self.lines.partition_point(|start| *start <= pos)
    }
    fn workflow(&self) -> bool {
        matches!(self.profile, Profile::Workflow | Profile::Inspect)
    }
    fn fail(&mut self, node: &(impl Ranged + Refused)) {
        let (construct, name) = node.construct();
        self.refuse(node, construct, name);
    }
    fn refuse(&mut self, node: &impl Ranged, construct: Construct, name: Option<String>) {
        if self.error.is_none() {
            let detail = Some(ScriptFailureDetail::Syntax { construct, name })
                .filter(ScriptFailureDetail::is_valid);
            self.error = Some((node.start().to_usize(), detail));
        }
    }
    fn text(&self, node: &impl Ranged) -> &'src str {
        &self.source[node.start().to_usize()..node.end().to_usize()]
    }
    fn symbol(&self, name: &str) -> Option<Symbol> {
        std::iter::once(&self.scope)
            .chain(self.outer.iter().rev())
            .find_map(|scope| scope.symbols.get(name).copied())
    }
    fn bind(&mut self, name: &str, symbol: Symbol) -> bool {
        if self.profile == Profile::Interactive && name == "fail"
            || pinned(name)
            || self.workflow() && has(SPEC, name)
            || self.interactive_call(name).is_some()
            || self
                .symbol(name)
                .is_some_and(|prior| prior != Symbol::Variable || symbol != Symbol::Variable)
        {
            return false;
        }
        self.scope.symbols.insert(name.to_owned(), symbol);
        true
    }
    fn receiver(&self, x: &str) -> bool {
        self.scope.receiver.as_deref() == Some(x)
    }
    fn callback(&mut self, expr: &Expr, arity: usize) -> bool {
        matches!(expr,Expr::Name(n) if self.symbol(&n.id)==Some(Symbol::Coroutine(arity)))
            && self.callback_sites.insert(expr.start().to_usize())
    }
    fn callbacks(&mut self, name: &str, args: &Arguments) -> bool {
        if name == "workflow" {
            return args
                .keywords
                .iter()
                .find(|k| k.arg.as_ref().is_some_and(|x| x.as_str() == "run"))
                .map(|k| &k.value)
                .or_else(|| args.args.get(1))
                .is_some_and(|e| self.callback(e, 2));
        }
        let Some((_, method)) = name.split_once('.') else {
            return true;
        };
        let callback = match method {
            "parallel" => last_argument(args, &["members"]),
            "each" | "each_signal" => {
                let key = if method == "each" {
                    "subscribers"
                } else {
                    "callback"
                };
                args.keywords
                    .iter()
                    .find(|k| k.arg.as_deref() == Some(key))
                    .map(|k| &k.value)
            }
            _ => return true,
        };
        let Some(callback) = callback else {
            return false;
        };
        if method == "each_signal" {
            return self.callback(callback, 2);
        }
        let Expr::Dict(d) = callback else {
            return false;
        };
        let arity = if method == "parallel" { 1 } else { 2 };
        let mut names = BTreeSet::new();
        !d.items.is_empty()
            && d.items.iter().all(|item| {
                let Some(Expr::StringLiteral(k)) = &item.key else {
                    return false;
                };
                names.insert(k.value.to_str()) && self.callback(&item.value, arity)
            })
    }
    fn interactive_call(&self, name: &str) -> Option<ScriptFunction> {
        (self.profile == Profile::Interactive)
            .then(|| ScriptFunction::from_qualified_name(name))
            .flatten()
    }
    fn coordinates(&self, start: usize) -> (u32, usize) {
        let line = self.line(start);
        let column = self.source[self.lines[line - 1]..start].chars().count() + 1;
        (line as u32 + self.library_offset.unwrap_or(0), column)
    }
    fn checked(&self, start: usize, function: &str) -> String {
        if self.profile != Profile::Interactive {
            return function.into();
        }
        let (line, column) = self.coordinates(start);
        let mark = if self.library_offset.is_none() {
            ",True"
        } else {
            ""
        };
        format!("_g_checked({line},{column},{function}{mark})")
    }
    fn preserve_keyword_order(&mut self, args: &Arguments) {
        let mut unpacks = args
            .keywords
            .iter()
            .enumerate()
            .filter(|(_, k)| k.arg.is_none());
        if let Some((index, unpack)) = unpacks.next()
            && index + 1 < args.keywords.len()
            && unpacks.next().is_none()
        {
            let start = unpack.start().to_usize();
            self.edits.push((start, start, "**{}, ".into()));
        }
    }
    fn host(
        &mut self,
        c: &ruff_python_ast::ExprCall,
        name: &str,
        interactive: Option<ScriptFunction>,
    ) -> bool {
        let start = c.func.start().to_usize();
        let checked = match name {
            "str" if !self.helper => Some("_g_str"),
            "fail" if self.profile == Profile::Interactive => Some("_g_script_fail"),
            _ if self.symbol(name) == Some(Symbol::Export) => Some(name),
            _ => None,
        };
        if let Some(function) = checked {
            self.edits.push((
                start,
                c.func.end().to_usize(),
                self.checked(start, function),
            ));
            return true;
        }
        let (line, column) = self.coordinates(start);
        if let Some(function) = interactive {
            if function.preamble_only() && self.library_offset.is_none() {
                self.fail(c);
                return true;
            }
            self.preserve_keyword_order(&c.arguments);
            let mut keys = BTreeSet::new();
            for keyword in &c.arguments.keywords {
                if let Some(key) = &keyword.arg {
                    if !keys.insert(key.as_str()) {
                        self.fail(c);
                    }
                } else if let Expr::Dict(options) = &keyword.value {
                    for item in &options.items {
                        if let Some(Expr::StringLiteral(key)) = &item.key
                            && !keys.insert(key.value.to_str())
                        {
                            self.fail(c);
                        }
                    }
                }
            }
            let positional = function.positional_parameters();
            let changes = if function.changes_state(false) {
                "True"
            } else if function.changes_state(true) {
                "None"
            } else {
                "False"
            };
            let owner = if function.preamble_only() {
                ",_g_data"
            } else {
                ""
            };
            self.edits.push((
                start,
                c.func.end().to_usize(),
                format!("_g_script_site({line},{column},'{name}',{positional:?},{changes}{owner})"),
            ));
            return true;
        }
        if self.profile == Profile::EmitOnly && name == "emit_signal" {
            if !c.arguments.keywords.is_empty() {
                self.fail(c)
            }
            self.edits.push((
                start,
                c.func.end().to_usize(),
                format!("_g_checked({line},{column},_g_emit)"),
            ));
            return true;
        }
        if !self.workflow() || self.helper {
            return false;
        }
        if has("create_model_spec create_project_spec", name) && !c.arguments.args.is_empty() {
            self.fail(c);
            return true;
        }
        let declaration = has(DECLARE, name) && self.outer.is_empty() || has(SPEC, name);
        if let Some((receiver, method)) = name.split_once('.')
            && self.receiver(receiver)
            && has(DIRECT, method)
            && self.awaited == Some(c.start().to_usize())
        {
            if !workflow_keywords(name, &c.arguments)
                || !self.callbacks(name, &c.arguments)
                || self.direct(c, receiver, method).is_none()
            {
                self.fail(c)
            }
            return true;
        }
        let op = name.split_once('.').is_some_and(|(r, m)| {
            self.receiver(r)
                && (has(OPS, m)
                    || m.strip_prefix("tickets.")
                        .is_some_and(|x| has(WORKFLOW_TICKETS, x)))
        }) && self.awaited == Some(c.start().to_usize());
        if declaration || op {
            if !workflow_keywords(name, &c.arguments) || !self.callbacks(name, &c.arguments) {
                self.fail(c)
            }
            self.edits.push((
                start,
                c.func.end().to_usize(),
                format!("_g_at({line},{column},{name})"),
            ));
            return true;
        }
        false
    }
    fn bind_module(&mut self, name: &str) -> bool {
        for end in name
            .match_indices('.')
            .map(|(i, _)| i)
            .chain(std::iter::once(name.len()))
        {
            let prefix = &name[..end];
            if self.symbol(prefix) != Some(Symbol::Module) && !self.bind(prefix, Symbol::Module) {
                return false;
            }
        }
        true
    }
    fn import(&mut self, name: &str) -> bool {
        if !self.workflow()
            || name.split('.').any(pinned)
            || monty_types::SANDBOX_MODULE_NAMES
                .contains(&name.split('.').next().unwrap_or_default())
            || !self
                .bundle
                .contains_key(&format!("{}.py", name.replace('.', "/")))
        {
            return false;
        }
        let base = name.replace('.', "/");
        self.imports.insert(format!("{base}.py"));
        for (end, _) in base.match_indices('/') {
            let init = format!("{}/__init__.py", &base[..end]);
            if self.bundle.contains_key(&init) {
                self.imports.insert(init);
            }
        }
        true
    }
}
impl<'a> Visitor<'a> for Gate<'_> {
    fn visit_parameter(&mut self, p: &'a Parameter) {
        let binding = if self.receiver(&p.name) {
            Symbol::Receiver
        } else {
            Symbol::Variable
        };
        if p.annotation.is_some() {
            self.refuse(p, Construct::Annotation, None);
        } else if self.scope.symbols.contains_key(p.name.as_str()) || !self.bind(&p.name, binding) {
            self.refuse(p, Construct::Parameter, word(p.name.as_str()));
        }
    }
    fn visit_stmt(&mut self, s: &'a Stmt) {
        if self.error.is_some() {
            return;
        }
        match s {
            Stmt::FunctionDef(f) => {
                let args = &f.parameters;
                let symbol = if f.is_async {
                    Symbol::Coroutine(args.args.len())
                } else {
                    Symbol::Function
                };
                if !f.decorator_list.is_empty()
                    || f.type_params.is_some()
                    || f.returns.is_some()
                    || self.outer.len() >= 32
                    || !(self.library_offset.is_some() && self.outer.is_empty()
                        || self.bind(&f.name, symbol))
                {
                    self.refuse(
                        s,
                        if !f.decorator_list.is_empty() {
                            Construct::Decorator
                        } else if f.type_params.is_some() || f.returns.is_some() {
                            Construct::Annotation
                        } else if self.outer.len() >= 32 {
                            Construct::Depth
                        } else {
                            Construct::Function
                        },
                        word(f.name.as_str()),
                    );
                    return;
                }
                let mut local = Scope::default();
                if f.is_async {
                    if args.args.is_empty()
                        || !self.workflow()
                        || self.helper
                        || args.vararg.is_some()
                        || args.kwarg.is_some()
                        || !args.kwonlyargs.is_empty()
                        || !args.posonlyargs.is_empty()
                        || args.args.iter().any(|arg| arg.default.is_some())
                    {
                        self.refuse(
                            s,
                            if self.workflow() {
                                Construct::Function
                            } else {
                                Construct::Statement
                            },
                            if self.workflow() {
                                word(f.name.as_str())
                            } else {
                                word("async")
                            },
                        );
                        return;
                    }
                    let first = &args.args[0];
                    local.receiver = Some(first.parameter.name.to_string());
                    if self.entry.as_deref() == Some(f.name.as_str()) && self.outer.is_empty() {
                        let mut mentions = BTreeMap::new();
                        let mut targets = BTreeSet::new();
                        ruff_python_ast::helpers::any_over_body(&f.body, |expr| {
                            if let Expr::Call(call) = expr
                                && let Expr::Attribute(attr) = &*call.func
                                && matches!(&*attr.value,Expr::Name(name) if name.id.as_str()==first.parameter.name.as_str())
                            {
                                for key in ["model", "project"] {
                                    if let Some(keyword) = call.arguments.find_keyword(key)
                                        && matches!(keyword.value, Expr::Name(_))
                                    {
                                        targets.insert(keyword.value.start());
                                    }
                                }
                            }
                            if let Expr::Name(n) = expr
                                && !targets.contains(&expr.start())
                            {
                                *mentions.entry(n.id.to_string()).or_insert(0) += 1;
                            }
                            false
                        });
                        for a in f.body.iter().filter_map(Stmt::as_assign_stmt) {
                            if let [Expr::Name(name)] = a.targets.as_slice()
                                && mentions.get(name.id.as_str()) == Some(&1)
                                && let Expr::Call(c) = a.value.as_ref()
                                && has("create_project_spec create_model_spec", self.text(&*c.func))
                                && c.arguments.args.is_empty()
                                && c.arguments.keywords.iter().all(|k| literal(&k.value, 0))
                            {
                                let spec = self.text(&*a.value).to_owned();
                                local.specs.insert(name.id.to_string(), spec);
                            }
                        }
                    }
                }
                self.outer.push(std::mem::replace(&mut self.scope, local));
                visitor::walk_stmt(self, s);
                if let Some(parent) = self.outer.pop() {
                    self.scope = parent
                }
                return;
            }
            Stmt::Import(i) => {
                for a in &i.names {
                    if a.asname.is_some() || !self.import(&a.name) || !self.bind_module(&a.name) {
                        self.fail(s)
                    }
                }
                return;
            }
            Stmt::ImportFrom(i) => {
                if i.level != 0 || !i.module.as_ref().is_some_and(|x| self.import(x)) {
                    self.fail(s)
                }
                for a in &i.names {
                    if a.asname.is_some()
                        || a.name.as_str() == "*"
                        || !self.bind(&a.name, Symbol::Imported)
                    {
                        self.fail(s)
                    }
                }
                return;
            }
            Stmt::Return(r) => {
                if self.outer.is_empty() {
                    if self.workflow() {
                        self.fail(s)
                    } else if let Some(value) = &r.value {
                        if matches!(value.as_ref(), Expr::NoneLiteral(_)) {
                            self.edits.push((
                                value.start().to_usize(),
                                value.end().to_usize(),
                                "_g_silent".into(),
                            ));
                            return;
                        }
                        let (line, column) = self.coordinates(value.start().to_usize());
                        let keyword_end = s.start().to_usize() + 6;
                        let end = s.end().to_usize();
                        self.edits.push((
                            keyword_end,
                            keyword_end,
                            format!(" _g_returned({line},{column},("),
                        ));
                        self.edits.push((end, end, "))".into()))
                    } else {
                        let end = s.end().to_usize();
                        self.edits.push((end, end, " _g_silent".into()))
                    }
                }
            }
            Stmt::Nonlocal(n)
                if self.workflow()
                    && n.names
                        .iter()
                        .all(|x| self.symbol(x) == Some(Symbol::Variable)) => {}
            Stmt::Delete(d) if d.targets.iter().any(|x| self.text(x) == "chat_data") => {
                self.code = Code::InvalidChatData;
                self.fail(s)
            }
            Stmt::Assign(_) | Stmt::Expr(_) | Stmt::Pass(_) => {}
            Stmt::AugAssign(a) if a.op == ruff_python_ast::Operator::Mod => {
                self.refuse(s, Construct::AugmentedAssign, None)
            }
            Stmt::AugAssign(_)
            | Stmt::For(_)
            | Stmt::If(_)
            | Stmt::While(_)
            | Stmt::Break(_)
            | Stmt::Continue(_)
                if !self.workflow() || !self.outer.is_empty() => {}
            _ => {
                self.fail(s);
                return;
            }
        }
        visitor::walk_stmt(self, s)
    }
    fn visit_expr(&mut self, e: &'a Expr) {
        if self.error.is_some() {
            return;
        }
        if self.depth >= 64 {
            self.refuse(e, Construct::Depth, None);
            return;
        }
        self.depth += 1;
        match e {
            Expr::Name(n) => {
                let x = n.id.as_str();
                if x == "chat_data" && n.ctx != ExprContext::Load {
                    self.code = Code::InvalidChatData;
                }
                if unsafe_name(x)
                    || self.symbol(x) == Some(Symbol::Receiver)
                    || matches!(self.symbol(x), Some(Symbol::Coroutine(_)))
                        && !self.callback_sites.remove(&e.start().to_usize())
                    || n.ctx != ExprContext::Load && !self.bind(x, Symbol::Variable)
                    || self.profile == Profile::Interactive && x == "fail"
                    || has(SCRIPT, x)
                    || self.interactive_call(x).is_some()
                    || has(DECLARE, x)
                    || self.workflow() && has(SPEC, x)
                    || has("tickets emit_signal", x)
                    || x == "chat_data" && !self.chat_data
                    || x == "args" && self.profile != Profile::Interactive
                {
                    self.fail(e)
                }
            }
            Expr::Await(a)
                if self.scope.receiver.is_some() && matches!(*a.value, Expr::Call(_)) =>
            {
                let old = self.awaited.replace(a.value.start().to_usize());
                self.visit_expr(&a.value);
                self.awaited = old
            }
            Expr::Call(c) => {
                let target = self.text(c.func.as_ref());
                let interactive = self.interactive_call(target);
                if c.arguments.keywords.iter().any(|k| k.arg.is_none()) && interactive.is_none() {
                    self.refuse(e, Construct::Expansion, None);
                    return;
                }
                if matches!(self.symbol(target), Some(Symbol::Coroutine(_))) {
                    if self.awaited != Some(c.start().to_usize())
                        || !c
                            .arguments
                            .args
                            .first()
                            .is_some_and(|arg| self.receiver(self.text(arg)))
                    {
                        self.fail(e);
                    }
                    for arg in c.arguments.args.iter().skip(1) {
                        self.visit_expr(arg)
                    }
                    for kw in &*c.arguments.keywords {
                        self.visit_keyword(kw)
                    }
                    self.depth -= 1;
                    return;
                }
                if !self.host(c, target, interactive) {
                    match &*c.func {
                        Expr::Name(n)
                            if is_script_builtin(&n.id)
                                || matches!(
                                    self.symbol(&n.id),
                                    Some(Symbol::Function | Symbol::Imported)
                                ) => {}
                        Expr::Attribute(a)
                            if is_script_method(&a.attr)
                                || self.symbol(self.text(a.value.as_ref()))
                                    == Some(Symbol::Module)
                                    && !unsafe_name(&a.attr) =>
                        {
                            self.visit_expr(&a.value)
                        }
                        Expr::Name(n) if self.definitions.contains(n.id.as_str()) => {
                            self.refuse(e, Construct::CallBeforeDefinition, word(n.id.as_str()))
                        }
                        _ => self.fail(e),
                    }
                }
                self.visit_arguments(&c.arguments)
            }
            Expr::Attribute(a) if a.ctx == ExprContext::Load => {
                let t = self.text(e);
                if t == "tickets.clear" && self.profile == Profile::Interactive
                    || t.split_once('.').is_some_and(|(r, x)| {
                        self.receiver(r) && matches!(x, "run_id" | "tickets.clear")
                    })
                {
                    if t.ends_with(".clear") {
                        self.edits.push((
                            e.start().to_usize(),
                            e.end().to_usize(),
                            "_g_clear".into(),
                        ))
                    }
                } else if self.symbol(self.text(a.value.as_ref())) != Some(Symbol::Module)
                    || unsafe_name(&a.attr)
                {
                    self.fail(e)
                }
            }
            Expr::BinOp(b) if b.op == ruff_python_ast::Operator::Mod => {
                if self.helper {
                    self.refuse(e, Construct::Format, None);
                } else {
                    let start = b.left.start().to_usize();
                    let end = b.left.end().to_usize();
                    self.edits.push((
                        start,
                        start,
                        format!("{}(", self.checked(start, "_g_number")),
                    ));
                    self.edits.push((end, end, ")".into()));
                    visitor::walk_expr(self, e);
                }
            }
            Expr::Dict(d) if d.items.iter().any(|item| item.key.is_none()) => {
                self.refuse(e, Construct::Expansion, None)
            }
            Expr::BoolOp(_)
            | Expr::BinOp(_)
            | Expr::UnaryOp(_)
            | Expr::If(_)
            | Expr::Dict(_)
            | Expr::ListComp(_)
            | Expr::DictComp(_)
            | Expr::Compare(_)
            | Expr::StringLiteral(_)
            | Expr::NumberLiteral(_)
            | Expr::BooleanLiteral(_)
            | Expr::NoneLiteral(_)
            | Expr::Subscript(_)
            | Expr::List(_)
            | Expr::Tuple(_)
            | Expr::Slice(_) => visitor::walk_expr(self, e),
            _ => self.fail(e),
        }
        self.depth -= 1;
    }
}
enum Unit<'a> {
    Helper,
    Entry(&'a BTreeSet<String>),
    Library(u32),
}

fn literal(expr: &Expr, depth: usize) -> bool {
    if depth >= 64 {
        return false;
    }
    let nested = |value: &Expr| literal(value, depth + 1);
    match expr {
        Expr::StringLiteral(_)
        | Expr::NumberLiteral(_)
        | Expr::BooleanLiteral(_)
        | Expr::NoneLiteral(_) => true,
        Expr::UnaryOp(u) => {
            matches!(
                u.op,
                ruff_python_ast::UnaryOp::USub | ruff_python_ast::UnaryOp::UAdd
            ) && matches!(&*u.operand, Expr::NumberLiteral(_))
        }
        Expr::List(l) => l.elts.iter().all(nested),
        Expr::Tuple(t) => t.elts.iter().all(nested),
        Expr::Dict(d) => d
            .items
            .iter()
            .all(|item| matches!(item.key, Some(Expr::StringLiteral(_))) && nested(&item.value)),
        _ => false,
    }
}

fn check<'a>(
    source: &'a str,
    profile: Profile,
    chat_data: bool,
    bundle: &'a Bundle,
    position: &mut Position,
    unit: Unit<'_>,
) -> Result<Gate<'a>, Failure> {
    let parsed = ruff_python_parser::parse_module(source).map_err(|e| {
        position.locate(source, e.location.start().to_usize());
        Code::Syntax
    })?;
    if let Some(error) = parsed.unsupported_syntax_errors().first() {
        position.locate(source, error.range.start().to_usize());
        return Err(Code::Syntax.into());
    }
    let entry = parsed.syntax().body.iter().find_map(|s| {
        let c = s.as_expr_stmt()?.value.as_call_expr()?;
        if c.func.as_name_expr()?.id != "workflow" {
            return None;
        }
        let run = &c.arguments.find_keyword("run")?.value;
        Some(run.as_name_expr()?.id.to_string())
    });
    let mut gate = Gate {
        entry,
        source,
        lines: std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect(),
        profile,
        chat_data,
        bundle,
        helper: matches!(unit, Unit::Helper),
        library_offset: match unit {
            Unit::Library(offset) => Some(offset),
            _ => None,
        },
        scope: Scope::default(),
        outer: vec![],
        callback_sites: BTreeSet::new(),
        imports: BTreeSet::new(),
        depth: 0,
        awaited: None,
        sites: vec![],
        edits: vec![],
        error: None,
        code: Code::Syntax,
        definitions: parsed
            .syntax()
            .body
            .iter()
            .filter_map(|statement| match statement {
                Stmt::FunctionDef(function) => Some(function.name.to_string()),
                _ => None,
            })
            .collect(),
    };
    match unit {
        Unit::Helper => {}
        Unit::Entry(exports) => {
            for name in exports {
                if !gate.bind(name, Symbol::Export) {
                    return Err(Code::Syntax.into());
                }
            }
        }
        Unit::Library(_) => {
            let mut names = BTreeSet::new();
            for stmt in &parsed.syntax().body {
                let name = match stmt {
                    Stmt::FunctionDef(f)
                        if !f.is_async
                            && f.parameters.posonlyargs.is_empty()
                            && f.parameters.vararg.is_none()
                            && f.parameters.kwarg.is_none()
                            && f.parameters
                                .args
                                .iter()
                                .chain(&f.parameters.kwonlyargs)
                                .all(|a| {
                                    a.default.as_deref().is_none_or(|value| literal(value, 0))
                                })
                            && gate.bind(&f.name, Symbol::Function) =>
                    {
                        Some(f.name.as_str())
                    }
                    Stmt::Assign(a) if a.targets.len() == 1 && literal(&a.value, 0) => {
                        match &a.targets[0] {
                            Expr::Name(n) => Some(n.id.as_str()),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if !name.is_some_and(|n| n.is_ascii() && n != "preamble" && names.insert(n)) {
                    position.locate(source, stmt.start().to_usize());
                    return Err(Code::Syntax.into());
                }
            }
        }
    }
    for s in &parsed.syntax().body {
        gate.visit_stmt(s);
    }
    if let Some((offset, detail)) = gate.error {
        position.locate(source, offset);
        return Err(Failure {
            code: gate.code,
            detail,
        });
    }
    if !gate.workflow() {
        let mut tokens = parsed.tokens().iter().peekable();
        for &pos in &gate.lines {
            while tokens.peek().is_some_and(|t| t.end().to_usize() <= pos) {
                tokens.next();
            }
            if !tokens.peek().is_some_and(|t| t.start().to_usize() < pos) {
                gate.edits.push((pos, pos, "    ".into()))
            }
        }
    }
    Ok(gate)
}
impl Gate<'_> {
    fn rewrite(mut self) -> Result<(String, Columns), Code> {
        let mut code = String::with_capacity(self.source.len());
        let mut columns = Columns(Vec::with_capacity(self.edits.len()));
        self.edits.sort();
        let mut cursor = 0;
        for (start, end, replacement) in std::mem::take(&mut self.edits) {
            let gap = self.source.get(cursor..start).ok_or(Code::Syntax)?;
            code.push_str(gap);
            let line = self.line(start) as u32;
            let (original_start, generated_start) =
                if let Some(previous) = columns.0.last().filter(|edit| edit.line == line) {
                    let width = gap.chars().count() as u32;
                    (
                        previous.original_end + width,
                        previous.generated_end + width,
                    )
                } else {
                    let column = self.source[self.lines[line as usize - 1]..start]
                        .chars()
                        .count() as u32
                        + 1;
                    (column, column)
                };
            columns.0.push(ColumnEdit {
                line,
                generated_start,
                generated_end: generated_start + replacement.chars().count() as u32,
                original_start,
                original_end: original_start + self.source[start..end].chars().count() as u32,
            });
            code.push_str(&replacement);
            cursor = end;
        }
        code.push_str(&self.source[cursor..]);
        Ok((code, columns))
    }
}
const MAX_SNIPPET_BYTES: usize = 65536;
pub(super) const HOST_LIBRARY_BASE: u32 = MAX_SNIPPET_BYTES as u32 + 1;
pub(super) struct LibraryMap {
    pub file: String,
    pub offset: u32,
    pub lines: u32,
    pub columns: Columns,
}
impl LibraryMap {
    pub(super) fn contains(&self, line: u32) -> bool {
        self.offset < line && line <= self.offset + self.lines
    }
}

pub(super) fn compile(
    source: &str,
    p: Profile,
    chat_data: bool,
    bundle: &Bundle,
    position: &mut Position,
    libraries: &[ScriptLibrary],
    maps: &mut Vec<LibraryMap>,
) -> Result<(String, u32, Columns), Failure> {
    let wf = matches!(p, Profile::Workflow | Profile::Inspect);
    if !wf && source.len() > MAX_SNIPPET_BYTES {
        return Err(Code::DataLimit.into());
    }
    let mut graph = BTreeMap::new();
    for (path, text) in bundle {
        if path.ends_with(".py") {
            let helper = check(text, p, false, bundle, position, Unit::Helper)
                .inspect_err(|_| position.file = path.clone())?;
            graph.insert(path.clone(), helper.imports);
        }
    }
    while !graph.is_empty() {
        let before = graph.len();
        let ready = graph
            .iter()
            .filter(|(_, deps)| deps.is_empty())
            .map(|(path, _)| path.clone())
            .collect::<BTreeSet<_>>();
        graph.retain(|path, deps| {
            deps.retain(|dep| !ready.contains(dep));
            !ready.contains(path)
        });
        if graph.len() == before {
            if let Some((path, _)) = graph.first_key_value() {
                position.file = path.clone();
            }
            return Err(Code::Syntax.into());
        }
    }

    let mut code = format!(
        "_g_saved = {}\n_g_workflow = {}\n_g_limit = {}\n_g_program = [{PROGRAM_LIMIT}]\n{}\n",
        if chat_data { "chat_data" } else { "None" },
        if wf { "True" } else { "False" },
        limit(p),
        include_str!("common.py")
    );
    let mut exports = BTreeSet::new();
    if wf {
        code.push_str(include_str!("async.py"));
        code.push_str(include_str!("workflow.py"));
        code.push('\n')
    } else {
        let mut bindings = String::new();
        let mut remaining = MAX_SELECTED_BYTES;
        let mut files = BTreeSet::new();
        let mut offset = code.lines().count() as u32;
        for (index, lib) in libraries.iter().enumerate() {
            if !valid_library_id(&lib.id) || !valid_group(&lib.group) || !files.insert(&lib.id) {
                return Err(Code::Syntax.into());
            }
            position.file = format!("{}.py", lib.id);
            if lib.source.len() > MAX_LIBRARY_BYTES {
                return Err(Code::DataLimit.into());
            }
            remaining = remaining
                .checked_sub(lib.source.len())
                .ok_or(Code::DataLimit)?;
            let gate = check(
                &lib.source,
                p,
                chat_data,
                bundle,
                position,
                Unit::Library(HOST_LIBRARY_BASE + offset + 1),
            )?;
            for name in &lib.exports {
                if gate.symbol(name) != Some(Symbol::Function) || !exports.insert(name.clone()) {
                    return Err(Code::Syntax.into());
                }
            }
            if lib.exports.is_empty() {
                continue;
            }
            let (body, columns) = gate.rewrite()?;
            let names = lib.exports.join(", ");
            let factory =
                format!("def _g_library{index}(_g_data):\n{body}\n    return ({names},)\n");
            maps.push(LibraryMap {
                file: position.file.clone(),
                offset: offset + 1,
                lines: lib.source.lines().count() as u32,
                columns,
            });
            offset += factory.lines().count() as u32;
            code.push_str(&factory);
            bindings.push_str(&format!(
                "    ({names},) = _g_library{index}(_g_preambles[{index}])\n"
            ));
        }
        position.file = "main.py".into();
        code.push_str("def _g_entry():\n");
        code.push_str(&bindings);
    }
    let gate = check(
        source,
        p,
        chat_data,
        bundle,
        position,
        Unit::Entry(&exports),
    )?;
    for site in &gate.sites {
        code.push_str(site);
    }
    let (body, columns) = gate.rewrite()?;
    let offset = code.lines().count() as u32;
    code.push_str(&body);
    code.push_str(match p {
        Profile::Inspect => "\nNone",
        Profile::Workflow => "\n_g_finish(await _g_run(), None)",
        Profile::EmitOnly => "\n    return _g_silent\n_g_finish(_g_entry(), _g_saved)",
        _ => "\n    return _g_empty\n_g_finish(_g_entry(), _g_saved)",
    });
    Ok((code, offset, columns))
}

impl Gate<'_> {
    fn direct(
        &mut self,
        call: &ruff_python_ast::ExprCall,
        receiver: &str,
        spelling: &str,
    ) -> Option<()> {
        let method = match spelling {
            "run_shell" => "start_chat",
            "run_shell_blocking" => "start_chat_blocking",
            other => other,
        };
        let shorthand = method != spelling;
        let required: &[&str] = match method {
            "resume_chat" | "resume_chat_blocking" => &["chat_id", "prompt"],
            "fork" => &["checkpoint", "prompt"],
            "get_turn" => &["receipt"],
            _ => &["prompt"],
        };
        let args = &call.arguments;
        if args.args.len() > required.len() {
            return None;
        }
        let mut fields: BTreeMap<_, _> = required.iter().copied().zip(args.args.iter()).collect();
        for keyword in &args.keywords {
            let mut key = keyword.arg.as_deref()?;
            if shorthand && key == "command" {
                key = "prompt"
            }
            if fields.insert(key, &keyword.value).is_some() {
                return None;
            }
        }
        if required.iter().any(|k| !fields.contains_key(k)) {
            return None;
        }
        let signals = has("each each_signal collect_signals", method);
        if signals && !(fields.contains_key("signal") && fields.contains_key("schema"))
            || method == "ask" && fields.contains_key("fields") == fields.contains_key("choices")
        {
            return None;
        }
        let start = call.func.start().to_usize();
        let (line, column) = self.coordinates(start);
        let mut settings = format!("'method':'{method}','line':{line},'column':{column}");
        let shell = shorthand
            || matches!(fields.get("agent_id"),Some(Expr::StringLiteral(s)) if s.value.to_str()=="shell");
        if shell
            && (!method.starts_with("start_chat")
                || !matches!(fields.get("prompt"), Some(Expr::StringLiteral(_)))
                || fields.contains_key("model"))
        {
            return None;
        }
        if shorthand {
            settings.push_str(",'agent_id':'shell'")
        }
        for (key, value) in fields {
            let chat = method.starts_with("start_chat") || signals || method == "fork";
            match key {
                "prompt" if !matches!(value, Expr::StringLiteral(_)) => continue,
                "prompt" | "name" => {}
                "agent_id" if chat && !shorthand && matches!(value, Expr::StringLiteral(_)) => {}
                "permission_mode" | "script_permissions" if chat => {}
                "fields" | "choices" if method == "ask" => {}
                "schema" | "signal" if signals => {}
                "callback" if method == "each_signal" => continue,
                "subscribers" if method == "each" => continue,
                "model" | "project" if chat => {
                    let constructor = if key == "model" {
                        "create_model_spec"
                    } else {
                        "create_project_spec"
                    };
                    if let Expr::Name(n) = value
                        && let Some(spec) = self.scope.specs.get(n.id.as_str())
                        && spec.starts_with(constructor)
                    {
                        settings.push_str(&format!(",'{key}':{spec}"));
                        continue;
                    }
                    if matches!(value, Expr::Dict(_)) && literal(value, 0) {
                        settings.push_str(&format!(
                            ",'{key}_dynamic':True,'{key}':{}",
                            self.text(value)
                        ));
                        continue;
                    }
                    if !literal(value, 0)
                        && !matches!(value,Expr::Call(c) if self.text(&*c.func)==constructor && c.arguments.args.is_empty() && c.arguments.keywords.iter().all(|k|literal(&k.value,0)))
                    {
                        settings.push_str(&format!(",'{key}_dynamic':True"));
                        continue;
                    }
                    settings.push_str(&format!(",'{key}':{}", self.text(value)));
                    continue;
                }
                "data" if method != "get_turn" => continue,
                "check" if method.ends_with("_blocking") || method == "get_turn" => {
                    continue;
                }
                "allow_steer" if method.starts_with("resume_chat") => continue,
                "wait" if method == "get_turn" => continue,
                _ if required.contains(&key) => continue,
                "agent_id" | "check" | "wait" | "allow_steer" | "data" => return None,
                _ => {
                    settings.push_str(&format!(",'unknown_setting':'{key}'"));
                    break;
                }
            }
            if !literal(value, 0) {
                return None;
            }
            settings.push_str(&format!(",'{key}':{}", self.text(value)));
            if has("fields choices schema script_permissions", key) {
                let start = value.start().to_usize();
                let end = value.end().to_usize();
                let mut replacement = String::from("None");
                replacement.extend(self.text(value).chars().filter(|c| *c == '\n'));
                if let Some((_, last)) = self.text(value).rsplit_once('\n') {
                    replacement.push_str(&" ".repeat(last.chars().count()));
                }
                self.edits.push((start, end, replacement));
            }
        }
        let index = self.sites.len();
        self.sites.push(format!(
            "_g_site{index} = _g_at({line},{column},_g_site)({{{settings}}})\n"
        ));
        let target = format!("_g_direct({receiver},_g_site{index},'{method}',{required:?})");
        self.edits.push((
            start,
            call.func.end().to_usize(),
            format!("_g_at({line},{column},{target})"),
        ));
        Some(())
    }
}
