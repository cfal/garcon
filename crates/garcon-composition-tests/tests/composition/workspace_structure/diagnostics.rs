use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use syn::visit::Visit;

use super::crates_root;
use super::panic_sites::{crate_panic_sites, item_attrs, shipping_crate_roots, test_code};

const RESOLVERS: [(&str, &str, &[&str]); 3] = [
    (
        "garcon-base",
        "error_metadata",
        &["garcon-base", "garcon-interface"],
    ),
    (
        "garcon-execution",
        "execution_diagnostic",
        &["garcon-execution"],
    ),
    ("garcon-stores", "store_diagnostic", &["garcon-stores"]),
];

const COMPOSITIONS: [(&str, &str, &[&str]); 1] = [(
    "garcon-execution",
    "execution_error_input",
    &["execution_diagnostic", "store_diagnostic"],
)];

type ResolverTable = (
    &'static str,
    &'static str,
    &'static [(&'static str, Option<&'static str>)],
);

const RESOLVER_TABLES: [ResolverTable; 3] = [
    (
        "garcon-base",
        "error_metadata",
        &[
            ("garcon-base/tests/integration/erased_metadata.rs", None),
            ("garcon-http/src/json_route.rs", Some("envelope_status")),
        ],
    ),
    (
        "garcon-execution",
        "execution_diagnostic",
        &[("garcon-execution/src/types.rs", Some("diagnostic_tests"))],
    ),
    (
        "garcon-stores",
        "store_diagnostic",
        &[("garcon-stores/src/diagnostics.rs", Some("tests"))],
    ),
];

const EXEMPT: [(&str, &[&str], &str); 2] = [
    (
        "garcon-agent-cursor",
        &["CursorTranscriptNotFoundError"],
        "no metadata function reads its diagnostic type after erasure",
    ),
    (
        "garcon-http",
        &["TranscriptReplayFrameLimitError"],
        "no metadata function reads its diagnostic type after erasure",
    ),
];

const PENDING: [(&str, &[&str]); 7] = [
    (
        "garcon-agent-opencode",
        &["ContainedPanic", "OpenCodeTimeoutError"],
    ),
    (
        "garcon-agent-pi",
        &["PiRpcCommandError", "PiRpcTransportError"],
    ),
    (
        "garcon-agents-common",
        &[
            "CliLoginSessionError",
            "JsonlSourcePrefixChangedError",
            "ResponsesRequestError",
        ],
    ),
    (
        "garcon-chats",
        &["RegistryError", "TransientControlActionError"],
    ),
    ("garcon-controller", &["TranscriptSearchSettingsError"]),
    (
        "garcon-ledger",
        &[
            "LedgerCodecError",
            "LedgerError",
            "SqliteError",
            "TranscriptSinkClosedError",
            "UndecodableLedgerRowError",
        ],
    ),
    (
        "garcon-runtime",
        &[
            "GhDomainError",
            "GhOutputLimitError",
            "GhProcessError",
            "GitDomainError",
            "GitOutputLimitError",
            "GitWorkingTreeNotRepositoryError",
            "IntegrationLifecycleErrors",
            "InvalidTerminalReplayLimit",
        ],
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
    crate_panic_sites(roots)
        .0
        .into_keys()
        .map(|path| parse(&path))
        .collect()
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
    for (owner, types) in PENDING {
        let actual = implemented.remove(owner).unwrap_or_default();
        if actual != listed(types) {
            problems.push(format!(
                "{owner}: the diagnostic types awaiting a resolver are {actual:?}, not {types:?}"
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

fn parse_source(source: &str) -> syn::File {
    syn::parse_file(source).unwrap()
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
