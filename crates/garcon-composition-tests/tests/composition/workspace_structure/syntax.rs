use std::collections::BTreeMap;
use std::path::Path;

use syn::parse::discouraged::Speculative;
use syn::spanned::Spanned;
use syn::visit::Visit;

use super::crates_root;
use super::panic_sites::{expr_attrs, item_attrs, test_code};

pub(super) type Position = (usize, usize);

fn start(span: proc_macro2::Span) -> Position {
    let start = span.start();
    (start.line, start.column)
}

fn parse<T: syn::parse::Parse>(pattern: &str) -> T {
    syn::parse_str(pattern).unwrap_or_else(|error| panic!("pattern {pattern:?}: {error}"))
}

type MacroBodies = BTreeMap<Position, Vec<syn::Expr>>;

pub(super) struct Source {
    path: String,
    file: syn::File,
    macro_bodies: MacroBodies,
}

impl Source {
    pub(super) fn at(path: &str) -> Self {
        Self::read(&crates_root().join(path))
    }

    pub(super) fn read(path: &Path) -> Self {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        Self::parse(&path.display().to_string(), &text)
    }

    pub(super) fn parse(path: &str, text: &str) -> Self {
        let file = syn::parse_file(text).unwrap_or_else(|error| panic!("{path}: {error}"));
        let mut reader = MacroBodyReader::default();
        reader.visit_file(&file);
        Self {
            path: path.to_owned(),
            file,
            macro_bodies: reader.0,
        }
    }

    pub(super) fn production(&self) -> Scope<'_> {
        self.excluding(test_code)
    }

    pub(super) fn excluding(&self, skip: fn(&[syn::Attribute]) -> bool) -> Scope<'_> {
        let mut scope = Scope::new(skip, &self.macro_bodies);
        scope.visit_file(&self.file);
        scope
    }

    pub(super) fn whole(&self) -> Scope<'_> {
        let mut scope = Scope::new(|_| false, &self.macro_bodies);
        scope.visit_file(&self.file);
        scope
    }

    pub(super) fn function(&self, name: &str) -> Scope<'_> {
        #[derive(Default)]
        struct Functions<'a> {
            name: String,
            found: Vec<&'a syn::Block>,
        }
        impl<'a> Visit<'a> for Functions<'a> {
            fn visit_item(&mut self, item: &'a syn::Item) {
                if !test_code(item_attrs(item)) {
                    syn::visit::visit_item(self, item);
                }
            }
            fn visit_item_fn(&mut self, function: &'a syn::ItemFn) {
                if function.sig.ident == self.name {
                    self.found.push(&function.block);
                }
                syn::visit::visit_item_fn(self, function);
            }
            fn visit_impl_item_fn(&mut self, function: &'a syn::ImplItemFn) {
                if function.sig.ident == self.name && !test_code(&function.attrs) {
                    self.found.push(&function.block);
                }
                syn::visit::visit_impl_item_fn(self, function);
            }
        }
        let mut functions = Functions {
            name: name.to_owned(),
            ..Functions::default()
        };
        functions.visit_file(&self.file);
        assert_eq!(
            functions.found.len(),
            1,
            "{} defines {} production functions named {name}",
            self.path,
            functions.found.len()
        );
        let mut scope = Scope::new(test_code, &self.macro_bodies);
        scope.visit_block(functions.found[0]);
        scope
    }

    pub(super) fn binding(&self, name: &str) -> Scope<'_> {
        let production = self.production();
        let init = production
            .locals
            .iter()
            .find_map(|(_, local)| match (&local.pat, &local.init) {
                (syn::Pat::Ident(pat), Some(init)) if pat.ident == name => Some(&init.expr),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{} binds no {name}", self.path));
        let mut scope = Scope::new(test_code, &self.macro_bodies);
        scope.visit_expr(init);
        scope
    }

    pub(super) fn implements(&self, name: &str) -> bool {
        self.production()
            .impls
            .iter()
            .any(|trait_name| trait_name == name)
    }

    pub(super) fn struct_fields(&self, name: &str) -> Vec<String> {
        #[derive(Default)]
        struct Structs<'a> {
            name: String,
            found: Vec<&'a syn::ItemStruct>,
        }
        impl<'a> Visit<'a> for Structs<'a> {
            fn visit_item(&mut self, item: &'a syn::Item) {
                if !test_code(item_attrs(item)) {
                    syn::visit::visit_item(self, item);
                }
            }
            fn visit_item_struct(&mut self, item: &'a syn::ItemStruct) {
                if item.ident == self.name {
                    self.found.push(item);
                }
            }
        }
        let mut structs = Structs {
            name: name.to_owned(),
            ..Structs::default()
        };
        structs.visit_file(&self.file);
        let [declaration] = structs.found[..] else {
            panic!(
                "{} declares {} production structs named {name}",
                self.path,
                structs.found.len()
            );
        };
        declaration
            .fields
            .iter()
            .filter_map(|field| field.ident.as_ref().map(ToString::to_string))
            .collect()
    }

    pub(super) fn declares_module(&self, name: &str) -> bool {
        self.whole().modules.iter().any(|module| module == name)
    }
}

pub(super) struct Scope<'a> {
    skip: fn(&[syn::Attribute]) -> bool,
    macro_bodies: &'a MacroBodies,
    pub(super) items: Vec<&'a syn::Item>,
    pub(super) paths: Vec<&'a syn::Path>,
    pub(super) exprs: Vec<(Position, &'a syn::Expr)>,
    locals: Vec<(Position, &'a syn::Local)>,
    macros: Vec<(Position, &'a syn::Macro)>,
    field_values: Vec<(String, &'a syn::Expr)>,
    idents: Vec<String>,
    impls: Vec<String>,
    modules: Vec<String>,
    inline_path: std::path::PathBuf,
    pub(super) external_modules: Vec<(std::path::PathBuf, &'a syn::ItemMod)>,
}

impl<'a> Scope<'a> {
    fn new(skip: fn(&[syn::Attribute]) -> bool, macro_bodies: &'a MacroBodies) -> Self {
        Self {
            skip,
            macro_bodies,
            items: Vec::new(),
            paths: Vec::new(),
            exprs: Vec::new(),
            locals: Vec::new(),
            macros: Vec::new(),
            field_values: Vec::new(),
            idents: Vec::new(),
            impls: Vec::new(),
            modules: Vec::new(),
            inline_path: std::path::PathBuf::new(),
            external_modules: Vec::new(),
        }
    }

    fn skips(&self, attrs: &[syn::Attribute]) -> bool {
        (self.skip)(attrs)
    }

    pub(super) fn positions(&self, pattern: &str) -> Vec<Position> {
        let pattern: syn::Expr = parse(pattern);
        self.exprs
            .iter()
            .filter(|(_, expr)| **expr == pattern)
            .map(|(position, _)| *position)
            .collect()
    }

    pub(super) fn contains(&self, pattern: &str) -> bool {
        !self.positions(pattern).is_empty()
    }

    pub(super) fn position(&self, pattern: &str) -> Position {
        *self
            .positions(pattern)
            .first()
            .unwrap_or_else(|| panic!("no expression {pattern}"))
    }

    pub(super) fn contains_binding(&self, pattern: &str) -> bool {
        let syn::Stmt::Local(pattern) = parse::<syn::Stmt>(pattern) else {
            panic!("{pattern:?} is not a let statement");
        };
        self.locals.iter().any(|(_, local)| **local == pattern)
    }

    pub(super) fn method_calls(&self, receiver: Option<&str>, method: &str) -> Vec<Position> {
        self.exprs
            .iter()
            .filter_map(|(position, expr)| match expr {
                syn::Expr::MethodCall(call)
                    if call.method == method
                        && receiver.is_none_or(|name| {
                            last_name(&call.receiver).as_deref() == Some(name)
                        }) =>
                {
                    Some(*position)
                }
                _ => None,
            })
            .collect()
    }

    pub(super) fn function_calls(&self, name: &str, qualified: bool) -> Vec<Position> {
        self.exprs
            .iter()
            .filter_map(|(position, expr)| {
                let (segments, is_qualified) = called_path(expr)?;
                (segments.last().is_some_and(|last| last == name) && (!qualified || is_qualified))
                    .then_some(*position)
            })
            .collect()
    }

    pub(super) fn calls_to(&self, path: &str) -> Vec<Position> {
        let suffix = format!("::{path}");
        self.exprs
            .iter()
            .filter_map(|(position, expr)| {
                let called = called_path(expr)?.0.join("::");
                (called == path || called.ends_with(&suffix)).then_some(*position)
            })
            .collect()
    }

    pub(super) fn calls_with_first_argument(&self, function: &str, argument: &str) -> bool {
        let (function, argument) = (parse(function), parse(argument));
        self.exprs
            .iter()
            .any(|(_, expr)| call_with_first_argument(expr, &function, &argument))
    }

    pub(super) fn awaits(&self) -> Vec<Position> {
        self.exprs
            .iter()
            .filter_map(|(_, expr)| match expr {
                syn::Expr::Await(expr) => Some(start(expr.await_token.span)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn macros_named(&self, name: &str) -> impl Iterator<Item = &syn::Macro> {
        self.macros.iter().filter_map(move |(_, mac)| {
            mac.path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == name)
                .then_some(*mac)
        })
    }

    pub(super) fn macro_position(&self, name: &str, first: &str) -> Position {
        self.macros
            .iter()
            .find(|(_, mac)| {
                mac.path.is_ident(name)
                    && matches!(
                        mac.tokens.clone().into_iter().next(),
                        Some(proc_macro2::TokenTree::Literal(literal))
                            if literal.to_string() == format!("{first:?}")
                    )
            })
            .map(|(position, _)| *position)
            .unwrap_or_else(|| panic!("no {name}!({first:?}, ...)"))
    }

    pub(super) fn field_values(&self, name: &str) -> Vec<&'a syn::Expr> {
        self.field_values
            .iter()
            .filter(|(field, _)| field == name)
            .map(|(_, expr)| *expr)
            .collect()
    }

    pub(super) fn struct_literals(&self, path: &str) -> Vec<&'a syn::ExprStruct> {
        let path: syn::Path = parse(path);
        self.exprs
            .iter()
            .filter_map(|(_, expr)| match expr {
                syn::Expr::Struct(literal) if literal.path == path => Some(literal),
                _ => None,
            })
            .collect()
    }

    pub(super) fn contains_within(&self, expr: &'a syn::Expr, pattern: &str) -> bool {
        let mut scope = Scope::new(self.skip, self.macro_bodies);
        scope.visit_expr(expr);
        scope.contains(pattern)
    }

    pub(super) fn mentions(&self, ident: &str) -> bool {
        self.idents.iter().any(|name| name == ident)
    }

    pub(super) fn mention_count(&self, ident: &str) -> usize {
        self.idents.iter().filter(|name| *name == ident).count()
    }

    pub(super) fn mentions_part(&self, part: &str) -> bool {
        self.idents.iter().any(|name| name.contains(part))
    }
}

pub(super) fn called_path(expr: &syn::Expr) -> Option<(Vec<String>, bool)> {
    let syn::Expr::Call(call) = expr else {
        return None;
    };
    let syn::Expr::Path(path) = &*call.func else {
        return None;
    };
    let mut segments = Vec::new();
    let mut trait_segments = 0;
    if let Some(qself) = &path.qself {
        if let syn::Type::Path(owner) = &*qself.ty {
            segments.extend(
                owner
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string()),
            );
        }
        trait_segments = qself.position;
    }
    segments.extend(
        path.path
            .segments
            .iter()
            .skip(trait_segments)
            .map(|segment| segment.ident.to_string()),
    );
    Some((
        segments,
        path.qself.is_some() || path.path.segments.len() > 1,
    ))
}

fn last_name(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Field(field) => match &field.member {
            syn::Member::Named(name) => Some(name.to_string()),
            syn::Member::Unnamed(_) => None,
        },
        syn::Expr::Path(path) => path.path.get_ident().map(ToString::to_string),
        syn::Expr::Paren(inner) => last_name(&inner.expr),
        syn::Expr::Reference(inner) => last_name(&inner.expr),
        _ => None,
    }
}

pub(super) fn is_call_with_first_argument(
    expr: &syn::Expr,
    function: &str,
    argument: &str,
) -> bool {
    call_with_first_argument(expr, &parse(function), &parse(argument))
}

fn call_with_first_argument(expr: &syn::Expr, function: &syn::Expr, argument: &syn::Path) -> bool {
    let syn::Expr::Call(call) = expr else {
        return false;
    };
    *call.func == *function
        && match call.args.first() {
            Some(syn::Expr::Struct(literal)) => literal.path == *argument,
            Some(syn::Expr::Call(inner)) => {
                matches!(&*inner.func, syn::Expr::Path(path) if path.path == *argument)
            }
            Some(syn::Expr::Path(path)) => path.path == *argument,
            _ => false,
        }
}

fn macro_body(tokens: proc_macro2::TokenStream) -> Vec<syn::Expr> {
    fn read(input: syn::parse::ParseStream<'_>) -> syn::Result<Vec<syn::Expr>> {
        let mut exprs = Vec::new();
        while !input.is_empty() {
            let fork = input.fork();
            if let Ok(expr) = fork.parse::<syn::Expr>() {
                input.advance_to(&fork);
                exprs.push(expr);
            } else if let proc_macro2::TokenTree::Group(group) = input.parse()? {
                exprs.extend(macro_body(group.stream()));
            }
        }
        Ok(exprs)
    }
    syn::parse::Parser::parse2(read, tokens).unwrap_or_default()
}

#[derive(Default)]
struct MacroBodyReader(MacroBodies);

impl Visit<'_> for MacroBodyReader {
    fn visit_macro(&mut self, mac: &syn::Macro) {
        let body = macro_body(mac.tokens.clone());
        for expr in &body {
            self.visit_expr(expr);
        }
        self.0.insert(start(mac.path.span()), body);
    }
}

fn expr_position(expr: &syn::Expr) -> Position {
    match expr {
        syn::Expr::MethodCall(call) => start(call.method.span()),
        syn::Expr::Await(expr) => start(expr.await_token.span),
        _ => start(expr.span()),
    }
}

impl<'a> Visit<'a> for Scope<'a> {
    fn visit_file(&mut self, file: &'a syn::File) {
        if !self.skips(&file.attrs) {
            syn::visit::visit_file(self, file);
        }
    }

    fn visit_item(&mut self, item: &'a syn::Item) {
        if !self.skips(item_attrs(item)) {
            self.items.push(item);
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_path(&mut self, path: &'a syn::Path) {
        self.paths.push(path);
        syn::visit::visit_path(self, path);
    }

    fn visit_item_mod(&mut self, module: &'a syn::ItemMod) {
        self.modules.push(module.ident.to_string());
        if module.content.is_none() {
            self.external_modules
                .push((self.inline_path.clone(), module));
        }
        self.inline_path.push(module.ident.to_string());
        syn::visit::visit_item_mod(self, module);
        self.inline_path.pop();
    }

    fn visit_item_impl(&mut self, item: &'a syn::ItemImpl) {
        if let Some((_, path, _)) = &item.trait_
            && let Some(last) = path.segments.last()
        {
            self.impls.push(last.ident.to_string());
        }
        syn::visit::visit_item_impl(self, item);
    }

    fn visit_impl_item(&mut self, item: &'a syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs[..],
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !self.skips(attrs) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'a syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs[..],
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Macro(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !self.skips(attrs) {
            syn::visit::visit_trait_item(self, item);
        }
    }

    fn visit_local(&mut self, local: &'a syn::Local) {
        if !self.skips(&local.attrs) {
            self.locals.push((start(local.span()), local));
            syn::visit::visit_local(self, local);
        }
    }

    fn visit_stmt_macro(&mut self, item: &'a syn::StmtMacro) {
        if !self.skips(&item.attrs) {
            syn::visit::visit_stmt_macro(self, item);
        }
    }

    fn visit_expr(&mut self, expr: &'a syn::Expr) {
        if !self.skips(expr_attrs(expr)) {
            self.exprs.push((expr_position(expr), expr));
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_arm(&mut self, arm: &'a syn::Arm) {
        if !self.skips(&arm.attrs) {
            syn::visit::visit_arm(self, arm);
        }
    }

    fn visit_field_value(&mut self, field: &'a syn::FieldValue) {
        if !self.skips(&field.attrs) {
            if let syn::Member::Named(name) = &field.member {
                self.field_values.push((name.to_string(), &field.expr));
            }
            syn::visit::visit_field_value(self, field);
        }
    }

    fn visit_macro(&mut self, mac: &'a syn::Macro) {
        let position = start(mac.path.span());
        self.macros.push((position, mac));
        fn idents(tokens: proc_macro2::TokenStream, into: &mut Vec<String>) {
            for token in tokens {
                match token {
                    proc_macro2::TokenTree::Ident(ident) => into.push(ident.to_string()),
                    proc_macro2::TokenTree::Group(group) => idents(group.stream(), into),
                    proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => {}
                }
            }
        }
        idents(mac.tokens.clone(), &mut self.idents);
        let bodies = self.macro_bodies;
        for expr in bodies.get(&position).into_iter().flatten() {
            self.visit_expr(expr);
        }
        syn::visit::visit_macro(self, mac);
    }

    fn visit_ident(&mut self, ident: &'a proc_macro2::Ident) {
        self.idents.push(ident.to_string());
    }
}

#[test]
fn the_syntax_scopes_skip_test_code_and_compare_by_structure() {
    let source = Source::parse(
        "fixture.rs",
        "use crate::json_file_store::AtomicJsonWriter;
         impl Drop for S { fn drop(&mut self) {} }
         pub async fn shutdown(self) {
             self.shutting_down.set( true );
             let binding = &operation.binding;
             let quiesced = {
                 let value = self.chats.map(StartedChatSurface::quiesce_execution);
                 chats.abort_for_shutdown(value).await;
                 drain!(\"browser socket drain\", work);
                 value
             };
             Rc::new(AcpExecution { field: 1 });
             let options = Options { timeout_ms: request.timeout_ms.map(|t| t.0) };
             self.runtime.coordinator.begin_shutdown();
             tokio::select! {
                 biased;
                 () = cancel.cancelled() => return,
                 result = probe.last_activity(key) => result,
             }
         }
         #[cfg(test)]
         mod tests {
             fn helper() { prior_context(); self.shutting_down.set(true); }
         }",
    );

    let production = source.production();
    assert!(production.mentions("json_file_store"));
    assert!(production.mentions("work"), "macro bodies are read");
    assert!(!production.mentions("prior_context"));
    assert!(source.whole().mentions("prior_context"));
    assert!(source.implements("Drop"));
    assert!(source.declares_module("tests"));
    assert_eq!(
        production.positions("self.shutting_down.set(true)").len(),
        1
    );
    assert_eq!(
        source
            .whole()
            .positions("self.shutting_down.set(true)")
            .len(),
        2
    );
    assert!(production.contains_binding("let binding = &operation.binding;"));
    assert!(production.calls_with_first_argument("Rc::new", "AcpExecution"));
    assert!(!production.calls_with_first_argument("Rc::new", "Other"));
    assert_eq!(
        production
            .method_calls(Some("coordinator"), "begin_shutdown")
            .len(),
        1
    );
    assert!(
        production
            .method_calls(Some("runtime"), "begin_shutdown")
            .is_empty()
    );
    assert_eq!(
        production
            .method_calls(Some("probe"), "last_activity")
            .len(),
        1,
        "select! branches are read"
    );
    let timeout = production.field_values("timeout_ms");
    assert!(production.contains_within(timeout[0], "request.timeout_ms"));

    let function = source.function("shutdown");
    let set = function.position("self.shutting_down.set(true)");
    assert!(function.awaits().iter().all(|position| set < *position));

    let quiesced = source.binding("quiesced");
    let abort = quiesced.method_calls(None, "abort_for_shutdown")[0];
    assert!(quiesced.position("StartedChatSurface::quiesce_execution") < abort);
    assert!(abort < quiesced.awaits()[0]);
    assert!(abort < quiesced.macro_position("drain", "browser socket drain"));
}

#[test]
fn macro_bodies_are_read_inside_groups_that_are_not_expressions() {
    let source = Source::parse(
        "fixture.rs",
        "fn f() {
             serde_json::json!({ \"ok\": std::fs::write(\"a\", \"b\").is_ok() });
             m!(foo($x, probe.last_activity(key)));
         }
         macro_rules! m { ($x:expr) => { let _ = $x; std::fs::write(\"a\", \"b\"); }; }",
    );
    let production = source.production();
    assert_eq!(production.calls_to("fs::write").len(), 2);
    assert_eq!(
        production
            .method_calls(Some("probe"), "last_activity")
            .len(),
        1
    );
}

#[test]
fn calls_to_reads_module_paths_and_qualified_self_types() {
    let source = Source::parse(
        "fixture.rs",
        "fn f() {
             native_activity::NativeTranscriptActivity::new(a);
             garcon_chats::native_activity::NativeTranscriptActivity::new(b);
             <NativeTranscriptActivity>::new(c);
             NativeTranscriptActivity::new_with_defaults(d);
         }",
    );
    assert_eq!(
        source
            .production()
            .calls_to("NativeTranscriptActivity::new")
            .len(),
        3
    );
}

#[test]
fn qualified_function_calls_include_qualified_self_types() {
    let source = Source::parse(
        "fixture.rs",
        "fn f() {
             <Probe>::last_activity(&probe, session, cancel);
             <NativeTranscriptActivity as Activity>::request_activation_check(&activity, chat_id);
             last_activity(session);
         }",
    );
    let production = source.production();
    assert_eq!(production.function_calls("last_activity", true).len(), 1);
    assert_eq!(production.function_calls("last_activity", false).len(), 2);
    assert_eq!(
        production
            .function_calls("request_activation_check", true)
            .len(),
        1
    );
    assert_eq!(
        production
            .calls_to("NativeTranscriptActivity::request_activation_check")
            .len(),
        1
    );
}

#[test]
fn mentions_part_finds_identifiers_that_contain_a_name() {
    let source = Source::parse(
        "fixture.rs",
        "fn with_prior_context() { let prior_context_text = 1; }",
    );
    let whole = source.whole();
    assert!(!whole.mentions("prior_context"));
    assert!(whole.mentions_part("prior_context"));
}

#[test]
fn struct_fields_read_the_one_production_declaration() {
    let source = Source::parse(
        "fixture.rs",
        "mod inner { pub struct Request { pub id: u32 } }
         #[cfg(test)]
         struct Request { carried_context: u32 }",
    );
    assert_eq!(source.struct_fields("Request"), ["id"]);
}

#[test]
#[should_panic(expected = "declares 2 production structs named Request")]
fn struct_fields_refuse_duplicate_production_declarations() {
    Source::parse(
        "fixture.rs",
        "struct Request { a: u8 } mod other { struct Request { b: u8 } }",
    )
    .struct_fields("Request");
}

#[test]
fn contains_within_keeps_the_production_filter() {
    let source = Source::parse(
        "fixture.rs",
        "fn f() {
             let options = Options { timeout_ms: { #[cfg(test)] let t = request.timeout_ms; fallback } };
         }",
    );
    let production = source.production();
    let whole = source.whole();
    let [in_production] = production.field_values("timeout_ms")[..] else {
        panic!("one timeout_ms field");
    };
    let [in_whole] = whole.field_values("timeout_ms")[..] else {
        panic!("one timeout_ms field");
    };
    assert!(!production.contains_within(in_production, "request.timeout_ms"));
    assert!(whole.contains_within(in_whole, "request.timeout_ms"));
}
