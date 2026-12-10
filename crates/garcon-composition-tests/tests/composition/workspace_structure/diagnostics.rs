use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use syn::visit::Visit;

use super::panic_sites::{crate_panic_sites, item_attrs, shipping_crate_roots, test_code};

const RESOLVERS: [(&str, &str, &str); 2] = [
    ("garcon-base", "garcon-base", "error_metadata"),
    ("garcon-interface", "garcon-base", "error_metadata"),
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

const PENDING: [(&str, &[&str]); 9] = [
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
        &[
            "CarryOverPageIntegrityError",
            "CarryOverTranscriptCollision",
            "RegistryError",
            "TransientControlActionError",
        ],
    ),
    ("garcon-controller", &["TranscriptSearchSettingsError"]),
    (
        "garcon-execution",
        &[
            "CommandExecutionControlError",
            "CommandLedgerError",
            "CommandValidationError",
            "ControlTransitionError",
            "ExecutionAggregateError",
            "MissingAcceptedInputRequestId",
            "QueueEntryMutationError",
            "QueueEntrySteerError",
            "QueuePauseChangedError",
            "SharedCoordinatorError",
            "StartProjectUnavailableError",
            "SteerDeliveryError",
            "SteerIdentityCapacityError",
        ],
    ),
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
    (
        "garcon-stores",
        &[
            "CanvasError",
            "ModelSelectionError",
            "PreambleCatalogCommittedUnknownError",
            "PreambleDomainError",
            "ScheduledPromptDomainError",
            "SnippetCatalogCommittedUnknownError",
            "SnippetDomainError",
        ],
    ),
];

#[derive(Default)]
struct DiagnosticImpls(BTreeSet<String>);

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
        if implements && let syn::Type::Path(implementor) = item.self_ty.as_ref() {
            let name = implementor.path.segments.last().unwrap().ident.to_string();
            self.0.insert(name);
        }
        syn::visit::visit_item_impl(self, item);
    }
}

#[derive(Default)]
struct Names(BTreeSet<String>);

impl Names {
    fn tokens(&mut self, stream: proc_macro2::TokenStream) {
        for tree in stream {
            match tree {
                proc_macro2::TokenTree::Ident(ident) => {
                    self.0.insert(ident.to_string());
                }
                proc_macro2::TokenTree::Group(group) => self.tokens(group.stream()),
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Names {
    fn visit_ident(&mut self, ident: &'ast proc_macro2::Ident) {
        self.0.insert(ident.to_string());
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        self.tokens(item.tokens.clone());
        syn::visit::visit_macro(self, item);
    }
}

struct Resolver<'a> {
    function: &'a str,
    names: Option<BTreeSet<String>>,
}

impl<'ast> Visit<'ast> for Resolver<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_code(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        if function.sig.ident == self.function {
            let mut names = Names::default();
            names.visit_block(&function.block);
            self.names.get_or_insert_default().extend(names.0);
        }
        syn::visit::visit_item_fn(self, function);
    }
}

fn production_files(roots: &[PathBuf]) -> Vec<syn::File> {
    crate_panic_sites(roots)
        .0
        .into_keys()
        .map(|path| {
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        })
        .collect()
}

fn listed(types: &[&str]) -> BTreeSet<String> {
    types.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn every_diagnostic_error_is_resolved_by_its_crate_or_explicitly_listed() {
    let roots: BTreeMap<String, Vec<PathBuf>> = shipping_crate_roots().into_iter().collect();
    let files: BTreeMap<&str, Vec<syn::File>> = roots
        .iter()
        .map(|(name, roots)| (name.as_str(), production_files(roots)))
        .collect();
    let mut implemented: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (name, files) in &files {
        let mut impls = DiagnosticImpls::default();
        files.iter().for_each(|file| impls.visit_file(file));
        if !impls.0.is_empty() {
            implemented.insert(name, impls.0);
        }
    }

    let mut problems = Vec::new();
    for (owner, resolver_crate, function) in RESOLVERS {
        let mut resolver = Resolver {
            function,
            names: None,
        };
        files[resolver_crate]
            .iter()
            .for_each(|file| resolver.visit_file(file));
        let names = resolver
            .names
            .unwrap_or_else(|| panic!("{resolver_crate} has no function {function}"));
        for implementor in implemented.remove(owner).unwrap_or_default() {
            if !names.contains(&implementor) {
                problems.push(format!(
                    "{owner}: {resolver_crate}'s {function} does not resolve {implementor}"
                ));
            }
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
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
