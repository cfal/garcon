use std::collections::BTreeSet;

use serde_json::Value;
use syn::visit::Visit;

use super::panic_sites::crate_panic_sites;
use super::{all_rust_files, compiled_only_for_tests, crates_root, metadata, strings};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Shared,
    Executor,
    Controller,
    Client,
    Composition,
    Evaluator,
}

fn role(package: &str) -> Option<Role> {
    match package {
        "garcon-base"
        | "garcon-cases"
        | "garcon-contract"
        | "garcon-interface"
        | "garcon-ipc"
        | "garcon-js"
        | "garcon-link"
        | "garcon-outbound"
        | "garcon-eval-client"
        | "garcon-eval-protocol"
        | "garcon-script"
        | "garcon-test-doubles"
        | "garcon-tls" => Some(Role::Shared),
        "garcon-executor" | "garcon-runtime" | "garcon-agents-common" | "garcon-agents-acp" => {
            Some(Role::Executor)
        }
        "garcon-controller"
        | "garcon-stores"
        | "garcon-ledger"
        | "garcon-search"
        | "garcon-chats"
        | "garcon-execution"
        | "garcon-http"
        | "garcon-pull-request-reviews"
        | "garcon-remote-client"
        | "garcon-workflows" => Some(Role::Controller),
        "garcon-monty-worker" => Some(Role::Evaluator),
        "garcon-cli" => Some(Role::Client),
        "garcon-composition-tests" | "garcon-bench" | "garcon-xtask" => Some(Role::Composition),
        name if name.starts_with("garcon-agent-") => Some(Role::Executor),
        _ => None,
    }
}

fn may_depend_on(name: &str, from: Role, to: Role) -> bool {
    if to == Role::Evaluator {
        return matches!(
            name,
            "garcon-controller" | "garcon-executor" | "garcon-composition-tests"
        );
    }
    match from {
        Role::Composition => true,
        Role::Evaluator => to == Role::Shared,
        Role::Shared | Role::Client => to == Role::Shared,
        Role::Executor => matches!(to, Role::Shared | Role::Executor),
        Role::Controller => matches!(to, Role::Shared | Role::Controller),
    }
}

fn integration_may_depend_on(dependency: &str) -> bool {
    role(dependency) == Some(Role::Shared)
        || matches!(dependency, "garcon-agents-common" | "garcon-agents-acp")
}

const SHARED_ORDER: [&str; 13] = [
    "garcon-js",
    "garcon-cases",
    "garcon-contract",
    "garcon-eval-protocol",
    "garcon-base",
    "garcon-interface",
    "garcon-eval-client",
    "garcon-script",
    "garcon-test-doubles",
    "garcon-ipc",
    "garcon-tls",
    "garcon-link",
    "garcon-outbound",
];

fn shared_rank(package: &str) -> Option<usize> {
    SHARED_ORDER.iter().position(|name| *name == package)
}

#[test]
fn every_workspace_crate_has_a_role_and_respects_it() {
    let metadata = metadata();
    let members = strings(&metadata["workspace_members"]);
    let name_of = |id: &str| -> Option<&str> {
        metadata["packages"]
            .as_array()?
            .iter()
            .find(|package| package["id"] == id)?["name"]
            .as_str()
    };
    let mut violations = Vec::new();
    for node in metadata["resolve"]["nodes"]
        .as_array()
        .expect("resolved dependency graph")
    {
        let id = node["id"].as_str().expect("node id");
        if !members.contains(&id) {
            continue;
        }
        let name = name_of(id).expect("workspace member is a package");
        if role(name) == Some(Role::Shared) && shared_rank(name).is_none() {
            violations.push(format!(
                "{name} is a shared crate without a place in SHARED_ORDER"
            ));
        }
        let Some(from) = role(name) else {
            violations.push(format!(
                "{name} has no role; classify it in workspace_structure/roles.rs"
            ));
            continue;
        };
        for dependency_id in strings(&node["dependencies"]) {
            let dependency = name_of(dependency_id).expect("dependency is a package");
            if matches!(
                (name, dependency),
                (
                    "garcon-runtime",
                    "garcon-agents-common" | "garcon-agents-acp"
                ) | ("garcon-agents-common" | "garcon-agents-acp", "reqwest")
                    | ("garcon-agents-common", "garcon-agents-acp")
                    | ("garcon-contract", "async-trait" | "tokio-util")
                    | ("garcon-stores", "garcon-link")
                    | ("garcon-execution", "garcon-link")
                    | (
                        "garcon-base",
                        "garcon-contract" | "rustls" | "rustls-pki-types" | "webpki-roots"
                    )
            ) {
                violations.push(format!("{name} depends directly on {dependency}"));
            }
            if name != "garcon-monty-worker"
                && matches!(dependency, "monty" | "monty-types" | "monty-alloc")
            {
                violations.push(format!("{name} links the evaluator through {dependency}"));
            }
            if !members.contains(&dependency_id) {
                continue;
            }
            let allowed = match name {
                "garcon-eval-protocol" => matches!(dependency, "garcon-contract" | "garcon-js"),
                "garcon-eval-client" => {
                    matches!(dependency, "garcon-eval-protocol" | "garcon-base")
                }
                "garcon-monty-worker" => matches!(
                    dependency,
                    "garcon-eval-protocol"
                        | "garcon-eval-client"
                        | "garcon-contract"
                        | "garcon-cases"
                ),
                "garcon-workflows" => matches!(
                    dependency,
                    "garcon-contract"
                        | "garcon-cases"
                        | "garcon-script"
                        | "garcon-eval-protocol"
                        | "garcon-eval-client"
                ),
                "garcon-script" => matches!(
                    dependency,
                    "garcon-contract"
                        | "garcon-js"
                        | "garcon-eval-protocol"
                        | "garcon-eval-client"
                        | "garcon-cases"
                ),
                _ => true,
            };
            if !allowed {
                violations.push(format!("{name} depends on {dependency}"));
            }
            if name == "garcon-remote-client"
                && dependency != name
                && dependency != "garcon-stores"
                && role(dependency) != Some(Role::Shared)
            {
                violations.push(format!("{name} depends on controller crate {dependency}"));
            }
            if let Some(to) = role(dependency)
                && !may_depend_on(name, from, to)
            {
                violations.push(format!(
                    "{name} ({from:?}) depends on {dependency} ({to:?})"
                ));
            }
            if let (Some(own), Some(other)) = (shared_rank(name), shared_rank(dependency))
                && other >= own
            {
                violations.push(format!(
                    "{name} depends on {dependency}, which comes after it in the shared order"
                ));
            }
            if name.starts_with("garcon-agent-") && !integration_may_depend_on(dependency) {
                violations.push(format!(
                    "{name} is an integration and depends on {dependency}"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "ADR-022 violations:\n{}",
        violations.join("\n")
    );
}

fn normal_dependency_names<'a>(metadata: &'a Value, root: &str) -> BTreeSet<&'a str> {
    let packages = metadata["packages"].as_array().expect("package list");
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .expect("resolved dependency graph");
    let name_of = |id: &str| {
        packages
            .iter()
            .find(|package| package["id"] == id)
            .and_then(|package| package["name"].as_str())
            .expect("dependency is a package")
    };
    let root_id = packages
        .iter()
        .find(|package| package["name"] == root)
        .and_then(|package| package["id"].as_str())
        .expect("root is a workspace package");
    let mut visited = BTreeSet::from([root_id]);
    let mut pending = vec![root_id];
    while let Some(id) = pending.pop() {
        let node = nodes
            .iter()
            .find(|node| node["id"] == id)
            .expect("every package has a resolved node");
        for dependency in node["deps"].as_array().into_iter().flatten() {
            let normal = dependency["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|kind| kind["kind"].is_null());
            let package = dependency["pkg"].as_str().expect("dependency package id");
            if normal && visited.insert(package) {
                pending.push(package);
            }
        }
    }
    visited.remove(root_id);
    visited.into_iter().map(name_of).collect()
}

#[test]
fn garcon_js_and_garcon_contract_pull_in_no_async_runtime() {
    let metadata = metadata();
    for root in ["garcon-js", "garcon-contract"] {
        assert!(
            !normal_dependency_names(&metadata, root).contains("tokio"),
            "{root} reaches tokio through its normal dependencies"
        );
    }
}

const THIN_MAINS: [&str; 3] = [
    "garcon-cli/src/main.rs",
    "garcon-executor/src/main.rs",
    "garcon-controller/src/main.rs",
];

const MUSL_ALLOCATOR: &str = concat!(
    "#[cfg(target_env = \"musl\")]\n",
    "#[global_allocator]\n",
    "static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;\n",
);

fn assert_thin_main(path: &str, main: &str) {
    let (startup, limit) = match path {
        "garcon-executor/src/main.rs" | "garcon-controller/src/main.rs" => {
            assert!(
                main.starts_with(
                    "fn main() -> std::process::ExitCode {\n    garcon_monty_worker::dispatch();\n"
                ),
                "{path} must dispatch script workers before host startup"
            );
            (main, 6)
        }
        _ => (main.strip_prefix(MUSL_ALLOCATOR).unwrap_or(main), 5),
    };
    let code_lines = startup
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with("//"))
        .count();
    assert!(
        code_lines <= limit,
        "{path} has {code_lines} lines of code; startup belongs in the library"
    );
}

#[test]
fn single_role_binaries_stay_thin_mains() {
    for path in THIN_MAINS {
        let main = std::fs::read_to_string(crates_root().join(path))
            .unwrap_or_else(|error| panic!("{path} must exist: {error}"));
        assert_thin_main(path, &main);
    }
}

#[test]
#[should_panic(expected = "must dispatch script workers before host startup")]
fn worker_dispatch_must_be_the_first_standalone_statement() {
    assert_thin_main(
        "garcon-controller/src/main.rs",
        "fn main() -> std::process::ExitCode {\n    garcon_monty_worker::dispatch(); init();\n    run()\n}\n",
    );
}

#[test]
#[should_panic(expected = "planted main has 6 lines of code; startup belongs in the library")]
fn musl_allocator_does_not_exempt_extra_startup_logic() {
    let main = format!(
        "{MUSL_ALLOCATOR}\nfn main() {{\n    let args = args();\n    let state = init(args);\n    audit(&state);\n    run(state);\n}}\n"
    );
    assert_thin_main("planted main", &main);
}

const EXECUTOR_COMPOSITION: [&str; 4] =
    ["start", "build_unstarted", "serve", "serve_managed_local"];

fn executor_compositions(source: &str) -> Vec<String> {
    fn scan(tokens: proc_macro2::TokenStream, found: &mut Vec<String>) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        for (index, token) in tokens.iter().enumerate() {
            match token {
                proc_macro2::TokenTree::Group(group) => scan(group.stream(), found),
                proc_macro2::TokenTree::Ident(ident) if ident == "Executor" => {
                    let next = |offset: usize| tokens.get(index + offset);
                    let path_separator = matches!(
                        (next(1), next(2)),
                        (Some(proc_macro2::TokenTree::Punct(first)), Some(proc_macro2::TokenTree::Punct(second)))
                            if first.as_char() == ':' && second.as_char() == ':'
                    );
                    match (path_separator, next(3), next(1)) {
                        (true, Some(proc_macro2::TokenTree::Ident(method)), _)
                            if EXECUTOR_COMPOSITION.iter().any(|name| method == name) =>
                        {
                            found.push(format!("Executor::{method}"));
                        }
                        (false, _, Some(proc_macro2::TokenTree::Ident(keyword)))
                            if keyword == "as" =>
                        {
                            found.push("Executor as".into());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    scan(
        source
            .parse()
            .unwrap_or_else(|error| panic!("unreadable tokens: {error}")),
        &mut found,
    );
    found
}

#[test]
fn only_the_executor_crate_composes_an_executor() {
    let executor = crates_root().join("garcon-executor");
    let mut violations = Vec::new();
    for file in all_rust_files(crates_root()) {
        if file.starts_with(&executor) {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for found in executor_compositions(&source) {
            violations.push(format!("{}: {found}", file.display()));
        }
    }
    assert!(
        violations.is_empty(),
        "Local runs as the controller's managed garcon-executor worker (ADR-037), \
         and tests reach it through the composition fixture or a link; compose \
         executors only inside garcon-executor:\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_executor_composition_scan_reads_paths_and_macro_bodies_but_not_strings() {
    for (source, expected) in [
        (
            "fn f() { let _ = garcon_executor::Executor::start(options); }",
            &["Executor::start"][..],
        ),
        (
            "remote_fault_test! { async fn f() { Executor::build_unstarted(o).serve(link) } }",
            &["Executor::build_unstarted"],
        ),
        (
            "fn f(e: Executor) { Executor::serve(e) }",
            &["Executor::serve"],
        ),
        ("use garcon_executor::Executor as Worker;", &["Executor as"]),
        (
            "fn f() { let s = \"Executor::start(\"; RemoteExecutor::start(); Controller::start(c); }",
            &[],
        ),
        ("use garcon_executor::testing::WorkerFixture;", &[]),
    ] {
        assert_eq!(executor_compositions(source), expected, "{source}");
    }
}

fn names_execution_runtime(ty: &syn::Type) -> bool {
    #[derive(Default)]
    struct Names(bool);
    impl<'ast> Visit<'ast> for Names {
        fn visit_path_segment(&mut self, segment: &'ast syn::PathSegment) {
            self.0 |= segment.ident == "ExecutionRuntimeApi";
            syn::visit::visit_path_segment(self, segment);
        }
    }
    let mut names = Names::default();
    names.visit_type(ty);
    names.0
}

fn runtime_injections(source: &str) -> Vec<String> {
    #[derive(Default)]
    struct Injections(Vec<String>);

    impl Injections {
        fn signature(&mut self, vis: &syn::Visibility, signature: &syn::Signature) {
            if matches!(vis, syn::Visibility::Inherited) {
                return;
            }
            for input in &signature.inputs {
                if let syn::FnArg::Typed(input) = input
                    && names_execution_runtime(&input.ty)
                {
                    self.0.push(format!("fn {}", signature.ident));
                }
            }
        }

        fn fields(&mut self, owner: String, fields: &syn::Fields) {
            for field in fields {
                if !field.attrs.iter().any(compiled_only_for_tests)
                    && names_execution_runtime(&field.ty)
                {
                    self.0.push(owner.clone());
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Injections {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_impl(self, item);
            }
        }

        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.signature(&item.vis, &item.sig);
            }
        }

        fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.signature(&item.vis, &item.sig);
            }
        }

        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.fields(format!("struct {}", item.ident), &item.fields);
            }
        }

        fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
            if item.attrs.iter().any(compiled_only_for_tests) {
                return;
            }
            for variant in &item.variants {
                if !variant.attrs.iter().any(compiled_only_for_tests) {
                    self.fields(
                        format!("enum {}::{}", item.ident, variant.ident),
                        &variant.fields,
                    );
                }
            }
        }
    }

    let mut injections = Injections::default();
    injections.visit_file(&syn::parse_file(source).unwrap());
    injections.0
}

#[test]
fn production_controller_code_accepts_no_local_runtime_object() {
    let mut violations = Vec::new();
    for krate in ["garcon-controller", "garcon-remote-client"] {
        let roots: Vec<_> = ["src/lib.rs", "src/main.rs"]
            .iter()
            .map(|root| crates_root().join(krate).join(root))
            .filter(|root| root.is_file())
            .collect();
        let (files, _) = crate_panic_sites(&roots);
        for file in files.keys() {
            let source = std::fs::read_to_string(file).unwrap();
            for found in runtime_injections(&source) {
                violations.push(format!("{}: {found}", file.display()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Local is the managed worker's link (ADR-037); only items compiled for \
         tests or the test-support feature may accept a runtime object:\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_runtime_injection_scan_skips_test_items_private_functions_and_returns() {
    let source = r#"
        pub enum LocalExecutor {
            Managed(Rc<WebSocketLink>),
            InProcess(Rc<dyn ExecutionRuntimeApi>),
            #[cfg(any(test, feature = "test-support"))]
            TestDouble(Rc<dyn ExecutionRuntimeApi>),
        }
        pub struct Options { pub local: Option<Rc<dyn ExecutionRuntimeApi>>, config: Rc<Config> }
        impl Controller {
            pub async fn start_with_local(config: Config, local: Rc<dyn ExecutionRuntimeApi>) {}
            #[cfg(any(test, feature = "test-support"))]
            pub async fn start_with_test_local(config: Config, local: Rc<dyn ExecutionRuntimeApi>) {}
            pub fn require(&self) -> Rc<dyn ExecutionRuntimeApi> { todo!() }
        }
        async fn describe(executor: &dyn ExecutionRuntimeApi) {}
        #[cfg(test)]
        mod tests { pub fn double(local: Rc<dyn ExecutionRuntimeApi>) {} }
    "#;
    assert_eq!(
        runtime_injections(source),
        [
            "enum LocalExecutor::InProcess",
            "struct Options",
            "fn start_with_local",
        ]
    );
}
