use std::collections::BTreeSet;
use std::path::PathBuf;

use syn::visit::Visit;

use super::syntax::Source;
use super::{compiled_only_for_tests, crate_sources, crates_root};

#[test]
fn keeps_json_persistence_modules_on_the_shared_atomic_writer() {
    for path in [
        "garcon-stores/src/auth/store.rs",
        "garcon-chats/src/store.rs",
        "garcon-stores/src/settings/store.rs",
        "garcon-stores/src/shares/store.rs",
        "garcon-chats/src/metadata_store.rs",
        "garcon-stores/src/api_providers/assignments.rs",
    ] {
        let source = Source::at(path);
        let production = source.production();
        assert!(production.mentions("json_file_store"), "{path}");
        if path == "garcon-stores/src/shares/store.rs" {
            assert!(
                !production
                    .method_calls(None, "write_json_file_atomic")
                    .is_empty(),
                "{path}"
            );
        } else {
            assert!(production.mentions("AtomicJsonWriter"), "{path}");
            assert!(
                !production.method_calls(None, "write_json").is_empty(),
                "{path}"
            );
        }
        assert!(production.calls_to("fs::write").is_empty(), "{path}");
    }
}

#[test]
fn credential_owning_stores_only_replace_the_settings_they_last_read_or_wrote() {
    for path in [
        "garcon-stores/src/api_providers/store.rs",
        "garcon-stores/src/telegram_settings_store.rs",
    ] {
        let source = Source::at(path);
        let production = source.production();
        assert!(production.mentions("StoredJsonWriter"), "{path}");
        assert!(
            !production.method_calls(None, "replace_json").is_empty(),
            "{path}"
        );
        for unconditional in ["write_json", "write_json_file_atomic"] {
            assert!(
                production.method_calls(None, unconditional).is_empty(),
                "{path}: {unconditional}"
            );
        }
        assert!(production.calls_to("fs::write").is_empty(), "{path}");
    }
}

#[test]
fn fences_agent_actions_synchronously_and_stops_handoff_recovery_before_shutdown_drains_dependencies()
 {
    let server = Source::at("garcon-controller/src/server.rs");
    let shutdown = server.function("shutdown");
    let fenced = shutdown.position("self.shutting_down.set(true)");
    let first_await = shutdown.awaits().into_iter().min().unwrap();
    assert!(fenced < first_await);

    let cleanup = Source::at("garcon-controller/src/server/cleanup.rs");
    let quiesce = cleanup.function("quiesce");
    let [abort] = quiesce.method_calls(None, "abort_for_shutdown")[..] else {
        panic!("the quiesce phase aborts execution exactly once");
    };
    assert!(quiesce.position("StartedChatSurface::quiesce_execution") < abort);
    assert!(quiesce.awaits().iter().all(|position| abort < *position));
    let [browser_drain] = quiesce.method_calls(Some("sequence"), "drain")[..] else {
        panic!("the quiesce phase drains the browser sockets exactly once");
    };
    assert_eq!(
        quiesce.position(r#"sequence.drain("browser socket drain", browser_drain)"#),
        browser_drain
    );
    assert!(abort < browser_drain);

    let surface = Source::at("garcon-controller/src/chat_surface/startup.rs");
    let quiesce = surface.function("quiesce_execution");
    let actions = quiesce.position("self.agent_commands.shutdown()");
    let queue = quiesce.method_calls(Some("coordinator"), "begin_shutdown")[0];
    let handoffs = quiesce.method_calls(Some("handoffs"), "shutdown")[0];
    assert!(actions < queue && queue < handoffs);
}

const RELEASED_WITHOUT_DROP: [(&str, &str); 5] = [
    ("garcon-stores", "WriteGuard"),
    ("garcon-stores", "CatalogRevisionLease"),
    ("garcon-controller", "BoardLease"),
    ("garcon-controller", "ControllerLease"),
    ("garcon-ledger", "ProducerLease"),
];

#[test]
fn lease_and_guard_types_release_on_drop() {
    type Key = (String, String);

    #[derive(Default)]
    struct Types {
        krate: String,
        file: PathBuf,
        declared: Vec<(Key, PathBuf)>,
        dropped: BTreeSet<Key>,
    }

    impl Types {
        fn declare(&mut self, ident: &syn::Ident) {
            let name = ident.to_string();
            if name.ends_with("Lease") || name.ends_with("Guard") {
                self.declared
                    .push(((self.krate.clone(), name), self.file.clone()));
            }
        }
    }

    impl<'ast> Visit<'ast> for Types {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.declare(&item.ident);
            }
        }

        fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.declare(&item.ident);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if item.attrs.iter().any(compiled_only_for_tests) {
                return;
            }
            if let Some((_, trait_path, _)) = &item.trait_
                && trait_path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Drop")
                && let syn::Type::Path(self_type) = &*item.self_ty
                && let Some(segment) = self_type.path.segments.last()
            {
                self.dropped
                    .insert((self.krate.clone(), segment.ident.to_string()));
            }
            syn::visit::visit_item_impl(self, item);
        }
    }

    fn key((krate, name): &Key) -> (&str, &str) {
        (krate, name)
    }

    let mut types = Types::default();
    for (krate, path) in crate_sources() {
        let source = std::fs::read_to_string(&path).unwrap();
        let ast =
            syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        types.krate = krate;
        types.file = path;
        types.visit_file(&ast);
    }

    let dropped: BTreeSet<_> = types.dropped.iter().map(key).collect();
    let allowed: BTreeSet<_> = RELEASED_WITHOUT_DROP.into_iter().collect();
    let leaking: Vec<_> = types
        .declared
        .iter()
        .filter(|(declared, _)| {
            !dropped.contains(&key(declared)) && !allowed.contains(&key(declared))
        })
        .map(|((krate, name), path)| format!("{krate} {name} in {}", path.display()))
        .collect();
    assert!(
        leaking.is_empty(),
        "these types release nothing on drop: {leaking:?}"
    );
    for (krate, name) in allowed {
        assert!(
            types
                .declared
                .iter()
                .any(|(declared, _)| key(declared) == (krate, name)),
            "{krate} {name} is listed but no longer declared; remove it"
        );
        assert!(
            !dropped.contains(&(krate, name)),
            "{krate} {name} now implements Drop; remove it from the list"
        );
    }
}

#[test]
fn production_code_does_not_ask_whether_the_thread_is_panicking() {
    #[derive(Default)]
    struct Panicking {
        asks: usize,
    }

    impl Panicking {
        fn check_macro_tokens(&mut self, mut tokens: syn::buffer::Cursor<'_>) {
            let mut after_thread = false;
            while !tokens.eof() {
                if let Some((inner, _, _, next)) = tokens.any_group() {
                    self.check_macro_tokens(inner);
                    after_thread = false;
                    tokens = next;
                } else if let Some((ident, next)) = tokens.ident() {
                    self.asks += usize::from(after_thread && ident == "panicking");
                    after_thread = ident == "thread";
                    tokens = next;
                } else {
                    tokens = tokens.token_tree().unwrap().1;
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Panicking {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            let test_only = item
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("test") || compiled_only_for_tests(attr));
            if !test_only {
                syn::visit::visit_item_fn(self, item);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_impl(self, item);
            }
        }

        fn visit_path(&mut self, path: &'ast syn::Path) {
            let mut names = path.segments.iter().rev().map(|segment| &segment.ident);
            let asks = names.next().is_some_and(|name| name == "panicking")
                && names.next().is_some_and(|name| name == "thread");
            self.asks += usize::from(asks);
            syn::visit::visit_path(self, path);
        }

        fn visit_use_name(&mut self, name: &'ast syn::UseName) {
            self.asks += usize::from(name.ident == "panicking");
        }

        fn visit_use_rename(&mut self, rename: &'ast syn::UseRename) {
            self.asks += usize::from(rename.ident == "panicking");
        }

        fn visit_macro(&mut self, item: &'ast syn::Macro) {
            self.check_macro_tokens(syn::buffer::TokenBuffer::new2(item.tokens.clone()).begin());
        }
    }

    let asking: Vec<_> = crate_sources()
        .into_iter()
        .filter(|(_, path)| {
            let source = std::fs::read_to_string(path).unwrap();
            let ast = syn::parse_file(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let mut panicking = Panicking::default();
            panicking.visit_file(&ast);
            panicking.asks > 0
        })
        .map(|(_, path)| path.display().to_string())
        .collect();
    assert!(
        asking.is_empty(),
        "these files ask std::thread::panicking(), which is false when a contained \
         future is dropped and for a plain drop; disarm the guard when its work \
         completes instead: {asking:?}"
    );
}

const DETACHING_CALLS: [&str; 2] = ["open_detaching", "detach_without_joining"];

const DETACHES_OWNED_WORKER: [(&str, &str); 1] =
    [("garcon-agent-shell", "src/native_store/database.rs")];

fn detaching_calls(file: &syn::File) -> usize {
    #[derive(Default)]
    struct Calls(usize);

    impl Calls {
        fn count(&mut self, name: &str) {
            if DETACHING_CALLS.contains(&name) {
                self.0 += 1;
            }
        }
    }

    impl<'ast> Visit<'ast> for Calls {
        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            self.count(&call.method.to_string());
            syn::visit::visit_expr_method_call(self, call);
        }

        fn visit_path(&mut self, path: &'ast syn::Path) {
            if let Some(segment) = path.segments.last() {
                self.count(&segment.ident.to_string());
            }
            syn::visit::visit_path(self, path);
        }

        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            let tokens = mac.tokens.to_string();
            for word in tokens.split(|c: char| !c.is_alphanumeric() && c != '_') {
                self.count(word);
            }
            syn::visit::visit_macro(self, mac);
        }
    }

    let mut calls = Calls::default();
    calls.visit_file(file);
    calls.0
}

#[test]
fn only_owners_whose_custody_outlives_the_worker_detach_it() {
    let facility = crates_root().join("garcon-base/src/owned_worker");
    let mut detaching = BTreeSet::new();
    for (krate, path) in crate_sources() {
        if path.with_extension("") == facility || path.starts_with(&facility) {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let ast =
            syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        if detaching_calls(&ast) > 0 {
            let relative = path
                .strip_prefix(crates_root().join(&krate))
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            detaching.insert((krate, relative));
        }
    }
    let allowed: BTreeSet<_> = DETACHES_OWNED_WORKER
        .into_iter()
        .map(|(krate, path)| (krate.to_owned(), path.to_owned()))
        .collect();
    assert_eq!(
        detaching, allowed,
        "only an owner whose custody outlives its worker may open or detach an OwnedWorker \
         without joining it; every other owner joins it before file removal and lease release"
    );
}

#[test]
fn the_detaching_check_sees_method_path_and_macro_calls() {
    for source in [
        "fn f(w: W) { w.detach_without_joining(); }",
        "fn f(w: W) { OwnedWorker::detach_without_joining(w); }",
        "fn f(w: Vec<W>) { w.into_iter().for_each(OwnedWorker::detach_without_joining); }",
        "fn f(w: W) { run!(w.detach_without_joining()); }",
        "async fn f() { OwnedWorker::open_detaching(a, b, c, d, e, g).await; }",
        "async fn f() { Worker::open_detaching(a, b, c, d, e, g).await; }",
    ] {
        let file = syn::parse_file(source).unwrap();
        assert!(
            detaching_calls(&file) > 0,
            "missed a detaching call in {source}"
        );
    }
    let unrelated = syn::parse_file("fn f(w: W) { w.detach(); w.open(); }").unwrap();
    assert_eq!(detaching_calls(&unrelated), 0);
}
