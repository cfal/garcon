use super::{BTreeSet, Definition, Expr, Library, Stmt, Symbols, span};
use crate::{script::ScriptFunction, ticket_commands::TicketAction};
use ruff_python_ast::{
    ExprContext, Number, Operator, UnaryOp,
    visitor::{self, Visitor},
};
use std::collections::BTreeMap;

const PURE: &str = "len range enumerate sorted sum min max abs all any zip reversed round int float bool list dict tuple";
const METHODS: &str = "get keys values items copy update append extend insert pop remove reverse sort count index join split splitlines strip lstrip rstrip lower upper replace startswith endswith find isdigit isalpha";

fn has(words: &str, name: &str) -> bool {
    words.split_ascii_whitespace().any(|word| word == name)
}

pub fn is_script_method(name: &str) -> bool {
    has(METHODS, name)
}

pub fn is_script_builtin(name: &str) -> bool {
    has(PURE, name)
}

fn pure(name: &str) -> bool {
    matches!(name, "str" | "fail") || is_script_builtin(name)
}

pub(super) fn reserved(name: &str) -> bool {
    !name.is_ascii()
        || name.starts_with('_')
        || ScriptFunction::from_qualified_name(name).is_some()
        || pure(name)
        || has(
            "preamble chat_data tickets args emit_signal agent shell user_decision workflow bundled_text type eval exec hash id repr print format open getattr setattr globals locals asyncio object super vars dir input bytes set frozenset",
            name,
        )
}

fn literal(expr: &Expr) -> bool {
    match expr {
        Expr::StringLiteral(_)
        | Expr::NumberLiteral(_)
        | Expr::BooleanLiteral(_)
        | Expr::NoneLiteral(_) => true,
        Expr::UnaryOp(u) => {
            matches!(u.op, UnaryOp::USub | UnaryOp::UAdd)
                && matches!(&*u.operand, Expr::NumberLiteral(_))
        }
        Expr::List(l) => l.elts.iter().all(literal),
        Expr::Tuple(t) => t.elts.iter().all(literal),
        Expr::Dict(d) => d
            .items
            .iter()
            .all(|item| matches!(item.key, Some(Expr::StringLiteral(_))) && literal(&item.value)),
        _ => false,
    }
}

fn is_dict_expr(expr: &Expr) -> bool {
    matches!(expr, Expr::Dict(_) | Expr::DictComp(_))
}

fn non_mapping_or_string(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::List(_)
            | Expr::Tuple(_)
            | Expr::ListComp(_)
            | Expr::NumberLiteral(_)
            | Expr::BooleanLiteral(_)
            | Expr::NoneLiteral(_)
            | Expr::Compare(_)
            | Expr::UnaryOp(_)
            | Expr::Attribute(_)
    )
}

fn non_mapping(expr: &Expr) -> bool {
    matches!(expr, Expr::StringLiteral(_)) || non_mapping_or_string(expr)
}

fn non_string_key(expr: &Expr) -> bool {
    is_dict_expr(expr) || non_mapping_or_string(expr)
}

fn is_zero(expr: &Expr) -> bool {
    match expr {
        Expr::NumberLiteral(number) => match &number.value {
            Number::Int(value) => value.as_u64() == Some(0),
            Number::Float(value) => *value == 0.0,
            Number::Complex { .. } => false,
        },
        Expr::UnaryOp(unary) if matches!(unary.op, UnaryOp::UAdd | UnaryOp::USub) => {
            is_zero(&unary.operand)
        }
        _ => false,
    }
}

fn accepts_host_call(function: ScriptFunction, args: &ruff_python_ast::Arguments) -> bool {
    let positional = function.positional_parameters();
    if args.args.len() > positional.len() {
        return false;
    }
    let mut supplied: BTreeMap<&str, Option<&Expr>> = positional
        .iter()
        .copied()
        .zip(&args.args)
        .map(|(param, expr)| (param, Some(expr)))
        .collect();
    let mut dynamic = false;
    for keyword in &args.keywords {
        match (&keyword.arg, &keyword.value) {
            (Some(name), value) => {
                if supplied.insert(name.as_str(), Some(value)).is_some() {
                    return false;
                }
            }
            (None, Expr::Dict(dict)) => {
                let mut later_dynamic = false;
                for item in dict.items.iter().rev() {
                    let Some(Expr::StringLiteral(key)) = &item.key else {
                        if item.key.as_ref().is_none_or(non_string_key) {
                            return false;
                        }
                        later_dynamic = true;
                        dynamic = true;
                        continue;
                    };
                    let value = (!later_dynamic).then_some(&item.value);
                    if supplied.insert(key.value.to_str(), value).is_some() {
                        return false;
                    }
                }
            }
            (None, expr) if non_mapping(expr) => return false,
            (None, _) => dynamic = true,
        }
    }
    if supplied.iter().any(|(key, value)| {
        positional.contains(key)
            && value.is_some_and(is_dict_expr)
            && !function.positional_accepts_dict(key)
    }) || !function.accepts_binding(supplied.keys().copied(), dynamic)
    {
        return false;
    }
    match function {
        ScriptFunction::AddRow
        | ScriptFunction::AddChatRow
        | ScriptFunction::StartChat
        | ScriptFunction::StartChildChat
        | ScriptFunction::ResumeChat
        | ScriptFunction::ResumeChildChat
        | ScriptFunction::ReplyParent
        | ScriptFunction::WatchTurns
        | ScriptFunction::WatchChildTurns => match supplied.get("type").copied().flatten() {
            Some(Expr::StringLiteral(kind)) => match kind.value.to_str() {
                "notice" | "info" | "error" => !supplied.contains_key("color"),
                _ => false,
            },
            _ => !supplied.contains_key("type") || !supplied.contains_key("color"),
        },
        ScriptFunction::Ticket(TicketAction::Read) => {
            !(supplied.contains_key("before_comment_sequence")
                && supplied
                    .get("comment_limit")
                    .copied()
                    .flatten()
                    .is_some_and(is_zero))
        }
        _ => true,
    }
}

fn explicit_keywords(args: &ruff_python_ast::Arguments) -> Option<BTreeSet<&str>> {
    let mut supplied = BTreeSet::new();
    for keyword in &args.keywords {
        if !keyword
            .arg
            .as_ref()
            .is_some_and(|key| supplied.insert(key.as_str()))
        {
            return None;
        }
    }
    Some(supplied)
}

fn accepts_helper_call(
    params: &ruff_python_ast::Parameters,
    args: &ruff_python_ast::Arguments,
) -> bool {
    let Some(unbound) = params.args.get(args.args.len()..) else {
        return false;
    };
    let Some(mut supplied) = explicit_keywords(args) else {
        return false;
    };
    unbound
        .iter()
        .chain(&params.kwonlyargs)
        .all(|arg| supplied.remove(arg.parameter.name.as_str()) || arg.default.is_some())
        && supplied.is_empty()
}

#[derive(Default)]
struct Scope {
    locals: BTreeSet<String>,
    reads: BTreeSet<String>,
    comprehensions: Vec<BTreeSet<String>>,
    definition: Definition,
    loops: usize,
    depth: usize,
    error: Option<String>,
}

struct Analysis<'a> {
    source: &'a str,
    symbols: &'a Symbols<'a>,
    library: &'a Library,
    scope: Scope,
}

impl Analysis<'_> {
    fn bind(&mut self, name: &str) {
        if reserved(name) || self.symbols.contains_key(name) {
            self.scope.error = Some(format!("Reserved or shadowed name {name}"))
        }
        self.scope
            .comprehensions
            .last_mut()
            .unwrap_or(&mut self.scope.locals)
            .insert(name.into());
    }
    fn comprehension(&mut self, generators: &[ruff_python_ast::Comprehension], outputs: &[&Expr]) {
        self.scope.comprehensions.push(BTreeSet::new());
        for generator in generators {
            if generator.is_async {
                self.scope.error = Some("Async comprehension".into());
                break;
            }
            self.visit_comprehension(generator);
        }
        for output in outputs {
            self.visit_expr(output);
        }
        self.scope.comprehensions.pop();
    }

    fn call(&mut self, c: &ruff_python_ast::ExprCall) {
        let target = &self.source[span(c.func.as_ref())];
        if let Some(function) = ScriptFunction::from_qualified_name(target) {
            if function.preamble_only() {
                self.scope.definition.data_functions.push(function);
            }
            if !accepts_host_call(function, &c.arguments) {
                self.scope.error = Some(format!("Invalid arguments to {target}"));
            }
        } else if target == "fail" {
            let args = &c.arguments;
            if !matches!((&*args.args, &*args.keywords), ([arg], []) if !matches!(arg, Expr::Starred(_)))
                && !matches!((&*args.args, &*args.keywords), ([], [kw]) if kw.arg.as_deref() == Some("message"))
            {
                self.scope.error = Some("Pass one argument to fail(message).".into());
            }
        } else if pure(target) {
            if !c.arguments.keywords.is_empty() {
                self.scope.error = Some(format!("Invalid arguments to {target}"));
            }
        } else if let Expr::Name(n) = &*c.func
            && let Some(Stmt::FunctionDef(f)) = self.symbols.get(n.id.as_str())
        {
            if !accepts_helper_call(&f.parameters, &c.arguments) {
                self.scope.error = Some(format!("Invalid arguments to {}", n.id));
            }
            self.scope.definition.dependencies.insert(n.id.to_string());
        } else if let Expr::Attribute(a) = &*c.func
            && is_script_method(&a.attr)
        {
            self.visit_expr(&a.value);
            if explicit_keywords(&c.arguments).is_none() {
                self.scope.error = Some("Invalid method keywords".into())
            }
        } else {
            self.scope.error = Some(format!("Unsupported call {target}"));
            return;
        }
        self.visit_arguments(&c.arguments);
    }
}

impl<'a> Visitor<'a> for Analysis<'_> {
    fn visit_stmt(&mut self, s: &'a Stmt) {
        if self.scope.error.is_some() {
            return;
        }
        match s {
            Stmt::For(f) if !f.is_async => {
                self.visit_expr(&f.iter);
                self.visit_expr(&f.target);
                self.scope.loops += 1;
                self.visit_body(&f.body);
                self.scope.loops -= 1;
                self.visit_body(&f.orelse);
                return;
            }
            Stmt::While(w) => {
                self.visit_expr(&w.test);
                self.scope.loops += 1;
                self.visit_body(&w.body);
                self.scope.loops -= 1;
                self.visit_body(&w.orelse);
                return;
            }
            Stmt::Raise(_) | Stmt::Assert(_) => {
                self.scope.error =
                    Some(r#"Use fail("message") instead of raise or assert."#.into());
                return;
            }
            Stmt::Break(_) | Stmt::Continue(_) if self.scope.loops > 0 => {}
            Stmt::AugAssign(a) if a.op != Operator::Mod => {}
            Stmt::Assign(_) | Stmt::Return(_) | Stmt::Expr(_) | Stmt::If(_) | Stmt::Pass(_) => {}
            _ => {
                self.scope.error = Some("Unsupported function statement".into());
                return;
            }
        }
        visitor::walk_stmt(self, s)
    }
    fn visit_expr(&mut self, e: &'a Expr) {
        if self.scope.error.is_some() {
            return;
        }
        if self.scope.depth >= 48 {
            self.scope.error = Some("Expression too deep".into());
            return;
        }
        self.scope.depth += 1;
        match e {
            Expr::Name(n) => {
                let name = n.id.as_str();
                if n.ctx != ExprContext::Load {
                    self.bind(name)
                } else if matches!(self.symbols.get(name), Some(Stmt::Assign(_))) {
                    self.scope.definition.dependencies.insert(name.into());
                } else if name == "chat_data" {
                    self.scope.definition.requires_chat_data = true;
                } else if name != "args"
                    && !self
                        .scope
                        .comprehensions
                        .iter()
                        .rev()
                        .any(|bindings| bindings.contains(name))
                {
                    self.scope.reads.insert(name.into());
                }
            }
            Expr::Call(c) => self.call(c),
            Expr::StringLiteral(s) => {
                if let Some(group) = s.value.to_str().strip_prefix("self:") {
                    let range = span(e);
                    if !self.library.groups.contains_key(group)
                        || self.source[range.clone()].contains('\n')
                    {
                        self.scope.error = Some(format!("Invalid self reference self:{group}"))
                    } else {
                        self.scope
                            .definition
                            .references
                            .insert(range.start, (range.end, group.into()));
                    }
                }
            }
            Expr::Dict(d) => {
                let mut seen = BTreeSet::new();
                for item in &d.items {
                    if item.key.is_none()
                        || matches!(&item.key,Some(Expr::StringLiteral(s)) if !seen.insert(s.value.to_str()))
                    {
                        self.scope.error = Some("Duplicate or expanded dictionary key".into());
                        break;
                    }
                }
                visitor::walk_expr(self, e);
            }
            Expr::Attribute(a)
                if a.ctx == ExprContext::Load && &self.source[span(e)] == "tickets.clear" => {}
            Expr::ListComp(c) => self.comprehension(&c.generators, &[&c.elt]),
            Expr::DictComp(c) => {
                if let Some(key) = c.key.as_deref() {
                    self.comprehension(&c.generators, &[key, &c.value]);
                } else {
                    self.scope.error = Some("Dictionary expansion is unavailable".into());
                }
            }
            Expr::BoolOp(_)
            | Expr::BinOp(_)
            | Expr::UnaryOp(_)
            | Expr::If(_)
            | Expr::Compare(_)
            | Expr::NumberLiteral(_)
            | Expr::BooleanLiteral(_)
            | Expr::NoneLiteral(_)
            | Expr::Subscript(_)
            | Expr::List(_)
            | Expr::Tuple(_)
            | Expr::Slice(_) => visitor::walk_expr(self, e),
            _ => self.scope.error = Some("Unsupported expression".into()),
        }
        self.scope.depth -= 1;
    }
}

pub(super) fn analyze(
    source: &str,
    stmt: &Stmt,
    symbols: &Symbols<'_>,
    library: &Library,
) -> Result<Definition, String> {
    let mut a = Analysis {
        source,
        symbols,
        library,
        scope: Scope::default(),
    };
    match stmt {
        Stmt::Assign(assign) if literal(&assign.value) => a.visit_expr(&assign.value),
        Stmt::FunctionDef(f) => {
            let p = &f.parameters;
            if f.is_async
                || !f.decorator_list.is_empty()
                || f.type_params.is_some()
                || f.returns.is_some()
                || p.vararg.is_some()
                || p.kwarg.is_some()
                || !p.posonlyargs.is_empty()
            {
                return Err("Expected a plain synchronous function".into());
            }
            let mut params = Vec::new();
            for (index, arg) in p.args.iter().chain(&p.kwonlyargs).enumerate() {
                if index == p.args.len() {
                    params.push("*".into());
                }
                let name = arg.parameter.name.as_str();
                if arg.parameter.annotation.is_some() || a.scope.locals.contains(name) {
                    return Err(format!("Invalid parameter {name}"));
                }
                a.bind(name);
                if let Some(default) = &arg.default {
                    if !literal(default) {
                        return Err("Expected a literal default".into());
                    }
                    a.visit_expr(default);
                    params.push(format!("{name}=..."));
                } else {
                    params.push(name.into())
                }
            }
            a.scope.definition.signature = Some(format!("{}({})", f.name, params.join(", ")));
            a.visit_body(&f.body);
        }
        _ => return Err("Expected a literal constant".into()),
    }
    if let Some(error) = a.scope.error {
        return Err(error);
    }
    if let Some(name) = a.scope.reads.difference(&a.scope.locals).next() {
        return Err(format!("Unknown variable {name}"));
    }
    Ok(a.scope.definition)
}
