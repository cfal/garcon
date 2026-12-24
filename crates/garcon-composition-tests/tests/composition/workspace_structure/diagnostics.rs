use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use syn::visit::Visit;

use super::crates_root;
use super::panic_sites::{crate_panic_sites, item_attrs, shipping_crate_roots, test_code};

const RESOLVERS: [(&str, &str, &[&str]); 7] = [
    ("garcon-base", "base_error_metadata", &["garcon-base"]),
    (
        "garcon-interface",
        "interface_error_metadata",
        &["garcon-interface"],
    ),
    ("garcon-chats", "chat_diagnostic", &["garcon-chats"]),
    (
        "garcon-execution",
        "execution_diagnostic",
        &["garcon-execution"],
    ),
    ("garcon-ledger", "ledger_diagnostic", &["garcon-ledger"]),
    ("garcon-runtime", "runtime_diagnostic", &["garcon-runtime"]),
    ("garcon-stores", "store_diagnostic", &["garcon-stores"]),
];

const COMPOSITIONS: [(&str, &str, &[&str]); 5] = [
    (
        "garcon-interface",
        "error_metadata",
        &["interface_error_metadata", "base_error_metadata"],
    ),
    (
        "garcon-chats",
        "chat_error_input",
        &["chat_diagnostic", "store_diagnostic"],
    ),
    (
        "garcon-execution",
        "execution_error_input",
        &["execution_diagnostic", "store_diagnostic"],
    ),
    ("garcon-ledger", "cause_metadata", &["ledger_diagnostic"]),
    (
        "garcon-runtime",
        "share_lifecycle_error",
        &["runtime_diagnostic"],
    ),
];

type PartialResolver = (&'static str, &'static str, &'static str, &'static str);

const PARTIAL_RESOLVERS: [PartialResolver; 2] = [
    (
        "garcon-base",
        "base_error_metadata",
        "garcon-interface",
        "error_metadata",
    ),
    (
        "garcon-interface",
        "interface_error_metadata",
        "garcon-interface",
        "error_metadata",
    ),
];

type ResolverTable = (
    &'static str,
    &'static str,
    &'static [(&'static str, Option<&'static str>)],
);

const BASE_ERASED_METADATA_TABLES: &[(&str, Option<&str>)] = &[
    ("garcon-base/tests/integration/erased_metadata.rs", None),
    ("garcon-http/src/json_route.rs", Some("envelope_status")),
];

const INTERFACE_ERASED_METADATA_TABLES: &[(&str, Option<&str>)] = &[
    (
        "garcon-interface/tests/integration/erased_metadata.rs",
        None,
    ),
    ("garcon-http/src/json_route.rs", Some("envelope_status")),
];

const RESOLVER_TABLES: [ResolverTable; 7] = [
    (
        "garcon-base",
        "base_error_metadata",
        BASE_ERASED_METADATA_TABLES,
    ),
    (
        "garcon-interface",
        "interface_error_metadata",
        INTERFACE_ERASED_METADATA_TABLES,
    ),
    (
        "garcon-chats",
        "chat_diagnostic",
        &[("garcon-chats/src/diagnostics.rs", Some("tests"))],
    ),
    (
        "garcon-execution",
        "execution_diagnostic",
        &[("garcon-execution/src/types.rs", Some("diagnostic_tests"))],
    ),
    (
        "garcon-ledger",
        "ledger_diagnostic",
        &[("garcon-ledger/src/errors.rs", Some("tests"))],
    ),
    (
        "garcon-runtime",
        "runtime_diagnostic",
        &[(
            "garcon-runtime/src/agents/integration_registry/tests.rs",
            None,
        )],
    ),
    (
        "garcon-stores",
        "store_diagnostic",
        &[("garcon-stores/src/diagnostics.rs", Some("tests"))],
    ),
];

const EXEMPT: [(&str, &[&str], &str); 3] = [
    (
        "garcon-agent-cursor",
        &["CursorTranscriptNotFoundError"],
        "no metadata function reads its diagnostic type after erasure",
    ),
    (
        "garcon-agent-opencode",
        &["ContainedPanic", "OpenCodeTimeoutError"],
        "read through SharedError::from_diagnostic before erasure",
    ),
    (
        "garcon-http",
        &["TranscriptReplayFrameLimitError"],
        "no metadata function reads its diagnostic type after erasure",
    ),
];

fn token_idents(stream: proc_macro2::TokenStream, idents: &mut Vec<String>) {
    for tree in stream {
        match tree {
            proc_macro2::TokenTree::Ident(ident) => idents.push(ident.to_string()),
            proc_macro2::TokenTree::Group(group) => token_idents(group.stream(), idents),
            _ => {}
        }
    }
}

fn idents_of(stream: proc_macro2::TokenStream) -> Vec<String> {
    let mut idents = Vec::new();
    token_idents(stream, &mut idents);
    idents
}

fn generates_diagnostic_impl(stream: proc_macro2::TokenStream) -> bool {
    idents_of(stream)
        .windows(2)
        .any(|pair| pair[0] == "DiagnosticError" && pair[1] == "for")
}

#[derive(Default)]
struct DiagnosticImpls {
    implementors: BTreeSet<String>,
    problems: Vec<String>,
}

impl<'ast> Visit<'ast> for DiagnosticImpls {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_code(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let implements = item.trait_.as_ref().is_some_and(|(_, path, _)| {
            path.segments
                .last()
                .is_some_and(|segment| segment.ident == "DiagnosticError")
        });
        if implements {
            match item.self_ty.as_ref() {
                syn::Type::Path(implementor) if implementor.qself.is_none() => {
                    let name = implementor.path.segments.last().unwrap().ident.to_string();
                    self.implementors.insert(name);
                }
                _ => self
                    .problems
                    .push("a DiagnosticError impl names its implementor by a non-path type".into()),
            }
        }
        syn::visit::visit_item_impl(self, item);
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        if generates_diagnostic_impl(item.tokens.clone()) {
            self.problems
                .push("a macro generates a DiagnosticError impl the guard cannot read".into());
        }
        syn::visit::visit_macro(self, item);
    }
}

#[derive(Default)]
struct NamedFunctions<'a> {
    function: &'a str,
    found: Vec<syn::ItemFn>,
}

impl<'ast> Visit<'ast> for NamedFunctions<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_code(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        if function.sig.ident == self.function {
            self.found.push(function.clone());
        }
        syn::visit::visit_item_fn(self, function);
    }
}

#[derive(Default)]
struct MacroUses {
    definitions: BTreeMap<String, Vec<String>>,
    invocations: Vec<(String, proc_macro2::TokenStream)>,
}

impl<'ast> Visit<'ast> for MacroUses {
    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        match &item.ident {
            Some(name) if item.mac.path.is_ident("macro_rules") => {
                self.definitions
                    .insert(name.to_string(), idents_of(item.mac.tokens.clone()));
            }
            _ => syn::visit::visit_item_macro(self, item),
        }
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        if let Some(name) = item.path.get_ident() {
            self.invocations
                .push((name.to_string(), item.tokens.clone()));
        }
        syn::visit::visit_macro(self, item);
    }
}

#[derive(Default)]
struct Idents(BTreeSet<String>);

impl<'ast> Visit<'ast> for Idents {
    fn visit_ident(&mut self, ident: &'ast proc_macro2::Ident) {
        self.0.insert(ident.to_string());
    }

    fn visit_item_use(&mut self, _: &'ast syn::ItemUse) {}

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        self.0.extend(idents_of(item.tokens.clone()));
        syn::visit::visit_macro(self, item);
    }
}

fn returns_diagnostic(function: &syn::ItemFn) -> bool {
    let mut idents = Idents::default();
    idents.visit_return_type(&function.sig.output);
    idents.0.contains("DiagnosticError")
}

fn unique_function(files: &[syn::File], function: &str) -> Result<syn::ItemFn, String> {
    let mut functions = NamedFunctions {
        function,
        found: Vec::new(),
    };
    files.iter().for_each(|file| functions.visit_file(file));
    match functions.found.as_slice() {
        [found] => Ok(found.clone()),
        found => Err(format!(
            "{} production functions are named {function}; it must be unique",
            found.len()
        )),
    }
}

fn resolved_by(files: &[syn::File], function: &str) -> Result<BTreeSet<String>, String> {
    let resolver = unique_function(files, function)?;
    let mut uses = MacroUses::default();
    uses.visit_block(&resolver.block);
    let delegates = |idents: &[String]| {
        idents.iter().any(|ident| ident == "downcast_ref")
            && (idents.iter().any(|ident| ident == "diagnostic_metadata")
                || returns_diagnostic(&resolver))
    };
    let mut resolved = BTreeSet::new();
    for (name, tokens) in &uses.invocations {
        if !uses
            .definitions
            .get(name)
            .is_some_and(|idents| delegates(idents))
        {
            continue;
        }
        let types = syn::parse::Parser::parse2(
            syn::punctuated::Punctuated::<syn::Type, syn::Token![,]>::parse_terminated,
            tokens.clone(),
        )
        .map_err(|error| format!("{function}: {name}! does not list types: {error}"))?;
        for ty in types {
            let syn::Type::Path(path) = ty else {
                return Err(format!("{function}: {name}! lists a non-path type"));
            };
            resolved.insert(path.path.segments.last().unwrap().ident.to_string());
        }
    }
    Ok(resolved)
}

fn ownership_problems(
    function: &str,
    owned: &BTreeSet<String>,
    resolved: &BTreeSet<String>,
) -> Vec<String> {
    let missing = owned
        .difference(resolved)
        .map(|ty| format!("{function} does not delegate {ty} to its DiagnosticError impl"));
    let foreign = resolved
        .difference(owned)
        .map(|ty| format!("{function} resolves {ty}, which its crates do not own"));
    missing.chain(foreign).collect()
}

fn called_by(files: &[syn::File], function: &str) -> Result<BTreeSet<String>, String> {
    #[derive(Default)]
    struct Calls(BTreeSet<String>);
    impl<'ast> Visit<'ast> for Calls {
        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            if let syn::Expr::Path(callee) = call.func.as_ref()
                && let Some(segment) = callee.path.segments.last()
            {
                self.0.insert(segment.ident.to_string());
            }
            syn::visit::visit_expr_call(self, call);
        }
    }
    let composer = unique_function(files, function)?;
    let mut calls = Calls::default();
    calls.visit_block(&composer.block);
    Ok(calls.0)
}

fn table_idents(file: &syn::File, module: Option<&str>) -> BTreeSet<String> {
    struct Module<'a> {
        name: &'a str,
        idents: Option<Idents>,
    }
    impl<'ast> Visit<'ast> for Module<'_> {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if module.ident == self.name {
                let mut idents = Idents::default();
                idents.visit_item_mod(module);
                self.idents.get_or_insert_default().0.extend(idents.0);
            }
            syn::visit::visit_item_mod(self, module);
        }
    }
    match module {
        Some(name) => {
            let mut found = Module { name, idents: None };
            found.visit_file(file);
            found
                .idents
                .unwrap_or_else(|| panic!("no module {name} holds the resolver table"))
                .0
        }
        None => {
            let mut idents = Idents::default();
            idents.visit_file(file);
            idents.0
        }
    }
}

fn production_files(roots: &[PathBuf]) -> Vec<syn::File> {
    production_sources(roots)
        .into_iter()
        .map(|(_, file)| file)
        .collect()
}

fn production_sources(roots: &[PathBuf]) -> Vec<(String, syn::File)> {
    crate_panic_sites(roots)
        .0
        .into_keys()
        .map(|path| {
            let shown = path.strip_prefix(crates_root()).unwrap_or(path.as_path());
            (shown.display().to_string(), parse(&path))
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Mention {
    Definition,
    Import,
    Path,
    MacroToken,
    Identifier,
}

impl Mention {
    fn describe(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Import => "import",
            Self::Path => "path",
            Self::MacroToken => "macro token",
            Self::Identifier => "identifier",
        }
    }
}

struct ResolverMentions<'a> {
    rows: &'a [PartialResolver],
    enclosing: Vec<String>,
    found: Vec<(usize, Mention, Option<String>)>,
}

impl ResolverMentions<'_> {
    fn record(&mut self, name: &str, mention: Mention) {
        if let Some(row) = self.rows.iter().position(|row| row.1 == name) {
            let enclosing = self.enclosing.first().cloned();
            self.found.push((row, mention, enclosing));
        }
    }
}

impl<'ast> Visit<'ast> for ResolverMentions<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_code(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        self.enclosing.push(function.sig.ident.to_string());
        syn::visit::visit_item_fn(self, function);
        self.enclosing.pop();
    }

    fn visit_signature(&mut self, signature: &'ast syn::Signature) {
        self.record(&signature.ident.to_string(), Mention::Definition);
        self.visit_generics(&signature.generics);
        for input in &signature.inputs {
            self.visit_fn_arg(input);
        }
        if let Some(variadic) = &signature.variadic {
            self.visit_variadic(variadic);
        }
        self.visit_return_type(&signature.output);
    }

    fn visit_use_name(&mut self, name: &'ast syn::UseName) {
        self.record(&name.ident.to_string(), Mention::Import);
    }

    fn visit_use_rename(&mut self, rename: &'ast syn::UseRename) {
        self.record(&rename.ident.to_string(), Mention::Import);
        self.record(&rename.rename.to_string(), Mention::Import);
    }

    fn visit_path_segment(&mut self, segment: &'ast syn::PathSegment) {
        self.record(&segment.ident.to_string(), Mention::Path);
        self.visit_path_arguments(&segment.arguments);
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        for ident in idents_of(item.tokens.clone()) {
            self.record(&ident, Mention::MacroToken);
        }
        syn::visit::visit_macro(self, item);
    }

    fn visit_ident(&mut self, ident: &'ast proc_macro2::Ident) {
        self.record(&ident.to_string(), Mention::Identifier);
    }
}

fn partial_resolver_problems(
    crates: &[(String, Vec<(String, syn::File)>)],
    rows: &[PartialResolver],
) -> Vec<String> {
    let mut definitions = vec![0_usize; rows.len()];
    let mut problems = Vec::new();
    for (crate_name, files) in crates {
        for (file, source) in files {
            let mut mentions = ResolverMentions {
                rows,
                enclosing: Vec::new(),
                found: Vec::new(),
            };
            mentions.visit_file(source);
            for (row, mention, enclosing) in mentions.found {
                let (resolver_crate, resolver, composer_crate, composer) = rows[row];
                match mention {
                    Mention::Definition if crate_name == resolver_crate => definitions[row] += 1,
                    Mention::Path
                        if crate_name == composer_crate
                            && enclosing.as_deref() == Some(composer) => {}
                    _ => problems.push(format!(
                        "{crate_name}: {file}: {} of {resolver} outside its definition and the body of {composer_crate}::{composer}",
                        mention.describe()
                    )),
                }
            }
        }
    }
    for ((resolver_crate, resolver, ..), found) in rows.iter().zip(definitions) {
        if found != 1 {
            problems.push(format!(
                "{resolver_crate}: {resolver} must be defined once in its crate, found {found}"
            ));
        }
    }
    problems
}

fn parse(path: &std::path::Path) -> syn::File {
    let source =
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn listed(types: &[&str]) -> BTreeSet<String> {
    types.iter().map(|name| (*name).to_owned()).collect()
}

fn implementors(files: &[syn::File]) -> (BTreeSet<String>, Vec<String>) {
    let mut impls = DiagnosticImpls::default();
    files.iter().for_each(|file| impls.visit_file(file));
    (impls.implementors, impls.problems)
}

#[test]
fn every_diagnostic_error_is_resolved_by_its_crate_or_explicitly_listed() {
    let roots: BTreeMap<String, Vec<PathBuf>> = shipping_crate_roots().into_iter().collect();
    let files: BTreeMap<&str, Vec<syn::File>> = roots
        .iter()
        .map(|(name, roots)| (name.as_str(), production_files(roots)))
        .collect();
    let mut problems = Vec::new();
    let mut implemented: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (name, files) in &files {
        let (types, malformed) = implementors(files);
        problems.extend(
            malformed
                .into_iter()
                .map(|problem| format!("{name}: {problem}")),
        );
        if !types.is_empty() {
            implemented.insert(name, types);
        }
    }

    for (resolver_crate, function, owners) in RESOLVERS {
        let mut owned = BTreeSet::new();
        for owner in owners {
            match implemented.remove(owner) {
                Some(types) => owned.extend(types),
                None => problems.push(format!(
                    "{owner}: listed with a resolver but implements no DiagnosticError"
                )),
            }
        }
        match resolved_by(&files[resolver_crate], function) {
            Ok(resolved) => problems.extend(
                ownership_problems(function, &owned, &resolved)
                    .into_iter()
                    .map(|problem| format!("{resolver_crate}: {problem}")),
            ),
            Err(problem) => problems.push(format!("{resolver_crate}: {problem}")),
        }
    }
    for (composer_crate, function, resolvers) in COMPOSITIONS {
        match called_by(&files[composer_crate], function) {
            Ok(called) => problems.extend(
                resolvers
                    .iter()
                    .filter(|resolver| !called.contains(**resolver))
                    .map(|resolver| {
                        format!("{composer_crate}: {function} does not call {resolver}")
                    }),
            ),
            Err(problem) => problems.push(format!("{composer_crate}: {problem}")),
        }
    }
    for (owner, types, reason) in EXEMPT {
        assert!(!reason.is_empty());
        let actual = implemented.remove(owner).unwrap_or_default();
        if actual != listed(types) {
            problems.push(format!(
                "{owner}: the exempt diagnostic types are {actual:?}, not {types:?}"
            ));
        }
    }
    for (owner, types) in implemented {
        problems.push(format!(
            "{owner}: {types:?} implement DiagnosticError but no resolver handles them"
        ));
    }
    for (resolver_crate, function, tables) in RESOLVER_TABLES {
        let Ok(resolved) = resolved_by(&files[resolver_crate], function) else {
            continue;
        };
        for (table, module) in tables {
            let idents = table_idents(&parse(&crates_root().join(table)), *module);
            for implementor in resolved.difference(&idents) {
                problems.push(format!(
                    "{table}: no case for {implementor}, which {function} resolves"
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn partial_resolvers_are_named_only_by_their_definition_and_their_composer() {
    let crates: Vec<(String, Vec<(String, syn::File)>)> = shipping_crate_roots()
        .into_iter()
        .map(|(name, roots)| (name, production_sources(&roots)))
        .collect();
    let mut problems = partial_resolver_problems(&crates, &PARTIAL_RESOLVERS);
    for (_, resolver, composer_crate, composer) in PARTIAL_RESOLVERS {
        let composed = COMPOSITIONS.iter().any(|(name, function, resolvers)| {
            *name == composer_crate && *function == composer && resolvers.contains(&resolver)
        });
        if !composed {
            problems.push(format!(
                "{composer_crate}: {composer} is not listed in COMPOSITIONS as calling {resolver}"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn parse_source(source: &str) -> syn::File {
    syn::parse_file(source).unwrap()
}

const PARTIAL_FIXTURE: [PartialResolver; 1] = [("base", "resolve_base", "base", "compose")];

const PARTIAL_BASELINE: &str = r#"
    fn resolve_base(error: &E) -> Metadata {
        Metadata::named("Error")
    }
    pub fn compose(error: &E) -> Metadata {
        resolve_other(error).unwrap_or_else(|| resolve_base(error))
    }
"#;

fn partial_problems(crates: &[(&str, &[&str])]) -> Vec<String> {
    let crates: Vec<(String, Vec<(String, syn::File)>)> = crates
        .iter()
        .map(|(name, sources)| {
            let files = sources
                .iter()
                .enumerate()
                .map(|(index, source)| (format!("src/file{index}.rs"), parse_source(source)))
                .collect();
            ((*name).to_owned(), files)
        })
        .collect();
    partial_resolver_problems(&crates, &PARTIAL_FIXTURE)
}

#[test]
fn the_partial_resolver_rule_allows_the_definition_and_the_composer_call() {
    assert_eq!(
        partial_problems(&[("base", &[PARTIAL_BASELINE])]),
        Vec::<String>::new()
    );
}

#[test]
fn the_partial_resolver_rule_refuses_every_other_mention() {
    let cases: [(&str, &str, &str, &str); 7] = [
        (
            "an alias import",
            "base",
            "use crate::errors::resolve_base as metadata;",
            "import",
        ),
        (
            "a glob import and a call",
            "other",
            "use base::errors::*; fn f(error: &E) -> Metadata { resolve_base(error) }",
            "path",
        ),
        (
            "a function pointer",
            "base",
            "fn codes(errors: &[E]) { errors.iter().map(resolve_base); }",
            "path",
        ),
        (
            "a macro token",
            "base",
            "fn f(error: &E) { trace!(resolve_base(error)); }",
            "macro token",
        ),
        (
            "a public wrapper",
            "base",
            "pub fn code_of(error: &(dyn Error + 'static)) -> Option<&str> { resolve_base(error).code }",
            "path",
        ),
        (
            "a composer of the same name in another crate",
            "other",
            "pub fn compose(error: &E) -> Metadata { resolve_base(error) }",
            "path",
        ),
        (
            "a definition in another crate",
            "other",
            "fn resolve_base(error: &E) -> Metadata { Metadata::named(\"Error\") }",
            "definition",
        ),
    ];
    for (case, crate_name, source, mention) in cases {
        let problems = if crate_name == "base" {
            partial_problems(&[("base", &[PARTIAL_BASELINE, source])])
        } else {
            partial_problems(&[("base", &[PARTIAL_BASELINE]), (crate_name, &[source])])
        };
        assert_eq!(problems.len(), 1, "{case}: {problems:?}");
        assert!(
            problems[0].starts_with(&format!("{crate_name}: src/file"))
                && problems[0].contains(&format!(": {mention} of resolve_base ")),
            "{case}: {problems:?}"
        );
    }
    let undefined = "pub fn compose(error: &E) -> Metadata { resolve_base(error) }";
    assert_eq!(
        partial_problems(&[("base", &[undefined])]),
        ["base: resolve_base must be defined once in its crate, found 0"]
    );
}

#[test]
fn the_resolver_check_counts_only_types_delegated_to_their_impl() {
    let source = r#"
        fn error_metadata(error: &E) -> ErrorMetadata<'_> {
            macro_rules! diagnostic {
                ($($ty:ty),*) => {
                    $(if let Some(error) = error.downcast_ref::<$ty>() {
                        return error.diagnostic_metadata();
                    })*
                };
            }
            macro_rules! named {
                ($($ty:ty => $name:expr),*) => {
                    $(if error.is::<$ty>() { return ErrorMetadata::named($name); })*
                };
            }
            diagnostic!(Delegated, path::Qualified);
            named!(NamedOnly => "NamedOnly");
            let _ = Mentioned;
            ErrorMetadata::named("Error")
        }
    "#;
    let resolved = resolved_by(&[parse_source(source)], "error_metadata").unwrap();
    assert_eq!(resolved, listed(&["Delegated", "Qualified"]));
}

#[test]
fn the_resolver_check_counts_types_only_when_the_resolver_returns_them_as_diagnostics() {
    let resolver = r#"
        fn resolve<'a>(error: &'a (dyn Error + 'static)) -> OUTPUT {
            macro_rules! diagnostic {
                ($($ty:ty),*) => {
                    $(if let Some(error) = error.downcast_ref::<$ty>() {
                        return Some(error);
                    })*
                };
            }
            diagnostic!(Returned, path::Qualified);
            None
        }
    "#;
    let returning = |output: &str| parse_source(&resolver.replace("OUTPUT", output));
    let diagnostic = returning("Option<&'a dyn DiagnosticError>");
    assert_eq!(
        resolved_by(&[diagnostic], "resolve").unwrap(),
        listed(&["Returned", "Qualified"])
    );
    let plain = returning("Option<&'a (dyn Error + 'static)>");
    assert_eq!(resolved_by(&[plain], "resolve").unwrap(), listed(&[]));
}

#[test]
fn the_ownership_check_refuses_missing_and_foreign_types() {
    let problems = ownership_problems(
        "resolve",
        &listed(&["Missing", "Owned"]),
        &listed(&["Foreign", "Owned"]),
    );
    assert_eq!(
        problems,
        [
            "resolve does not delegate Missing to its DiagnosticError impl",
            "resolve resolves Foreign, which its crates do not own",
        ]
    );
}

#[test]
fn the_composition_check_counts_the_functions_the_composer_calls() {
    let source = r#"
        fn compose<'a>(error: &'a E) -> Input<'a> {
            match first(error).or_else(|| path::second(error)) {
                Some(found) => Input::Diagnostic(found),
                None => Input::Error(error),
            }
        }
    "#;
    let called = called_by(&[parse_source(source)], "compose").unwrap();
    assert!(
        called.is_superset(&listed(&["first", "second"])),
        "{called:?}"
    );
    assert!(!called.contains("or_else"));
    assert!(called_by(&[parse_source(source)], "missing").is_err());
}

#[test]
fn the_resolver_check_refuses_an_ambiguous_or_missing_resolver() {
    let twice = parse_source("fn resolve() {} mod nested { fn resolve() {} }");
    assert!(resolved_by(&[twice], "resolve").is_err());
    assert!(resolved_by(&[parse_source("fn other() {}")], "resolve").is_err());
}

#[test]
fn the_impl_scan_refuses_impls_it_cannot_attribute() {
    let source = r#"
        impl DiagnosticError for Wired {}
        impl<T> DiagnosticError for &T {}
        macro_rules! generated { ($ty:ty) => { impl DiagnosticError for $ty {} }; }
        #[cfg(test)]
        impl DiagnosticError for TestOnly {}
    "#;
    let (types, problems) = implementors(&[parse_source(source)]);
    assert_eq!(types, listed(&["Wired"]));
    assert_eq!(problems.len(), 2, "{problems:?}");
}
