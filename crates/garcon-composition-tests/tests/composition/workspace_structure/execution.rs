use std::collections::BTreeSet;
use std::path::Path;

use syn::ext::IdentExt;

use super::crates_root;
use super::panic_sites::test_code;
use super::path_modules::declared_paths;
use super::syntax::{Scope, Source, called_path};

const COORDINATOR: &str = "chat_execution_coordinator.rs";
const EXECUTION: &[&str] = &[
    "accepted_input_handler.rs",
    "accepted_input_handler/direct.rs",
    "accepted_input_handler/steer.rs",
    "accepted_input_transcript.rs",
    "chat_execution_control_operations.rs",
    "chat_execution_control_repository.rs",
    "chat_execution_control_transitions.rs",
    "control_input_delivery.rs",
    "control_state.rs",
    "execution_attempt.rs",
    "execution_errors.rs",
    "execution_ownership.rs",
    "queue_drainer.rs",
    "queue_steer_error.rs",
    "queued_steer_delivery.rs",
    "steer_input_delivery.rs",
    "steering_errors.rs",
    "turn_finalization_tracker.rs",
    "turn_terminal_settlement.rs",
    "types.rs",
];
const HANDLERS: &[&str] = &[
    "garcon-execution/src/start_commands.rs",
    "garcon-execution/src/registered_execution_commands.rs",
    "garcon-execution/src/queue_commands.rs",
    "garcon-execution/src/steer_commands.rs",
    "garcon-execution/src/steer_commands/queued_entry.rs",
    "garcon-execution/src/session_commands.rs",
    "garcon-execution/src/session_commands/stop.rs",
    "garcon-http/src/routes/chats.rs",
];

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| !attr.path().is_ident("cfg_attr") && test_code(std::slice::from_ref(attr)))
}

fn visit_coordinator(root: &Path, mut inspect: impl FnMut(&Path, &Scope<'_>, &Bindings)) {
    let mut pending = vec![(
        root.join(COORDINATOR),
        root.join("chat_execution_coordinator"),
        BTreeSet::new(),
    )];
    let mut files = Vec::new();
    while let Some((file, directory, inherited)) = pending.pop() {
        assert!(
            !files.contains(&file),
            "duplicate module {}",
            file.display()
        );
        let source = Source::read(&file);
        let scope = source.excluding(test_only);
        let bindings = Bindings::collect(&scope, inherited);
        inspect(&file, &scope, &bindings);
        for (inline, module) in scope.external_modules {
            let paths = declared_paths(&module.attrs);
            if !paths.is_empty() {
                let [Some(path)] = paths.as_slice() else {
                    panic!("unresolved module path for {}", module.ident);
                };
                assert!(
                    module.attrs.iter().any(|attr| attr.path().is_ident("path")),
                    "conditional path for {}",
                    module.ident
                );
                let child = file.parent().unwrap().join(path);
                pending.push((
                    child.clone(),
                    child.parent().unwrap().to_owned(),
                    bindings.locks.clone(),
                ));
                continue;
            }
            let child = directory.join(inline).join(identifier(&module.ident));
            let flat = child.with_extension("rs");
            let nested = child.join("mod.rs");
            assert_ne!(
                flat.is_file(),
                nested.is_file(),
                "expected one module at {}",
                child.display()
            );
            pending.push((
                if flat.is_file() { flat } else { nested },
                child,
                bindings.locks.clone(),
            ));
        }
        files.push(file);
    }
}

fn identifier(ident: &syn::Ident) -> String {
    ident.unraw().to_string()
}

fn imports(tree: &syn::UseTree, prefix: &mut Vec<String>, result: &mut Vec<(Vec<String>, String)>) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(identifier(&path.ident));
            imports(&path.tree, prefix, result);
            prefix.pop();
        }
        syn::UseTree::Group(group) => {
            for item in &group.items {
                imports(item, prefix, result);
            }
        }
        leaf => {
            let mut path = prefix.clone();
            let alias = match leaf {
                syn::UseTree::Name(name) => {
                    let name = identifier(&name.ident);
                    path.push(name.clone());
                    name
                }
                syn::UseTree::Rename(rename) => {
                    if rename.ident != "self" {
                        path.push(identifier(&rename.ident));
                    }
                    identifier(&rename.rename)
                }
                syn::UseTree::Glob(_) => {
                    path.push("*".to_owned());
                    "*".to_owned()
                }
                _ => unreachable!(),
            };
            result.push((path, alias));
        }
    }
}

struct Bindings {
    locks: BTreeSet<String>,
    parent_locks: BTreeSet<String>,
    owners: BTreeSet<String>,
    filesystem: bool,
}

fn filesystem_path(roots: &BTreeSet<String>, path: &[String]) -> bool {
    let mut parts = path
        .iter()
        .map(String::as_str)
        .skip_while(|name| matches!(*name, "self" | "super" | "crate"));
    if !parts.next().is_some_and(|root| roots.contains(root)) {
        return false;
    }
    match parts.next() {
        Some("fs") => true,
        Some("os") => parts.nth(1) == Some("fs"),
        _ => false,
    }
}

fn aliases<const N: usize>(initial: [&str; N], links: &[(String, String)]) -> BTreeSet<String> {
    let mut names = BTreeSet::from(initial.map(str::to_owned));
    loop {
        let before = names.len();
        for (original, alias) in links {
            if names.contains(original) {
                names.insert(alias.clone());
            }
        }
        if before == names.len() {
            return names;
        }
    }
}

impl Bindings {
    fn local(scope: &Scope<'_>) -> Self {
        Self::collect(scope, BTreeSet::new())
    }

    fn collect(scope: &Scope<'_>, parent_locks: BTreeSet<String>) -> Self {
        let mut uses = Vec::new();
        let mut links = Vec::new();
        for item in &scope.items {
            match item {
                syn::Item::Use(item) => imports(&item.tree, &mut Vec::new(), &mut uses),
                syn::Item::ExternCrate(item) => {
                    if let Some((_, alias)) = &item.rename {
                        links.push((identifier(&item.ident), identifier(alias)));
                    }
                }
                syn::Item::Type(item) => {
                    if let syn::Type::Path(path) = &*item.ty
                        && let Some(last) = path.path.segments.last()
                    {
                        let name = identifier(&last.ident);
                        if path.qself.is_none()
                            && path.path.leading_colon.is_none()
                            && path.path.segments.len() == 2
                            && path.path.segments[0].ident == "super"
                            && parent_locks.contains(&name)
                        {
                            links.push(("KeyedLock".to_owned(), identifier(&item.ident)));
                        }
                        links.push((name, identifier(&item.ident)));
                    }
                }
                _ => {}
            }
        }
        for (path, alias) in &uses {
            if let Some(original) = path.last()
                && original != alias
            {
                links.push((original.clone(), alias.clone()));
            }
            if let [parent, name] = path.as_slice()
                && parent == "super"
            {
                if name == "*" {
                    for lock in &parent_locks {
                        links.push(("KeyedLock".to_owned(), lock.clone()));
                    }
                } else if parent_locks.contains(name) {
                    links.push(("KeyedLock".to_owned(), alias.clone()));
                }
            }
        }
        let roots = aliases(["std", "tokio"], &links);
        let filesystem = uses.iter().any(|(path, _)| filesystem_path(&roots, path))
            || scope.paths.iter().any(|path| {
                let segments: Vec<_> = path.segments.iter().map(|s| identifier(&s.ident)).collect();
                filesystem_path(&roots, &segments)
            });
        Self {
            locks: aliases(["KeyedLock"], &links),
            parent_locks,
            owners: aliases(["ExecutionOwnership"], &links),
            filesystem,
        }
    }

    fn constructors(&self, scope: &Scope<'_>) -> usize {
        scope
            .exprs
            .iter()
            .filter_map(|(_, expr)| called_path(expr))
            .filter(|(segments, _)| {
                let [prefix @ .., lock, method] = segments.as_slice() else {
                    return false;
                };
                let lock = lock.trim_start_matches("r#");
                matches!(method.trim_start_matches("r#"), "new" | "default")
                    && (self.locks.contains(lock)
                        || (matches!(prefix, [parent] if parent == "super")
                            && self.parent_locks.contains(lock)))
            })
            .count()
    }
}

#[test]
fn chat_execution_has_no_filesystem_io_and_one_coordinator_lock() {
    let root = crates_root().join("garcon-execution/src");
    let coordinator = root.join(COORDINATOR);
    let check = |file: &Path, scope: &Scope<'_>, bindings: &Bindings| {
        assert!(
            !bindings.filesystem,
            "{} imports filesystem IO",
            file.display()
        );
        assert_eq!(
            bindings.constructors(scope),
            usize::from(file == coordinator),
            "{} KeyedLock constructors",
            file.display()
        );
    };
    let mut script_delivery = false;
    visit_coordinator(&root, |file, scope, bindings| {
        script_delivery |= file.ends_with("chat_execution_coordinator/script_delivery.rs");
        check(file, scope, bindings);
    });
    assert!(
        script_delivery,
        "script_delivery missing from coordinator scan"
    );
    for path in EXECUTION {
        let file = root.join(path);
        let source = Source::read(&file);
        let scope = source.excluding(test_only);
        check(&file, &scope, &Bindings::local(&scope));
    }
}

fn mentions(scope: &Scope<'_>, symbol: &str) -> bool {
    scope.mentions(symbol) || scope.mentions(&format!("r#{symbol}"))
}

fn handler_violation(scope: &Scope<'_>) -> Option<&'static str> {
    [
        "reserve_direct",
        "reserve_direct_turn",
        "release_direct",
        "release_direct_turn",
        "trigger_drain",
        "applied_commands",
    ]
    .into_iter()
    .find(|symbol| mentions(scope, symbol))
}

#[test]
fn keeps_command_handlers_out_of_reservation_and_stored_receipt_internals() {
    for path in HANDLERS {
        let source = Source::at(path);
        assert_eq!(
            handler_violation(&source.excluding(test_only)),
            None,
            "{path}"
        );
    }
}

fn named(ty: &syn::Type, name: &str) -> bool {
    match ty {
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|last| last.ident.unraw() == name),
        syn::Type::Paren(inner) => named(&inner.elem, name),
        _ => false,
    }
}

fn boolean(sig: &syn::Signature) -> bool {
    matches!(&sig.output, syn::ReturnType::Type(_, ty) if named(ty, "bool"))
}

fn predicates(scope: &Scope<'_>, facet: &str) -> Vec<String> {
    let mut traits = scope.items.iter().filter_map(|item| match item {
        syn::Item::Trait(item) if item.ident.unraw() == facet => Some(item),
        _ => None,
    });
    let declaration = traits.next().unwrap_or_else(|| panic!("missing {facet}"));
    assert!(traits.next().is_none(), "duplicate {facet}");
    let mut names = Vec::new();
    for item in &declaration.items {
        if let syn::TraitItem::Fn(method) = item
            && !test_only(&method.attrs)
            && boolean(&method.sig)
        {
            names.push(identifier(&method.sig.ident));
        }
    }
    names.sort_unstable();
    names
}

#[test]
fn exposes_only_sanctioned_busy_questions_on_each_facet() {
    let source = Source::at("garcon-execution/src/types.rs");
    let scope = source.excluding(test_only);
    assert_eq!(
        predicates(&scope, "ChatExecutionCommands"),
        ["owns_execution"]
    );
    assert_eq!(
        predicates(&scope, "ChatExecutionQueries"),
        [
            "is_chat_stop_in_flight",
            "is_chat_turn_reserved",
            "owns_execution"
        ]
    );
}

fn ownership_methods(scope: &Scope<'_>) -> Vec<String> {
    let owners = Bindings::local(scope).owners;
    let mut names = Vec::new();
    for item in &scope.items {
        if let syn::Item::Impl(block) = item
            && owners.iter().any(|name| named(&block.self_ty, name))
        {
            for item in &block.items {
                if let syn::ImplItem::Fn(method) = item
                    && !test_only(&method.attrs)
                    && !matches!(method.vis, syn::Visibility::Inherited)
                    && boolean(&method.sig)
                {
                    names.push(identifier(&method.sig.ident));
                }
            }
        }
    }
    names.sort_unstable();
    names
}

#[test]
fn ownership_does_not_add_boolean_methods_or_read_provider_running_state() {
    let source = Source::at("garcon-execution/src/execution_ownership.rs");
    let scope = source.excluding(test_only);
    let methods = ownership_methods(&scope);
    assert_eq!(
        methods,
        [
            "has_any_owner",
            "has_attempt",
            "has_direct",
            "has_drain_request",
            "has_owner",
            "has_suppression",
            "has_transcript_snapshot",
            "is_current_attempt",
            "is_direct_current",
            "is_draining",
            "is_turn_reserved",
            "remove_attempt",
            "retire_attempt",
        ]
    );
    assert!(!mentions(&scope, "is_chat_running"));
}

fn ownership_checks(expr: &syn::Expr) -> (bool, bool) {
    match expr {
        syn::Expr::Paren(inner) => ownership_checks(&inner.expr),
        syn::Expr::Binary(binary)
            if matches!(binary.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) =>
        {
            let (left_owner, left_running) = ownership_checks(&binary.left);
            let (right_owner, right_running) = ownership_checks(&binary.right);
            (left_owner || right_owner, left_running || right_running)
        }
        syn::Expr::MethodCall(call) => {
            let method = call.method.unraw();
            (method == "has_owner", method == "is_chat_running")
        }
        syn::Expr::Call(call) => {
            let running = if let syn::Expr::Paren(inner) = &*call.func
                && let syn::Expr::Field(field) = &*inner.expr
                && let syn::Member::Named(name) = &field.member
            {
                name.unraw() == "is_chat_running"
            } else {
                false
            };
            (false, running)
        }
        _ => (false, false),
    }
}

fn ownership_unions(scope: &Scope<'_>) -> usize {
    let mut visited = BTreeSet::new();
    let mut count = 0;
    for &(_, expr) in &scope.exprs {
        if !matches!(expr, syn::Expr::Binary(binary) if matches!(binary.op, syn::BinOp::Or(_)))
            || visited.contains(&std::ptr::from_ref(expr))
        {
            continue;
        }
        let mut operands = vec![expr];
        let mut found = false;
        let mut owner = false;
        let mut running = false;
        while let Some(operand) = operands.pop() {
            match operand {
                syn::Expr::Paren(inner) => operands.push(&inner.expr),
                syn::Expr::Binary(binary) if matches!(binary.op, syn::BinOp::Or(_)) => {
                    visited.insert(std::ptr::from_ref(operand));
                    operands.push(&binary.left);
                    operands.push(&binary.right);
                }
                _ => {
                    let (has_owner, is_running) = ownership_checks(operand);
                    found |= (owner && is_running) || (running && has_owner);
                    owner |= has_owner;
                    running |= is_running;
                }
            }
        }
        count += usize::from(found);
    }
    count
}

#[test]
fn defines_the_ownership_union_in_exactly_one_place() {
    let root = crates_root().join("garcon-execution/src");
    let coordinator = root.join(COORDINATOR);
    let canonical = Source::read(&coordinator);
    assert_eq!(ownership_unions(&canonical.function("owns_execution")), 1);
    visit_coordinator(&root, |path, scope, _| {
        assert_eq!(
            ownership_unions(scope),
            usize::from(path == coordinator),
            "{}",
            path.display()
        );
    });
}

#[test]
fn counts_each_ownership_union_once_in_or_chains() {
    for condition in [
        "self.ownership.has_owner(chat) || (self.is_chat_running)(chat)",
        "self.ownership.has_owner(chat) || self.turn_runner.is_chat_running(chat)",
        "(self.is_chat_running)(chat) || self.ownership.has_owner(chat)",
        "flag || self.ownership.has_owner(chat) || (self.is_chat_running)(chat)",
        "self.ownership.has_owner(chat) || (self.is_chat_running)(chat) && !self.is_chat_stop_in_flight(chat)",
        "flag && self.ownership.r#has_owner(chat) || self.turn_runner.r#is_chat_running(chat)",
        "self.ownership.has_owner(chat) || (flag || self.turn_runner.is_chat_running(chat))",
        "self.turn_runner.is_chat_running(chat) || flag || self.ownership.has_owner(chat) || other",
    ] {
        let source = Source::parse(
            "coordinator.rs",
            &format!(
                "impl Coordinator {{
            fn owns_execution(&self, chat: &str) -> bool {{
                self.ownership.has_owner(chat) || (self.is_chat_running)(chat)
            }}
            fn duplicate(&self, chat: &str) -> bool {{ {condition} }}
        }}"
            ),
        );
        assert_eq!(
            ownership_unions(&source.excluding(test_only)),
            2,
            "{condition}"
        );
    }
    let source = Source::parse(
        "coordinator.rs",
        "fn separate() {
            a.has_owner(chat) || flag;
            b.is_chat_running(chat) || other;
            a.has_owner(chat) && (self.is_chat_running)(chat);
            flag || a.has_owner(chat) && b.is_chat_running(chat);
        }",
    );
    assert_eq!(ownership_unions(&source.excluding(test_only)), 0);
}

#[test]
fn conditional_test_markers_keep_production_functions_visible() {
    let source = Source::parse(
        "fixture.rs",
        r#"
        #[cfg_attr(test, test)] pub fn probe() { let _ = std::fs::metadata("."); }
        #[cfg(test)] fn helper() { let _ = KeyedLock::new(); }
    "#,
    );
    let scope = source.excluding(test_only);
    let bindings = Bindings::local(&scope);
    assert!(bindings.filesystem);
    assert_eq!(bindings.constructors(&scope), 0);
    assert!(!source.production().mentions("probe"));
}

#[test]
fn production_imports_survive_test_modules_and_aliases() {
    for text in [
        "use std::fs; #[cfg(test)] mod tests {}",
        "fn f() { r#std::fs::read(p); }",
        "use r#tokio::r#fs as files;",
        "use tokio as runtime; use self::runtime::fs as files;",
        "use std as platform; fn f() { self::platform::fs::read(p); }",
        "use std as platform; mod sub { fn f() { super::platform::fs::read(p); } }",
        "use a as b; use std as a; fn f() { b::fs::read(p); }",
        "extern crate tokio as runtime; use runtime::fs;",
        "use tokio; mod child { use super::tokio::fs; }",
        "use std::{io, os::unix::fs::symlink};",
        "use std as platform; fn f() { platform::os::unix::fs::symlink(a, b); }",
        "#[cfg(test)]\nmod tests {\n}\nuse tokio::{io, fs as files};",
        "use std as platform; fn f() { platform::fs::read(path); }",
        "use tokio as runtime; use runtime::{fs::{self as files, read}};",
        "#[cfg(any(test, unix))] use std::fs;",
    ] {
        let source = Source::parse("fixture.rs", text);
        assert!(
            Bindings::local(&source.excluding(test_only)).filesystem,
            "{text}"
        );
    }
    let source = Source::parse(
        "fixture.rs",
        "#[cfg(test)] mod tests { use std::fs; }
        #[cfg(feature = \"test-support\")] use tokio::fs;
        fn clean() { let _ = \"std::fs\"; }",
    );
    assert!(!Bindings::local(&source.excluding(test_only)).filesystem);
}

#[test]
fn handlers_cannot_reach_internals_after_test_modules() {
    let source = Source::parse(
        "handler.rs",
        "#[cfg(test)]\nmod tests {\n fn f() { c.reserve_direct(); }\n}
        fn handle() { c.trigger_drain(); }",
    );
    assert_eq!(
        handler_violation(&source.excluding(test_only)),
        Some("trigger_drain")
    );
}

#[test]
fn ownership_cannot_read_running_state_through_raw_identifiers() {
    for method in ["is_chat_running", "r#is_chat_running"] {
        let source = Source::parse(
            "ownership.rs",
            &format!(
                "impl ExecutionOwnership {{
            fn helper(&self) {{ runner.{method}(chat); }}
        }}"
            ),
        );
        assert!(mentions(&source.excluding(test_only), "is_chat_running"));
    }
}

#[test]
fn raw_handler_identifiers_are_still_forbidden() {
    for text in [
        "async fn handle() { c.r#release_direct_turn(reservation).await; }",
        "fn handle() { dispatch!(c.r#release_direct_turn(reservation)); }",
    ] {
        let source = Source::parse("handler.rs", text);
        assert_eq!(
            handler_violation(&source.excluding(test_only)),
            Some("release_direct_turn")
        );
    }
}

#[test]
fn lock_aliases_do_not_depend_on_declaration_order() {
    for text in [
        "use super::*; fn make() { r#KeyedLock::new(); }",
        "type Gate = Lock; type Lock = KeyedLock; fn make() { Gate::new(); }",
        "use Lock as Gate; use crate::KeyedLock as Lock; fn make() { Gate::new(); }",
        "use Lock as Gate; type Lock = KeyedLock; fn make() { Gate::new(); }",
    ] {
        let source = Source::parse("fixture.rs", text);
        let scope = source.excluding(test_only);
        assert_eq!(Bindings::local(&scope).constructors(&scope), 1, "{text}");
    }
}

#[test]
fn discovers_aliased_locks_in_new_siblings_and_nested_modules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("chat_execution_coordinator");
    std::fs::create_dir_all(dir.join("sibling/inner")).unwrap();
    std::fs::write(
        root.join(COORDINATOR),
        "use crate::KeyedLock as Gate; #[cfg(test)] mod tests; mod sibling; mod qualified;
         mod aliased; mod unrelated; mod renamed; mod renamed_bare;",
    )
    .unwrap();
    std::fs::write(
        dir.join("qualified.rs"),
        "fn make() { super::Gate::new(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("aliased.rs"),
        "type Local = super::Gate; fn make() { Local::new(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("unrelated.rs"),
        "type ParentGate = super::Gate;
         struct Gate; impl Gate { fn new() -> Self { Self } }
         type Other = crate::other::Gate;
         fn make() { Gate::new(); Other::new(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("renamed.rs"),
        "use super::Gate as Local; fn make() { Local::new(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("renamed_bare.rs"),
        "use super::Gate as Local;
         struct Gate; impl Gate { fn new() -> Self { Self } }
         fn make() { Gate::new(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("sibling.rs"),
        "use super::*; fn make() { Gate::new(); } mod inner { use super::*; mod nested; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("sibling/inner/nested.rs"),
        "use super::Gate; type Local = Gate; fn make() { Gate::default(); Local::new(); }",
    )
    .unwrap();
    let mut owners = Vec::new();
    visit_coordinator(root, |path, scope, bindings| {
        owners.push((path.to_owned(), bindings.constructors(scope)));
    });
    assert_eq!(
        owners,
        [
            (root.join(COORDINATOR), 0),
            (dir.join("renamed_bare.rs"), 0),
            (dir.join("renamed.rs"), 1),
            (dir.join("unrelated.rs"), 0),
            (dir.join("aliased.rs"), 1),
            (dir.join("qualified.rs"), 1),
            (dir.join("sibling.rs"), 1),
            (dir.join("sibling/inner/nested.rs"), 2)
        ]
    );
}

#[test]
fn direct_boolean_predicates_are_independent_of_parameter_shape() {
    let source = Source::parse(
        "types.rs",
        "#[cfg(test)] mod tests {}
        use garcon_contract::chat_id::ChatId as Id;
        trait ChatExecutionCommands {
            fn owns_execution(&self, target: &str) -> bool;
            async fn extra(&self, target: &str) -> bool { false }
            fn action(&self, target: &str) -> Result<bool>;
            fn any_busy(&self) -> bool;
            fn pending(&self, target: &str, include_pending: bool) -> bool;
        }
        trait ChatExecutionQueries {
            fn busy(&self, target: &crate::ChatId) -> bool;
            fn extra_busy(&self, target: &Id) -> bool { self.busy(target) }
            #[cfg(test)] fn helper(&self, target: &str) -> bool;
        }",
    );
    let scope = source.excluding(test_only);
    assert_eq!(
        predicates(&scope, "ChatExecutionCommands"),
        ["any_busy", "extra", "owns_execution", "pending"]
    );
    assert_eq!(
        predicates(&scope, "ChatExecutionQueries"),
        ["busy", "extra_busy"]
    );
}

#[test]
#[should_panic(expected = "missing ChatExecutionQueries")]
fn missing_facets_fail_closed() {
    let source = Source::parse("types.rs", "#[cfg(test)] trait ChatExecutionQueries {}");
    predicates(&source.excluding(test_only), "ChatExecutionQueries");
}

#[test]
fn restricted_boolean_methods_in_later_ownership_impls_are_visible() {
    let source = Source::parse(
        "ownership.rs",
        "impl ExecutionOwnership { pub fn has_owner(&self) -> bool { true } }
        #[cfg(test)] mod tests {}
        use self::ExecutionOwnership as Owner;
        impl Owner { pub fn aliased(&self) -> bool { true } }
        impl ExecutionOwnership {
            pub(crate) fn extra(&self) -> bool { true }
            #[cfg(test)] pub fn helper(&self) -> bool { true }
        }",
    );
    assert_eq!(
        ownership_methods(&source.excluding(test_only)),
        ["aliased", "extra", "has_owner"]
    );
}
