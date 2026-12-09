//! The test-seam table: `cfg` attributes that change a shipping crate's
//! production code for tests. The table may only fall.

use std::collections::{BTreeMap, BTreeSet};

use syn::visit::Visit;

use super::crates_root;
use super::panic_sites::{
    crate_panic_sites, expr_attrs, item_attrs, shipping_crate_roots, test_code,
};

/// The kinds of seam the table counts, in its column order. An attribute that
/// names the test-support feature counts as `test-support`; otherwise one that
/// negates `test` counts as `cfg(not(test))`, and one that names it as
/// `cfg(test)`.
const TEST_SEAM_KINDS: [&str; 3] = ["cfg(test)", "cfg(not(test))", "test-support"];

/// Seam attributes in each shipping crate's production code, in the order of
/// `TEST_SEAM_KINDS`: on items other than modules, impl and trait members,
/// fields, enum variants, parameters, statements, expressions, and match arms.
/// Test modules are not counted, and nothing inside test-only code is. The
/// table only falls: a new seam is refused, and the commit that removes one
/// lowers it.
const TEST_SEAMS: [(&str, [usize; 3]); 32] = [
    ("garcon-agent-amp", [0, 0, 0]),
    ("garcon-agent-antigravity", [0, 0, 0]),
    ("garcon-agent-claude", [8, 0, 0]),
    ("garcon-agent-codex", [0, 0, 0]),
    ("garcon-agent-cursor", [0, 0, 0]),
    ("garcon-agent-direct-anthropic-compatible", [0, 0, 0]),
    ("garcon-agent-direct-openai-compatible", [0, 0, 0]),
    ("garcon-agent-direct-openai-responses-compatible", [0, 0, 0]),
    ("garcon-agent-factory", [5, 0, 0]),
    ("garcon-agent-opencode", [7, 0, 0]),
    ("garcon-agent-pi", [0, 0, 0]),
    ("garcon-agent-shell", [8, 0, 0]),
    ("garcon-agents-common", [2, 0, 5]),
    ("garcon-base", [1, 0, 6]),
    ("garcon-chats", [2, 0, 0]),
    ("garcon-cli", [0, 0, 0]),
    ("garcon-contract", [1, 0, 0]),
    ("garcon-controller", [98, 6, 7]),
    ("garcon-execution", [2, 0, 1]),
    ("garcon-executor", [8, 0, 3]),
    ("garcon-http", [15, 0, 7]),
    ("garcon-interface", [0, 0, 1]),
    ("garcon-ipc", [2, 0, 0]),
    ("garcon-js", [0, 0, 0]),
    ("garcon-ledger", [28, 1, 84]),
    ("garcon-link", [7, 0, 28]),
    ("garcon-outbound", [0, 0, 0]),
    ("garcon-remote-client", [1, 0, 19]),
    ("garcon-runtime", [42, 0, 8]),
    ("garcon-search", [3, 0, 0]),
    ("garcon-stores", [3, 0, 25]),
    ("garcon-tls", [0, 0, 0]),
];

/// Counts of each kind in `TEST_SEAM_KINDS`.
type TestSeamCounts = [usize; 3];

/// The seam kind of a `cfg` predicate, or `None` when it names neither `test`
/// nor the test-support feature.
fn seam_kind(predicate: &syn::Meta) -> Option<usize> {
    #[derive(Default)]
    struct Named {
        test: bool,
        not_test: bool,
        test_support: bool,
    }
    fn walk(meta: &syn::Meta, negated: bool, named: &mut Named) {
        match meta {
            syn::Meta::Path(path) if path.is_ident("test") => {
                if negated {
                    named.not_test = true;
                } else {
                    named.test = true;
                }
            }
            syn::Meta::NameValue(pair) if pair.path.is_ident("feature") => {
                named.test_support |= matches!(
                    &pair.value,
                    syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(name), .. })
                        if name.value() == "test-support"
                );
            }
            syn::Meta::List(list) => {
                let negated = negated != list.path.is_ident("not");
                let metas = list
                    .parse_args_with(
                        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                    )
                    .unwrap_or_default();
                for meta in &metas {
                    walk(meta, negated, named);
                }
            }
            syn::Meta::Path(_) | syn::Meta::NameValue(_) => {}
        }
    }
    let mut named = Named::default();
    walk(predicate, false, &mut named);
    if named.test_support {
        Some(2)
    } else if named.not_test {
        Some(1)
    } else if named.test {
        Some(0)
    } else {
        None
    }
}

/// The `cfg` predicate of an attribute, if it is a `cfg` attribute.
fn cfg_predicate(meta: &syn::Meta) -> Option<syn::Meta> {
    match meta {
        syn::Meta::List(list) if list.path.is_ident("cfg") => list.parse_args().ok(),
        _ => None,
    }
}

/// The seams in one source file.
#[derive(Default)]
struct TestSeamScan {
    counts: TestSeamCounts,
}

impl TestSeamScan {
    /// Counts the seams among `attrs` and returns whether they compile what
    /// they annotate only for tests, which the scan then does not enter.
    fn seams(&mut self, attrs: &[syn::Attribute]) -> bool {
        for kind in attrs
            .iter()
            .filter_map(|attr| cfg_predicate(&attr.meta))
            .filter_map(|predicate| seam_kind(&predicate))
        {
            self.counts[kind] += 1;
        }
        test_code(attrs)
    }

    /// Macro bodies are not parsed, so their `#[cfg(...)]` attributes are
    /// matched in the tokens instead, at any depth.
    fn scan_macro_tokens(&mut self, tokens: proc_macro2::TokenStream) {
        use proc_macro2::{Delimiter, TokenTree};
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        for (index, token) in tokens.iter().enumerate() {
            let TokenTree::Group(group) = token else {
                continue;
            };
            let attribute = group.delimiter() == Delimiter::Bracket
                && index > 0
                && matches!(&tokens[index - 1], TokenTree::Punct(punct) if punct.as_char() == '#');
            if attribute
                && let Ok(meta) = syn::parse2::<syn::Meta>(group.stream())
                && let Some(kind) = cfg_predicate(&meta).as_ref().and_then(seam_kind)
            {
                self.counts[kind] += 1;
            } else {
                self.scan_macro_tokens(group.stream());
            }
        }
    }
}

impl<'ast> Visit<'ast> for TestSeamScan {
    fn visit_file(&mut self, file: &'ast syn::File) {
        if !test_code(&file.attrs) {
            syn::visit::visit_file(self, file);
        }
    }

    // A test module is not a seam; the scan only skips it.
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let test_only = match item {
            syn::Item::Mod(module) => test_code(&module.attrs),
            _ => self.seams(item_attrs(item)),
        };
        if !test_only {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs[..],
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            _ => &[],
        };
        if !self.seams(attrs) {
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
        if !self.seams(attrs) {
            syn::visit::visit_trait_item(self, item);
        }
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if !self.seams(&field.attrs) {
            syn::visit::visit_field(self, field);
        }
    }

    fn visit_variant(&mut self, variant: &'ast syn::Variant) {
        if !self.seams(&variant.attrs) {
            syn::visit::visit_variant(self, variant);
        }
    }

    fn visit_receiver(&mut self, receiver: &'ast syn::Receiver) {
        if !self.seams(&receiver.attrs) {
            syn::visit::visit_receiver(self, receiver);
        }
    }

    // A typed function or closure parameter.
    fn visit_pat_type(&mut self, parameter: &'ast syn::PatType) {
        if !self.seams(&parameter.attrs) {
            syn::visit::visit_pat_type(self, parameter);
        }
    }

    // An untyped closure parameter.
    fn visit_pat_ident(&mut self, parameter: &'ast syn::PatIdent) {
        if !self.seams(&parameter.attrs) {
            syn::visit::visit_pat_ident(self, parameter);
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !self.seams(&local.attrs) {
            syn::visit::visit_local(self, local);
        }
    }

    fn visit_stmt_macro(&mut self, item: &'ast syn::StmtMacro) {
        if !self.seams(&item.attrs) {
            syn::visit::visit_stmt_macro(self, item);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !self.seams(expr_attrs(expr)) {
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if !self.seams(&arm.attrs) {
            syn::visit::visit_arm(self, arm);
        }
    }

    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        if !self.seams(&field.attrs) {
            syn::visit::visit_field_value(self, field);
        }
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        self.scan_macro_tokens(item.tokens.clone());
    }
}

fn scan_test_seams(source: &str) -> syn::Result<TestSeamCounts> {
    let mut scan = TestSeamScan::default();
    scan.visit_file(&syn::parse_file(source)?);
    Ok(scan.counts)
}

fn test_seams_table(actual: &BTreeMap<String, TestSeamCounts>) -> String {
    let mut table = format!(
        "const TEST_SEAMS: [(&str, [usize; 3]); {}] = [\n",
        actual.len()
    );
    for (krate, counts) in actual {
        let counts: Vec<_> = counts.iter().map(ToString::to_string).collect();
        table.push_str(&format!("    (\"{krate}\", [{}]),\n", counts.join(", ")));
    }
    table.push_str("];");
    table
}

#[test]
fn shipping_crates_record_every_test_seam_in_the_table() {
    let mut actual = BTreeMap::new();
    let mut files_by_crate = BTreeMap::new();
    for (name, roots) in shipping_crate_roots() {
        let (reached, _) = crate_panic_sites(&roots);
        let mut counts = TestSeamCounts::default();
        let mut files = BTreeMap::new();
        for file in reached.into_keys() {
            let source = std::fs::read_to_string(&file)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            let file_counts = scan_test_seams(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            for (total, count) in counts.iter_mut().zip(file_counts) {
                *total += count;
            }
            files.insert(file, file_counts);
        }
        actual.insert(name.clone(), counts);
        files_by_crate.insert(name, files);
    }
    let recorded: BTreeMap<String, TestSeamCounts> = TEST_SEAMS
        .iter()
        .map(|(krate, counts)| ((*krate).to_owned(), *counts))
        .collect();

    let mut differences = Vec::new();
    for krate in actual
        .keys()
        .chain(recorded.keys())
        .collect::<BTreeSet<_>>()
    {
        match (recorded.get(krate), actual.get(krate)) {
            (None, Some(_)) => differences.push(format!("{krate} is not in TEST_SEAMS")),
            (Some(_), None) => differences.push(format!(
                "{krate} is in TEST_SEAMS but is not a shipping workspace crate"
            )),
            (Some(expected), Some(found)) => {
                for (kind, name) in TEST_SEAM_KINDS.iter().enumerate() {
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
                        "{krate} {name}: recorded {}, found {}; current seams by file: {}",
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
        "The test-seam table does not match the shipping source.\n\n{}\n\n\
         A `cfg(test)`, `cfg(not(test))` or test-support attribute on a field, variant, \
         parameter, statement, expression or match arm compiles a different program \
         for tests than the one that ships. Do not add one: inject the dependency or \
         test through the public interface instead. When a seam is removed, lower \
         TEST_SEAMS in the same commit; the table never rises.\n\n\
         The table for the current source:\n\n{}",
        differences.join("\n"),
        test_seams_table(&actual)
    );
}

#[test]
fn the_test_seam_scanner_counts_attributes_inside_production_code() {
    let counts = |source: &str| scan_test_seams(source).unwrap();
    assert_eq!(
        counts(
            "#[cfg(test)] mod tests { fn f() { #[cfg(test)] let hook = 1; } }
             #[cfg(test)] #[path = \"x_tests.rs\"] mod x_tests;
             #[cfg(feature = \"test-support\")] pub mod testing;"
        ),
        [0, 0, 0]
    );
    assert_eq!(
        counts(
            "#[cfg(test)] fn helper() { #[cfg(test)] let inner = 1; }
             #[cfg(not(test))] use std::rc::Rc;
             #[cfg(any(test, feature = \"test-support\"))] impl S { fn hook(&self) {} }
             impl S { #[cfg(test)] fn hook(&self) {} #[cfg(test)] const HOOK: u8 = 0; }
             trait T { #[cfg(feature = \"test-support\")] fn hook(&self); }"
        ),
        [3, 1, 2]
    );
    assert_eq!(
        counts(
            "struct S { #[cfg(test)] hook: u8, #[cfg(feature = \"test-support\")] other: u8, value: u8 }
             enum E { A, #[cfg(any(test, feature = \"test-support\"))] TestDouble }"
        ),
        [1, 0, 2]
    );
    assert_eq!(
        counts(
            "fn f(#[cfg(test)] hook: u8, value: u8) {
                 let c = |#[cfg(test)] x: u8, #[cfg(test)] y| x;
             }"
        ),
        [3, 0, 0]
    );
    assert_eq!(
        counts(
            "fn f() {
                 #[cfg(test)]
                 let a = 1;
                 #[cfg(not(test))]
                 let b = 2;
                 #[cfg(all(test, unix))]
                 g();
                 #[cfg(test)]
                 hook!();
                 #[cfg(feature = \"test-support\")]
                 use std::rc::Rc;
             }"
        ),
        [3, 1, 1]
    );
    assert_eq!(
        counts(
            "fn f(o: u8) -> S {
                 let v = match o { #[cfg(test)] 0 => 1, _ => 2 };
                 S { #[cfg(not(feature = \"test-support\"))] hook: v, value: 0 }
             }"
        ),
        [1, 0, 1]
    );
    // A seam's own contents are not counted again; a production branch's are.
    assert_eq!(
        counts(
            "fn f() {
                 #[cfg(test)]
                 { #[cfg(test)] let inner = 1; }
                 #[cfg(not(test))]
                 { #[cfg(feature = \"test-support\")] g(); }
             }"
        ),
        [1, 1, 1]
    );
    assert_eq!(
        counts("fn f() { tokio::select! { #[cfg(test)] _ = a => {}, _ = b => {} } }"),
        [1, 0, 0]
    );
    for gate in [
        "#[cfg(unix)]",
        "#[cfg(feature = \"other\")]",
        "#[cfg_attr(test, derive(Debug))]",
    ] {
        assert_eq!(
            counts(&format!("struct S {{ {gate} value: u8 }}")),
            [0, 0, 0],
            "{gate}"
        );
    }
    assert_eq!(
        counts("#![cfg(test)]\nstruct S { #[cfg(test)] hook: u8 }"),
        [0, 0, 0]
    );
}
