//! The panic-site table of the shipping crates and the scanner that keeps it
//! current.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use syn::visit::Visit;

use super::{compiled_only_for_tests, crates_root, metadata, strings};

/// Crates whose source never ships, so the panic-site table leaves them out.
const NOT_SHIPPING: [(&str, &str); 3] = [
    (
        "garcon-bench",
        "a load generator run by hand against a server; never shipped",
    ),
    (
        "garcon-cases",
        "the recorded-case replay harness; only tests depend on it",
    ),
    (
        "garcon-composition-tests",
        "tests and the test-only binaries they spawn; never shipped",
    ),
];

/// The kinds of panic site the table counts, in its column order.
const PANIC_SITE_KINDS: [&str; 6] = [
    "unwrap",
    "unwrap_err",
    "expect",
    "expect_err",
    "panic!",
    "unreachable!",
];

/// Panic sites in each shipping crate's source outside test code, in the
/// order of `PANIC_SITE_KINDS`, counted over every platform's code, macro
/// arguments and constants included. Every site is a reviewed internal
/// invariant; the table changes only on purpose, in the commit that adds or
/// removes one.
const PANIC_SITES: [(&str, [usize; 6]); 32] = [
    ("garcon-agent-amp", [0, 0, 0, 0, 0, 0]),
    ("garcon-agent-antigravity", [0, 0, 2, 0, 0, 0]),
    ("garcon-agent-claude", [0, 0, 5, 0, 0, 0]),
    ("garcon-agent-codex", [0, 0, 22, 0, 0, 0]),
    ("garcon-agent-cursor", [0, 0, 5, 0, 0, 0]),
    (
        "garcon-agent-direct-anthropic-compatible",
        [0, 0, 0, 0, 0, 0],
    ),
    ("garcon-agent-direct-openai-compatible", [0, 0, 0, 0, 0, 0]),
    (
        "garcon-agent-direct-openai-responses-compatible",
        [0, 0, 0, 0, 0, 0],
    ),
    ("garcon-agent-factory", [0, 0, 5, 0, 0, 0]),
    ("garcon-agent-opencode", [0, 0, 13, 0, 0, 0]),
    ("garcon-agent-pi", [0, 0, 2, 0, 0, 0]),
    ("garcon-agent-shell", [0, 0, 1, 0, 0, 0]),
    ("garcon-agents-common", [0, 1, 20, 0, 0, 1]),
    ("garcon-base", [0, 0, 7, 0, 0, 2]),
    ("garcon-chats", [0, 0, 6, 0, 0, 1]),
    ("garcon-cli", [0, 0, 2, 0, 0, 0]),
    ("garcon-contract", [0, 0, 38, 0, 1, 1]),
    ("garcon-controller", [0, 0, 3, 0, 0, 0]),
    ("garcon-execution", [0, 0, 18, 0, 0, 0]),
    ("garcon-executor", [0, 0, 0, 0, 0, 0]),
    ("garcon-http", [0, 0, 20, 0, 0, 2]),
    ("garcon-interface", [0, 0, 0, 0, 0, 0]),
    ("garcon-ipc", [0, 0, 0, 0, 0, 0]),
    ("garcon-js", [0, 0, 9, 0, 0, 1]),
    ("garcon-ledger", [0, 0, 4, 0, 0, 1]),
    ("garcon-link", [0, 0, 23, 0, 0, 1]),
    ("garcon-outbound", [0, 0, 0, 0, 0, 0]),
    ("garcon-remote-client", [0, 0, 1, 0, 0, 1]),
    ("garcon-runtime", [0, 0, 13, 0, 0, 1]),
    ("garcon-search", [0, 0, 3, 0, 0, 0]),
    ("garcon-stores", [0, 0, 6, 0, 0, 2]),
    ("garcon-tls", [0, 0, 0, 0, 0, 0]),
];

/// Counts of each kind in `PANIC_SITE_KINDS`.
type PanicSiteCounts = [usize; 6];

const INCLUDE_REJECTION: &str = "include! pulls in code the panic-site scan does not read";

const MACRO_MODULE_REJECTION: &str =
    "an out-of-line module declared inside a macro is not followed by the panic-site scan";

fn method_site_kind(name: &str) -> Option<usize> {
    PANIC_SITE_KINDS[..4].iter().position(|kind| *kind == name)
}

fn macro_site_kind(name: &str) -> Option<usize> {
    match name {
        "panic" => Some(4),
        "unreachable" => Some(5),
        _ => None,
    }
}

/// An out-of-line module a source file declares outside test code.
struct DeclaredModule {
    /// The inline modules enclosing the declaration, outermost first.
    within: Vec<String>,
    name: String,
    path: Option<String>,
}

/// The panic sites in one source file and the modules it declares, both
/// outside items compiled only for tests.
#[derive(Default)]
struct PanicSiteScan {
    counts: PanicSiteCounts,
    modules: Vec<DeclaredModule>,
    within: Vec<String>,
    /// Constructs the scan cannot follow, which shipping source may not use.
    rejected: Vec<&'static str>,
}

impl PanicSiteScan {
    fn record(&mut self, kind: usize) {
        self.counts[kind] += 1;
    }

    /// Macro bodies are not parsed, so their tokens are matched instead:
    /// `.kind(...)`, any path ending in `::kind`, and `panic!` or
    /// `unreachable!`, at any depth.
    fn scan_macro_tokens(&mut self, tokens: proc_macro2::TokenStream) {
        use proc_macro2::{Delimiter, TokenTree};
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let punct = |index: usize, char: char| matches!(tokens.get(index), Some(TokenTree::Punct(punct)) if punct.as_char() == char);
        for (index, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Group(group) => self.scan_macro_tokens(group.stream()),
                TokenTree::Ident(ident) => {
                    let name = ident.to_string();
                    if let Some(kind) = method_site_kind(&name) {
                        let called = index > 0
                            && punct(index - 1, '.')
                            && matches!(
                                tokens.get(index + 1),
                                Some(TokenTree::Group(group))
                                    if group.delimiter() == Delimiter::Parenthesis
                            );
                        let named = index > 1 && punct(index - 1, ':') && punct(index - 2, ':');
                        if called || named {
                            self.record(kind);
                        }
                    }
                    if let Some(kind) = macro_site_kind(&name)
                        && punct(index + 1, '!')
                    {
                        self.record(kind);
                    }
                    if name == "include" && punct(index + 1, '!') {
                        self.rejected.push(INCLUDE_REJECTION);
                    }
                    if name == "mod"
                        && matches!(tokens.get(index + 1), Some(TokenTree::Ident(_)))
                        && punct(index + 2, ';')
                    {
                        self.rejected.push(MACRO_MODULE_REJECTION);
                    }
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

pub(super) fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::ForeignMod(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::TraitAlias(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

pub(super) fn expr_attrs(expr: &syn::Expr) -> &[syn::Attribute] {
    match expr {
        syn::Expr::Array(expr) => &expr.attrs,
        syn::Expr::Assign(expr) => &expr.attrs,
        syn::Expr::Async(expr) => &expr.attrs,
        syn::Expr::Await(expr) => &expr.attrs,
        syn::Expr::Binary(expr) => &expr.attrs,
        syn::Expr::Block(expr) => &expr.attrs,
        syn::Expr::Break(expr) => &expr.attrs,
        syn::Expr::Call(expr) => &expr.attrs,
        syn::Expr::Cast(expr) => &expr.attrs,
        syn::Expr::Closure(expr) => &expr.attrs,
        syn::Expr::Const(expr) => &expr.attrs,
        syn::Expr::Continue(expr) => &expr.attrs,
        syn::Expr::Field(expr) => &expr.attrs,
        syn::Expr::ForLoop(expr) => &expr.attrs,
        syn::Expr::Group(expr) => &expr.attrs,
        syn::Expr::If(expr) => &expr.attrs,
        syn::Expr::Index(expr) => &expr.attrs,
        syn::Expr::Let(expr) => &expr.attrs,
        syn::Expr::Lit(expr) => &expr.attrs,
        syn::Expr::Loop(expr) => &expr.attrs,
        syn::Expr::Macro(expr) => &expr.attrs,
        syn::Expr::Match(expr) => &expr.attrs,
        syn::Expr::MethodCall(expr) => &expr.attrs,
        syn::Expr::Paren(expr) => &expr.attrs,
        syn::Expr::Path(expr) => &expr.attrs,
        syn::Expr::Range(expr) => &expr.attrs,
        syn::Expr::Reference(expr) => &expr.attrs,
        syn::Expr::Repeat(expr) => &expr.attrs,
        syn::Expr::Return(expr) => &expr.attrs,
        syn::Expr::Struct(expr) => &expr.attrs,
        syn::Expr::Try(expr) => &expr.attrs,
        syn::Expr::TryBlock(expr) => &expr.attrs,
        syn::Expr::Tuple(expr) => &expr.attrs,
        syn::Expr::Unary(expr) => &expr.attrs,
        syn::Expr::Unsafe(expr) => &expr.attrs,
        syn::Expr::While(expr) => &expr.attrs,
        syn::Expr::Yield(expr) => &expr.attrs,
        _ => &[],
    }
}

/// Whether attributes compile their item only for tests, or mark a test,
/// directly or through `cfg_attr`.
pub(super) fn test_code(attrs: &[syn::Attribute]) -> bool {
    let marks_test = |path: &syn::Path| {
        path.segments
            .last()
            .is_some_and(|segment| segment.ident == "test")
    };
    attrs.iter().any(|attr| {
        compiled_only_for_tests(attr)
            || marks_test(attr.path())
            || (attr.path().is_ident("cfg_attr")
                && attr
                    .parse_args_with(
                        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                    )
                    .is_ok_and(|metas| metas.iter().skip(1).any(|meta| marks_test(meta.path()))))
    })
}

impl<'ast> Visit<'ast> for PanicSiteScan {
    fn visit_file(&mut self, file: &'ast syn::File) {
        if !test_code(&file.attrs) {
            syn::visit::visit_file(self, file);
        }
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_code(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        let name = syn::ext::IdentExt::unraw(&module.ident).to_string();
        if module.content.is_some() {
            self.within.push(name);
            syn::visit::visit_item_mod(self, module);
            self.within.pop();
            return;
        }
        let path = module.attrs.iter().find_map(|attr| match &attr.meta {
            syn::Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(path),
                    ..
                }) => Some(path.value()),
                _ => None,
            },
            _ => None,
        });
        self.modules.push(DeclaredModule {
            within: self.within.clone(),
            name,
            path,
        });
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs[..],
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !test_code(attrs) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs[..],
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Macro(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !test_code(attrs) {
            syn::visit::visit_trait_item(self, item);
        }
    }

    // Test hooks inside production functions: `#[cfg(test)]` on a statement,
    // an expression, a match arm or a field initializer.
    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !test_code(&local.attrs) {
            syn::visit::visit_local(self, local);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !test_code(expr_attrs(expr)) {
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if !test_code(&arm.attrs) {
            syn::visit::visit_arm(self, arm);
        }
    }

    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        if !test_code(&field.attrs) {
            syn::visit::visit_field_value(self, field);
        }
    }

    fn visit_stmt_macro(&mut self, item: &'ast syn::StmtMacro) {
        if !test_code(&item.attrs) {
            syn::visit::visit_stmt_macro(self, item);
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if let Some(kind) = method_site_kind(&call.method.to_string()) {
            self.record(kind);
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    // Any qualified path to a panicking method counts, whatever its owner:
    // `Option::unwrap`, `<Result<T, E>>::expect`, or an alias's.
    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        let qualified = path.qself.is_some() || path.path.segments.len() > 1;
        if qualified
            && let Some(name) = path.path.segments.last()
            && let Some(kind) = method_site_kind(&name.ident.to_string())
        {
            self.record(kind);
        }
        syn::visit::visit_expr_path(self, path);
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        if let Some(name) = item.path.segments.last() {
            let name = name.ident.to_string();
            if let Some(kind) = macro_site_kind(&name) {
                self.record(kind);
            }
            if name == "include" {
                self.rejected.push(INCLUDE_REJECTION);
            }
        }
        self.scan_macro_tokens(item.tokens.clone());
    }
}

fn scan_panic_sites(source: &str) -> syn::Result<PanicSiteScan> {
    let mut scan = PanicSiteScan::default();
    scan.visit_file(&syn::parse_file(source)?);
    Ok(scan)
}

/// The panic sites in each file of a crate reached from its target roots
/// through modules compiled outside tests, and the constructs the scan
/// rejected, by file.
pub(super) fn crate_panic_sites(
    roots: &[PathBuf],
) -> (
    BTreeMap<PathBuf, PanicSiteCounts>,
    Vec<(PathBuf, &'static str)>,
) {
    let mut files = BTreeMap::new();
    let mut rejected = Vec::new();
    // Each file with the directory its out-of-line modules live in.
    let mut pending: Vec<(PathBuf, PathBuf)> = roots
        .iter()
        .map(|root| (root.clone(), root.parent().unwrap().to_path_buf()))
        .collect();
    while let Some((file, directory)) = pending.pop() {
        if files.contains_key(&file) {
            continue;
        }
        let source = std::fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        let scan =
            scan_panic_sites(&source).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        for module in &scan.modules {
            let base = module
                .within
                .iter()
                .fold(directory.clone(), |base, name| base.join(name));
            pending.push(match &module.path {
                Some(path) => {
                    let child = if module.within.is_empty() {
                        file.parent().unwrap().join(path)
                    } else {
                        base.join(path)
                    };
                    let children = child.parent().unwrap().to_path_buf();
                    (child, children)
                }
                None => {
                    let flat = base.join(format!("{}.rs", module.name));
                    let nested = base.join(&module.name).join("mod.rs");
                    assert!(
                        flat.is_file() || nested.is_file(),
                        "{} declares module {} but neither {} nor {} exists",
                        file.display(),
                        module.name,
                        flat.display(),
                        nested.display()
                    );
                    let child = if flat.is_file() { flat } else { nested };
                    (child, base.join(&module.name))
                }
            });
        }
        rejected.extend(scan.rejected.iter().map(|reason| (file.clone(), *reason)));
        files.insert(file, scan.counts);
    }
    (files, rejected)
}

fn panic_sites_table(actual: &BTreeMap<String, PanicSiteCounts>) -> String {
    let mut table = format!(
        "const PANIC_SITES: [(&str, [usize; 6]); {}] = [\n",
        actual.len()
    );
    for (krate, counts) in actual {
        let counts: Vec<_> = counts.iter().map(ToString::to_string).collect();
        table.push_str(&format!("    (\"{krate}\", [{}]),\n", counts.join(", ")));
    }
    table.push_str("];");
    table
}

/// Each shipping workspace crate by name, with the root source files of its
/// library, procedural macro, and binary targets.
pub(super) fn shipping_crate_roots() -> Vec<(String, Vec<PathBuf>)> {
    let metadata = metadata();
    let members: BTreeSet<&str> = strings(&metadata["workspace_members"])
        .into_iter()
        .collect();
    let mut crates = Vec::new();
    for package in metadata["packages"].as_array().unwrap() {
        if !members.contains(package["id"].as_str().unwrap()) {
            continue;
        }
        let name = package["name"].as_str().unwrap();
        if NOT_SHIPPING.iter().any(|(excluded, _)| *excluded == name) {
            continue;
        }
        let roots: Vec<PathBuf> = package["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|target| {
                strings(&target["kind"])
                    .iter()
                    .any(|kind| matches!(*kind, "lib" | "rlib" | "proc-macro" | "bin"))
            })
            .map(|target| PathBuf::from(target["src_path"].as_str().unwrap()))
            .collect();
        crates.push((name.to_owned(), roots));
    }
    crates
}

#[test]
fn shipping_crates_record_every_panic_site_in_the_table() {
    let mut actual = BTreeMap::new();
    let mut files_by_crate = BTreeMap::new();
    let mut rejections = Vec::new();
    for (name, roots) in shipping_crate_roots() {
        let (files, rejected) = crate_panic_sites(&roots);
        rejections.extend(rejected);
        let mut counts = PanicSiteCounts::default();
        for file_counts in files.values() {
            for (total, count) in counts.iter_mut().zip(file_counts) {
                *total += count;
            }
        }
        actual.insert(name.clone(), counts);
        files_by_crate.insert(name, files);
    }
    let recorded: BTreeMap<String, PanicSiteCounts> = PANIC_SITES
        .iter()
        .map(|(krate, counts)| ((*krate).to_owned(), *counts))
        .collect();

    let mut differences: Vec<String> = rejections
        .iter()
        .map(|(file, reason)| {
            let file = file.strip_prefix(crates_root()).unwrap_or(file);
            format!(
                "{}: {reason}; shipping source may not use it",
                file.display()
            )
        })
        .collect();
    for krate in actual
        .keys()
        .chain(recorded.keys())
        .collect::<BTreeSet<_>>()
    {
        match (recorded.get(krate), actual.get(krate)) {
            (None, Some(_)) => differences.push(format!(
                "{krate} is neither in PANIC_SITES nor in NOT_SHIPPING"
            )),
            (Some(_), None) => differences.push(format!(
                "{krate} is in PANIC_SITES but is not a shipping workspace crate"
            )),
            (Some(expected), Some(found)) => {
                for (kind, name) in PANIC_SITE_KINDS.iter().enumerate() {
                    if expected[kind] == found[kind] {
                        continue;
                    }
                    let root = crates_root();
                    let files: Vec<_> = files_by_crate[krate.as_str()]
                        .iter()
                        .filter(|(_, counts)| counts[kind] > 0)
                        .map(|(file, counts)| {
                            let file = file.strip_prefix(root).unwrap_or(file);
                            format!("{} ({})", file.display(), counts[kind])
                        })
                        .collect();
                    differences.push(format!(
                        "{krate} {name}: recorded {}, found {}; current sites by file: {}",
                        expected[kind],
                        found[kind],
                        files.join(", ")
                    ));
                }
            }
            (None, None) => {}
        }
    }
    assert!(
        differences.is_empty(),
        "The panic-site table does not match the shipping source.\n\n{}\n\n\
         A panic reachable from external input or routine environment failure is \
         never acceptable: return an error instead. A new unwrap, expect, panic! or \
         unreachable! that guards a reviewed internal invariant, or a removed one, \
         is recorded by updating PANIC_SITES in the same commit, where the reviewer \
         sees it. Test code (items compiled only for tests or the test-support \
         feature) is not counted.\n\nThe table for the current source:\n\n{}",
        differences.join("\n"),
        panic_sites_table(&actual)
    );
}

#[test]
fn the_panic_site_scanner_counts_only_code_compiled_outside_tests() {
    let counts = |source: &str| scan_panic_sites(source).unwrap().counts;
    assert_eq!(
        counts("fn f(o: Option<u8>) -> u8 { o.unwrap() }"),
        [1, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f(r: Result<u8, u8>) -> u8 {
                 let _ = r.unwrap_err();
                 let _ = r.expect_err(\"ok\");
                 if r.is_err() { panic!(\"no\") }
                 match r { Ok(_) => unreachable!(), Err(e) => e }
             }"
        ),
        [0, 1, 0, 1, 1, 1]
    );
    for gate in [
        "#[cfg(test)]",
        "#[cfg(all(test, unix))]",
        "#[cfg(any(test, feature = \"test-support\"))]",
        "#[cfg(feature = \"test-support\")]",
    ] {
        assert_eq!(
            counts(&format!(
                "{gate} mod tests {{ fn f(o: Option<u8>) -> u8 {{ o.unwrap() }} }}
                 {gate} fn g(o: Option<u8>) -> u8 {{ o.expect(\"x\") }}"
            )),
            [0; 6],
            "{gate}"
        );
    }
    assert_eq!(
        counts("#[cfg(not(test))] fn f(o: Option<u8>) -> u8 { o.unwrap() }"),
        [1, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        counts("#[tokio::test] async fn case() { Some(1).unwrap(); }"),
        [0; 6]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>) -> u8 {
                 o.unwrap_or(0) + o.unwrap_or_default() + o.unwrap_or_else(|| 0)
             }"
        ),
        [0; 6]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>, r: Result<u8, u8>) -> String {
                 let _ = serde_json::json!({ \"value\": r.expect(\"ok\") });
                 let _ = vec![o.map(Option::Some).map(Option::unwrap)];
                 format!(\"{}\", o.expect(\"present\"))
             }"
        ),
        [1, 0, 2, 0, 0, 0]
    );
    assert_eq!(
        counts("fn f() { tokio::select! { _ = a => unreachable!(\"never\"), } }"),
        [0, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        counts("impl S { #[cfg(test)] fn f(&self) { self.0.unwrap(); } }"),
        [0; 6]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>) -> u8 {
                 #[cfg(test)]
                 let hook = o.unwrap();
                 #[cfg(test)]
                 if hook > 0 { o.expect(\"hooked\"); }
                 #[cfg(test)]
                 panic!(\"hooked\");
                 let s = S { #[cfg(test)] hook: o.unwrap(), value: 0 };
                 match o { #[cfg(test)] Some(0) => unreachable!(), _ => s.value }
             }"
        ),
        [0; 6]
    );
    let modules: Vec<_> = scan_panic_sites(
        "mod flat; #[cfg(unix)] mod platform; #[cfg(test)] mod tests; mod r#static;
         mod outer { #[path = \"x.rs\"] mod inner; }",
    )
    .unwrap()
    .modules
    .into_iter()
    .map(|module| (module.within.join("::"), module.name, module.path))
    .collect();
    assert_eq!(
        modules,
        [
            (String::new(), "flat".to_owned(), None),
            (String::new(), "platform".to_owned(), None),
            (String::new(), "static".to_owned(), None),
            (
                "outer".to_owned(),
                "inner".to_owned(),
                Some("x.rs".to_owned())
            ),
        ]
    );
}

#[test]
fn the_panic_site_scanner_follows_paths_macros_and_modules_and_rejects_what_it_cannot_read() {
    let scan = |source: &str| scan_panic_sites(source).unwrap();
    let counts = |source: &str| scan(source).counts;
    // A path outside any macro, so only the path visitor can see it.
    assert_eq!(
        counts(
            "fn f(v: Vec<Option<u8>>) -> Vec<u8> { v.into_iter().map(Option::unwrap).collect() }"
        ),
        [1, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>, r: Result<u8, ()>, l: std::sync::LockResult<u8>) -> u8 {
                 <Option<u8>>::unwrap(o) + <Result<u8, ()>>::expect(r, \"x\")
                     + std::sync::LockResult::unwrap(l)
             }"
        ),
        [2, 0, 1, 0, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f(o: Option<u8>, r: Result<u8, ()>) -> String {
                 let _ = vec![Option::<u8>::unwrap(o)];
                 format!(\"{}\", <Result<u8, ()>>::expect_err(r, \"x\"))
             }"
        ),
        [1, 0, 0, 1, 0, 0]
    );
    for gate in ["#[cfg(any(test, unix))]", "#[cfg(feature = \"other\")]"] {
        assert_eq!(
            counts(&format!(
                "{gate} fn f(o: Option<u8>) -> u8 {{ o.unwrap() }}"
            )),
            [1, 0, 0, 0, 0, 0],
            "{gate}"
        );
    }
    assert_eq!(
        counts("macro_rules! fail { () => { panic!(\"never\") } }"),
        [0, 0, 0, 0, 1, 0]
    );
    assert_eq!(
        counts("fn f() { mod inner { pub fn g(o: Option<u8>) -> u8 { o.unwrap() } } }"),
        [1, 0, 0, 0, 0, 0]
    );
    for inner in ["#![cfg(test)]", "#![cfg(feature = \"test-support\")]"] {
        assert_eq!(
            counts(&format!(
                "{inner}\nfn f(o: Option<u8>) -> u8 {{ o.unwrap() }}"
            )),
            [0; 6],
            "{inner}"
        );
    }
    for marker in [
        "#[cfg_attr(unix, test)]",
        "#[cfg_attr(not(miri), tokio::test)]",
    ] {
        assert_eq!(
            counts(&format!("{marker} fn case() {{ Some(1).unwrap(); }}")),
            [0; 6],
            "{marker}"
        );
    }
    let declared = scan("#[path = \"platform/linux.rs\"] mod platform;").modules;
    assert_eq!(declared.len(), 1);
    assert_eq!(declared[0].path.as_deref(), Some("platform/linux.rs"));
    assert_eq!(
        scan("include!(\"generated.rs\");").rejected,
        [INCLUDE_REJECTION]
    );
    assert_eq!(
        scan("fn f() -> u8 { include!(\"value.rs\") }").rejected,
        [INCLUDE_REJECTION]
    );
    assert!(
        scan(
            "const A: &str = include_str!(\"a.txt\"); const B: &[u8] = include_bytes!(\"b.bin\");"
        )
        .rejected
        .is_empty()
    );
    assert_eq!(
        scan("cfg_if::cfg_if! { if #[cfg(unix)] { mod platform; } else { mod other; } }").rejected,
        [MACRO_MODULE_REJECTION, MACRO_MODULE_REJECTION]
    );
}
