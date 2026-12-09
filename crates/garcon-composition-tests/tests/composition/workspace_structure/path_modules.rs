//! `#[path]` modules stay on their side of the crate.

use std::path::Path;

use syn::visit::Visit;

use super::{all_rust_files, crates_root, metadata, strings};

const NESTED_PATH_REJECTION: &str = "declares a #[path] module inside or as an inline module, \
     which the boundary check does not resolve; declare it at file level";

const COMPUTED_PATH_REJECTION: &str = "gives #[path] a value other than a string literal, which \
     the boundary check cannot read; write the path as a literal";

const MACRO_PATH_REJECTION: &str = "declares a module or a #[path] attribute inside a macro, \
     which the boundary check does not read; declare the module outside the macro";

const INCLUDE_PATH_REJECTION: &str = "uses include!, which pulls in a file the boundary check \
     does not follow; declare a module for the file instead";

/// The values of an item's `#[path]` attributes, written directly or through
/// `cfg_attr` at any depth; `None` for a value that is not a string literal.
fn declared_paths(attrs: &[syn::Attribute]) -> Vec<Option<String>> {
    fn collect(meta: &syn::Meta, paths: &mut Vec<Option<String>>) {
        match meta {
            syn::Meta::NameValue(pair) if pair.path.is_ident("path") => {
                paths.push(match &pair.value {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(path),
                        ..
                    }) => Some(path.value()),
                    _ => None,
                });
            }
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                match list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                ) {
                    Ok(metas) => {
                        for meta in metas.iter().skip(1) {
                            collect(meta, paths);
                        }
                    }
                    Err(_) => paths.push(None),
                }
            }
            _ => {}
        }
    }
    let mut paths = Vec::new();
    for attr in attrs {
        collect(&attr.meta, &mut paths);
    }
    paths
}

/// Whether an attribute's tokens set `path`, directly or inside `cfg_attr`.
fn sets_a_path(attribute: proc_macro2::TokenStream) -> bool {
    use proc_macro2::TokenTree;
    let tokens: Vec<TokenTree> = attribute.into_iter().collect();
    tokens.iter().enumerate().any(|(index, token)| match token {
        TokenTree::Ident(ident) => {
            ident == "path"
                && matches!(tokens.get(index + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '=')
        }
        TokenTree::Group(group) => sets_a_path(group.stream()),
        TokenTree::Punct(_) | TokenTree::Literal(_) => false,
    })
}

/// The file-level `#[path]` modules of one source file, test code included,
/// and the constructs that would load a module the scan cannot see.
#[derive(Default)]
struct PathModules {
    paths: Vec<String>,
    within: usize,
    rejected: Vec<&'static str>,
}

impl PathModules {
    fn scan_macro_tokens(&mut self, tokens: proc_macro2::TokenStream) {
        use proc_macro2::{Delimiter, TokenTree};
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let punct = |index: usize, char: char| matches!(tokens.get(index), Some(TokenTree::Punct(punct)) if punct.as_char() == char);
        for (index, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Group(group) => {
                    if group.delimiter() == Delimiter::Bracket
                        && index > 0
                        && (punct(index - 1, '#') || punct(index - 1, '!'))
                        && sets_a_path(group.stream())
                    {
                        self.rejected.push(MACRO_PATH_REJECTION);
                    }
                    self.scan_macro_tokens(group.stream());
                }
                TokenTree::Ident(ident) => {
                    if ident == "include" && punct(index + 1, '!') {
                        self.rejected.push(INCLUDE_PATH_REJECTION);
                    }
                    if ident == "mod"
                        && matches!(tokens.get(index + 1), Some(TokenTree::Ident(_)))
                        && punct(index + 2, ';')
                    {
                        self.rejected.push(MACRO_PATH_REJECTION);
                    }
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for PathModules {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        for path in declared_paths(&module.attrs) {
            match path {
                None => self.rejected.push(COMPUTED_PATH_REJECTION),
                Some(_) if self.within > 0 || module.content.is_some() => {
                    self.rejected.push(NESTED_PATH_REJECTION);
                }
                Some(path) => self.paths.push(path),
            }
        }
        if module.content.is_some() {
            self.within += 1;
            syn::visit::visit_item_mod(self, module);
            self.within -= 1;
        }
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        if item
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "include")
        {
            self.rejected.push(INCLUDE_PATH_REJECTION);
        }
        self.scan_macro_tokens(item.tokens.clone());
    }
}

fn scan_path_modules(source: &str) -> syn::Result<PathModules> {
    let mut modules = PathModules::default();
    modules.visit_file(&syn::parse_file(source)?);
    Ok(modules)
}

#[test]
fn path_modules_stay_on_their_side_of_the_crate() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let root = crates_root().canonicalize().unwrap();
    let relative = |path: &Path| {
        path.strip_prefix(&root)
            .unwrap_or(path)
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    };
    let mut violations = Vec::new();
    for package in metadata["packages"].as_array().unwrap() {
        if !members.contains(&package["id"].as_str().unwrap()) {
            continue;
        }
        let crate_root = Path::new(package["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap();
        // The top-level entry of the crate a path lies under: src, tests,
        // benches, examples or a root file such as build.rs.
        let side = |path: &Path| {
            path.strip_prefix(&crate_root)
                .ok()
                .and_then(|path| path.components().next())
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
        };
        for file in all_rust_files(&crate_root) {
            let source = std::fs::read_to_string(&file)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            let modules = scan_path_modules(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
            for reason in modules.rejected {
                violations.push(format!("{}: {reason}", relative(&file)));
            }
            for path in modules.paths {
                let Ok(module) = file.parent().unwrap().join(&path).canonicalize() else {
                    violations.push(format!(
                        "{}: #[path = {path:?}] names no file",
                        relative(&file)
                    ));
                    continue;
                };
                let (from, to) = (side(&file), side(&module));
                if from == to {
                    continue;
                }
                let (file, module) = (relative(&file), relative(&module));
                match (from.as_deref(), to.as_deref()) {
                    (_, None) | (None, _) => {
                        violations.push(format!("{file} loads {module} from outside its crate"));
                    }
                    (Some("src"), Some("tests")) => {
                        violations.push(format!(
                            "{file} loads {module} from the crate's tests; a unit-test module lives beside \
                             the source it tests"
                        ));
                    }
                    (Some(from), Some(to)) => violations.push(format!(
                        "{file} loads {module} from the crate's {to} into its {from}"
                    )),
                }
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn the_path_module_scan_reads_file_level_paths_and_rejects_what_it_cannot_follow() {
    let scan = |source: &str| scan_path_modules(source).unwrap();
    let modules = scan(
        "#[path = \"a.rs\"] mod a;\n\
         #[cfg(test)] #[path = \"b.rs\"] mod b;\n\
         #[cfg_attr(unix, path = \"c.rs\")] mod c;\n\
         #[cfg_attr(windows, allow(dead_code))] mod d;\n\
         #[cfg_attr(unix, cfg_attr(test, path = \"e.rs\"))] mod e;\n\
         #[cfg_attr(unix, allow(dead_code), path = \"f.rs\")] mod f;\n\
         #[doc = include_str!(\"g.md\")] mod g { fn h() {} }",
    );
    assert_eq!(modules.paths, ["a.rs", "b.rs", "c.rs", "e.rs", "f.rs"]);
    assert_eq!(modules.rejected, Vec::<&str>::new());
    for (source, reason) in [
        ("mod a { #[path = \"b.rs\"] mod b; }", NESTED_PATH_REJECTION),
        ("#[path = \"a\"] mod a { mod b; }", NESTED_PATH_REJECTION),
        (
            "fn f() { mod a { #[cfg_attr(unix, path = \"b.rs\")] mod b; } }",
            NESTED_PATH_REJECTION,
        ),
        (
            "#[path = concat!(\"../src/\", \"lib.rs\")] mod a;",
            COMPUTED_PATH_REJECTION,
        ),
        (
            "#[cfg_attr(unix, path = concat!(\"a\", \".rs\"))] mod a;",
            COMPUTED_PATH_REJECTION,
        ),
        ("macro_rules! m { () => { mod a; } }", MACRO_PATH_REJECTION),
        (
            "m! { #[path = \"../src/lib.rs\"] mod a {} }",
            MACRO_PATH_REJECTION,
        ),
        (
            "m!(#[cfg_attr(unix, path = \"a.rs\")] struct A;);",
            MACRO_PATH_REJECTION,
        ),
        ("include!(\"../src/lib.rs\");", INCLUDE_PATH_REJECTION),
        (
            "fn f() -> u8 { std::include!(\"value.rs\") }",
            INCLUDE_PATH_REJECTION,
        ),
        (
            "fn f() { let _ = vec![include!(\"a.rs\")]; }",
            INCLUDE_PATH_REJECTION,
        ),
    ] {
        assert_eq!(scan(source).rejected, [reason], "{source}");
    }
}
